// 页面冒烟测试：用虚构演示数据启动已构建的 Web 版，逐页打开并走一遍关键操作。
// 出现未捕获异常、console.error、失败的请求、对外部地址的请求或错误边界都算失败。
//
// 用法：
//   node scripts/demo/smoke.mjs --server target/debug/session-web     # 仅 Linux
//   node scripts/demo/smoke.mjs --image <本地构建的 Web 镜像>          # 任意系统，需要 Docker
//   可选：--browser chromium|msedge|chrome  --only <名称片段>  --out <失败记录目录>
//
// 其他系统不能直接运行二进制：那里的 session-web 不按 HOME 定位用户目录，会读到真实会话。

import { execFile, execFileSync, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { parseArgs, promisify } from "node:util";
import { chromium } from "playwright-core";
import { openContext, sessionPath } from "./demo-client.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const DEFAULT_OUT = join(root, ".tmp-shots", "smoke");
const { values: args } = parseArgs({
  options: {
    server: { type: "string" },
    image: { type: "string" },
    browser: { type: "string" },
    only: { type: "string" },
    out: { type: "string", default: DEFAULT_OUT },
  },
});

const START_TIMEOUT = 30_000;
const STEP_TIMEOUT = 15_000;
const CHECK_TIMEOUT = 90_000;
const TOTAL_TIMEOUT = 12 * 60_000;

// ── 界面文案：直接取应用词典，改文案时脚本不会悄悄失效 ──

const dictionaries = Object.fromEntries(["zh-CN", "en"].map((language) => [
  language, JSON.parse(readFileSync(join(root, "src/i18n/locales", `${language}.json`), "utf8")),
]));
function translator(language) {
  return (key, values = {}) => {
    const text = dictionaries[language][key];
    if (text === undefined) throw new Error(`词典里没有「${key}」，请同步更新冒烟测试`);
    return text.replace(/{{\s*(\w+)\s*}}/g, (_, name) => String(values[name]));
  };
}
const zh = translator("zh-CN");
const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
/** 含数字占位符的文案 → 正则 */
const withNumber = (key) => new RegExp(dictionaries["zh-CN"][key].split(/{{\s*\w+\s*}}/).map(escapeRegExp).join("\\s*\\d+\\s*"));

// ── 服务进程 ──

const run = promisify(execFile);
const token = randomBytes(16).toString("hex");
const home = mkdtempSync(join(tmpdir(), "asv-smoke-"));
const cleanups = [];
let serverLog = "";

function generateData(...options) {
  execFileSync(process.execPath, [join(root, "scripts/demo/generate-demo-data.mjs"), home, ...options], { stdio: ["ignore", "ignore", "inherit"] });
}

function freePort() {
  return new Promise((done, fail) => {
    const probe = createServer();
    probe.on("error", fail);
    probe.listen(0, "127.0.0.1", () => {
      const { port } = probe.address();
      probe.close(() => done(port));
    });
  });
}

async function startBinary(file) {
  if (process.platform !== "linux") {
    throw new Error("--server 只能在 Linux 上使用：其他系统的 session-web 会读取真实的用户目录。请改用 --image");
  }
  const binary = resolve(file);
  if (!existsSync(binary)) throw new Error(`找不到 ${binary}，请先构建 session-web`);
  generateData("--home", home, "--workspace", join(home, "demo-workspace", "projects"));
  const port = await freePort();
  // 只给最小环境：CODEX_HOME、XDG_*、API Key 等都可能把服务引向真实数据
  const child = spawn(binary, ["--host", "127.0.0.1", "--port", String(port)], {
    cwd: home,
    env: { HOME: home, PATH: "/usr/bin:/bin", LANG: "C.UTF-8", TZ: "Asia/Shanghai", ASV_TOKEN: token },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let ended = null;
  child.on("error", (error) => { ended = error.message; });
  child.on("exit", (code, signal) => { ended ??= `已退出（${signal ?? code}）`; });
  for (const stream of [child.stdout, child.stderr]) stream.on("data", (chunk) => { serverLog += chunk; });
  cleanups.push(async () => {
    if (ended !== null) return;
    child.kill("SIGTERM");
    for (let i = 0; i < 50 && ended === null; i++) await delay(100);
    if (ended === null) child.kill("SIGKILL");
  });
  return { base: `http://127.0.0.1:${port}`, ended: () => ended };
}

async function startImage(image) {
  generateData();
  // Linux 上容器默认以 root 写入挂载目录，结束后本用户删不掉
  const user = process.platform === "linux" ? ["--user", `${process.getuid()}:${process.getgid()}`, "-e", "HOME=/root"] : [];
  const { stdout } = await run("docker", [
    "run", "--rm", "-d", "-p", "127.0.0.1::3000", ...user,
    "-e", `ASV_TOKEN=${token}`, "-e", "TZ=Asia/Shanghai",
    "-v", `${home}:/root`, "-v", `${join(home, "demo-workspace")}:/home/demo`,
    image,
  ]);
  const id = stdout.trim();
  cleanups.push(async () => {
    const logs = await run("docker", ["logs", id]).catch(() => null);
    if (logs) serverLog += logs.stdout + logs.stderr;
    await run("docker", ["stop", "-t", "3", id]).catch((error) => console.error(`停止容器 ${id} 失败：${error.message}`));
  });
  const port = (await run("docker", ["port", id, "3000/tcp"])).stdout.trim().split("\n")[0].split(":").pop();
  return { base: `http://127.0.0.1:${port}`, ended: () => null };
}

async function waitUntilReady({ base, ended }) {
  const deadline = Date.now() + START_TIMEOUT;
  let last = "";
  while (Date.now() < deadline) {
    if (ended() !== null) throw new Error(`session-web ${ended()}`);
    try {
      const response = await fetch(`${base}/api/projects?source=claude`, {
        headers: { Authorization: `Bearer ${token}` }, signal: AbortSignal.timeout(5_000),
      });
      if (response.ok) return;
      last = `HTTP ${response.status}`;
    } catch (error) {
      last = error.message;
    }
    await delay(200);
  }
  throw new Error(`session-web 在 ${START_TIMEOUT / 1000} 秒内没有就绪：${last}`);
}

async function launchBrowser() {
  if (args.browser === "chromium") return chromium.launch();
  if (args.browser) return chromium.launch({ channel: args.browser });
  const failures = [];
  for (const options of [{}, { channel: "msedge" }, { channel: "chrome" }]) {
    try {
      return await chromium.launch(options);
    } catch (error) {
      failures.push(error.message.split("\n")[0]);
    }
  }
  throw new Error(`没有可用的浏览器：\n${failures.join("\n")}`);
}

// ── 检查项 ──

const checks = [];
/** options 同 openContext，另有 language */
const check = (name, options, steps) => checks.push({ name, options, steps });

const PAGES = [
  { path: "/projects", title: "所有项目" },
  { path: "/search", title: "搜索会话" },
  { path: "/bookmarks", title: "收藏", text: "给仪表盘加暗色主题" },
  { path: "/stats", title: "使用统计" },
  { path: "/stats/requests", title: "逐请求账单" },
  { path: "/skills", title: "{{name}} Skills", values: { name: "Claude Code" }, text: "commit-message" },
  { path: "/cleanup", title: "无效项目 / 无效会话" },
  { path: "/recyclebin", title: "回收站" },
  { path: "/transfer", title: "会话迁移" },
  { path: "/apps", title: "应用页" },
  { path: "/chat", title: "新建对话" },
  { path: "/provider-sync", title: "Codex Provider 同步", source: "codex" },
  ...["general", "chat", "pricing", "guide", "about"].map((section) => ({ path: `/settings?section=${section}`, title: "设置" })),
];

for (const { language, theme } of [{ language: "zh-CN", theme: "light" }, { language: "en", theme: "dark" }]) {
  for (const { path, title, values, text, source = "claude" } of PAGES) {
    check(`页面 ${path} (${language}, ${theme})`, { source, theme, language }, async ({ page, go, t, see }) => {
      await go(path);
      await page.getByRole("heading", { name: t(title, values) }).first().waitFor();
      if (text) await see(text);
      const dark = await page.evaluate(() => document.documentElement.classList.contains("dark"));
      if (dark !== (theme === "dark")) throw new Error(`主题应为 ${theme}`);
    });
  }
}

const SESSIONS = [
  ["claude", "acme-dashboard", "给仪表盘加暗色主题", "推送后就可以开 PR 了"],
  ["codex", "inventory-api", "修复并发扣减库存的竞态问题", "联系仓库确认能否补货"],
  ["grok", "notes-blog", "Rust 错误处理文章大纲", "没有异常的 Rust，如何优雅地处理错误"],
  ["omp", "tidy-logs", "给日志解析器加 benchmark", "改为借用式反序列化后"],
  ["gemini", "acme-dashboard", "分析首屏加载为什么慢", "下一步建议把图表组件也改成懒加载"],
  ["antigravity", "landing-page", "Build the product hero section", "lint 无警告，构建通过"],
];
for (const [source, project, title, text] of SESSIONS) {
  check(`来源 ${source}：从项目点到会话`, { source }, async ({ page, go, see }) => {
    await go("/projects");
    await page.locator("main").getByRole("button", { name: project, exact: true }).click();
    await page.locator("main").getByRole("button", { name: title }).first().click();
    await page.waitForURL(/\/session\//);
    await see(text);
  });
}

const DARK_THEME = ["claude", "acme-dashboard", "给仪表盘加暗色主题"];

check("上翻加载更早的消息", {}, async ({ page, goSession, see }) => {
  await goSession(...DARK_THEME);
  await see("推送后就可以开 PR 了");
  const first = page.locator("main").getByText("先帮我看看现在的样式是怎么组织的").first();
  if (await first.isVisible()) throw new Error("第一条消息不应一开始就加载");
  await page.mouse.move(800, 500);
  const deadline = Date.now() + STEP_TIMEOUT * 2;
  while (!(await page.getByText(zh("— 会话开始 —")).isVisible())) {
    if (Date.now() > deadline) throw new Error("上翻后没有加载到会话开头");
    // 已在顶端时继续上翻不会再触发滚动事件，先往下一点
    await page.mouse.wheel(0, 300);
    await delay(100);
    await page.mouse.wheel(0, -3000);
    await delay(150);
  }
  // 补页会保持阅读位置，离屏的消息只是占位：翻到顶后第一条才会渲染
  while (!(await first.isVisible())) {
    if (Date.now() > deadline) throw new Error("翻到顶后没有显示第一条消息");
    await page.mouse.wheel(0, -3000);
    await delay(150);
  }
});

check("会话内搜索", {}, async ({ page, goSession, see }) => {
  await goSession(...DARK_THEME);
  await see("推送后就可以开 PR 了");
  await page.keyboard.press("Control+f");
  const find = page.getByRole("search", { name: zh("搜索当前对话") });
  await find.getByRole("textbox").fill("对比度");
  const counter = find.getByText(/^\d+ \/ \d+$/);
  await counter.waitFor();
  const before = await counter.textContent();
  await find.getByRole("textbox").press("Enter");
  await page.waitForFunction(
    ([label, text]) => {
      const value = document.querySelector(`[role="search"][aria-label="${label}"] [aria-live]`)?.textContent ?? "";
      return /^\d+ \/ \d+$/.test(value) && value !== text;
    },
    [zh("搜索当前对话"), before],
  );
  await page.keyboard.press("Escape");
  await find.waitFor({ state: "detached" });
});

check("全局搜索并打开结果", {}, async ({ page, go }) => {
  await go("/search");
  const input = page.getByRole("searchbox", { name: zh("搜索会话") });
  await input.fill("编码 CSV");
  await page.getByText(withNumber("找到{{v0}} 条结果")).waitFor();
  await page.locator("main").getByText("修复 CSV 导入时的编码问题").first().click();
  await page.waitForURL(/\/session\//);
  await page.getByRole("group", { name: zh("阅读视图") }).waitFor();
});

check("切换阅读模式", { storage: { messagesAllExpanded: "true" } }, async ({ page, goSession, see }) => {
  await goSession(...DARK_THEME);
  await see("推送后就可以开 PR 了");
  for (const mode of ["simple", "full", "smart"]) {
    await page.getByLabel(zh("阅读设置"), { exact: true }).click();
    await page.getByLabel(zh("阅读模式")).selectOption(mode);
    await page.keyboard.press("Escape");
    await see("推送后就可以开 PR 了");
    const saved = await page.evaluate(() => JSON.parse(localStorage.getItem("asv.reading.v1") ?? "{}").mode);
    if (saved !== mode) throw new Error(`阅读模式没有保存：${saved}`);
  }
  const views = page.getByRole("group", { name: zh("阅读视图") });
  await views.getByRole("button", { name: zh("提问汇总"), exact: true }).click();
  await see("先帮我看看现在的样式是怎么组织的");
  await views.getByRole("button", { name: zh("消息"), exact: true }).click();
  await page.getByRole("button", { name: zh("专注阅读"), exact: true }).click();
  await page.getByRole("button", { name: zh("退出专注阅读"), exact: true }).click();
});

check("Codex 轨迹视图", { source: "codex" }, async ({ page, goSession }) => {
  await goSession("codex", "inventory-api", "修复并发扣减库存的竞态问题");
  const view = page.getByRole("button", { name: zh("轨迹"), exact: true });
  await view.click();
  await page.locator(`button[aria-pressed="true"]`, { hasText: zh("轨迹") }).waitFor();
  await page.locator("main").getByText("stock.ts").first().waitFor();
});

check("快速跳转面板", {}, async ({ page, go }) => {
  await go("/projects");
  await page.getByRole("heading", { name: zh("所有项目") }).first().waitFor();
  await page.keyboard.press("Control+p");
  const input = page.getByRole("combobox", { name: zh("跳转到页面、来源、项目、最近会话或设置") });
  await input.fill(zh("回收站"));
  await page.getByRole("option", { name: zh("回收站") }).first().waitFor();
  await input.press("Enter");
  await page.waitForURL(/\/recyclebin$/);
  await page.getByRole("heading", { name: zh("回收站") }).first().waitFor();
});

check("设置：语言与主题即时生效并保留", {}, async ({ page, go }) => {
  const en = translator("en");
  await go("/settings");
  await page.getByRole("radio", { name: zh("暗色模式") }).click();
  await page.waitForFunction(() => document.documentElement.classList.contains("dark"));
  await page.getByLabel(zh("界面语言 / Language")).selectOption("en");
  await page.getByRole("heading", { name: en("设置"), exact: true }).first().waitFor();
  await page.reload();
  await page.getByRole("heading", { name: en("设置"), exact: true }).first().waitFor();
  await page.waitForFunction(() => document.documentElement.classList.contains("dark"));
});

check("工作树归组、整组选择与删除确认", {}, async ({ page, go }) => {
  await go("/projects");
  const main = page.locator("main");
  const toggle = main.getByRole("button", { name: `${zh("{{name}} 的工作树", { name: "acme-dashboard" })} (2)` });
  await toggle.waitFor();
  await main.getByText(zh("主仓库没有会话")).waitFor();
  const worktree = main.getByRole("button", { name: "acme-dashboard-reports", exact: true });
  if (await worktree.count()) throw new Error("工作树应默认折叠");
  await toggle.click();
  await worktree.waitFor();
  await main.getByRole("button", { name: "bold-otter", exact: true }).waitFor();
  await toggle.click();
  await worktree.waitFor({ state: "detached" });

  // 整组选择会展开工作树，确认框逐个列出；这里只看，不删除
  await main.getByRole("button", { name: zh("选择"), exact: true }).click();
  await main.getByRole("button", { name: zh("选择整组（{{n}} 个工程）", { n: 3 }) }).click();
  await worktree.waitFor();
  await page.getByRole("button", { name: zh("删除选中") }).click();
  const dialog = page.getByRole("dialog", { name: zh("批量删除工程") });
  const listed = await dialog.getByRole("listitem").count();
  if (listed !== 3) throw new Error(`确认框应列出 3 个工程，实际 ${listed}`);
  await dialog.getByRole("button", { name: zh("取消"), exact: true }).click();
  await main.getByRole("button", { name: zh("退出选择") }).click();

  await main.getByRole("button", { name: zh("按仓库归组") }).click();
  await worktree.waitFor();
  await page.reload();
  await worktree.waitFor();
});

check("Codex 已归档与已压缩的会话", { source: "codex" }, async ({ page, go, goSession, see }) => {
  await goSession("codex", "inventory-api", "清理废弃的 v1 接口");
  await see("最近 30 天的访问日志里没有");
  await goSession("codex", "infra-terraform", "归档：旧堡垒机下线清单");
  await see("确认 7 天内没有登录记录");
  const { project } = await sessionPath(target, "codex", "infra-terraform", "归档：旧堡垒机下线清单");
  await go(project);
  await page.locator("main").getByText(zh("已压缩"), { exact: true }).first().waitFor();
  await page.locator("main").getByRole("button", { name: `${zh("已归档")} (2)` }).waitFor();
});

for (const [source, project, title] of [
  ["claude", "acme-dashboard-reports", "报表导出支持按周汇总"],
  ["codex", "inventory-api", "库存趋势图和截图对不上"],
]) {
  check(`图片消息 (${source})`, { source, storage: { messagesAllExpanded: "true", "asv.reading.v1": JSON.stringify({ mode: "full" }) } }, async ({ page, goSession, see }) => {
    await goSession(source, project, title);
    await page.getByRole("button", { name: zh("点击加载") }).first().click();
    await page.waitForFunction(() => [...document.querySelectorAll("main img")].some(
      (image) => image.src.startsWith("data:image/png") && image.naturalWidth === 320,
    ));
    // custom_tool_call 的补丁
    if (source === "codex") await see("trend.ts");
  });
}

// ── 执行 ──

const BOUNDARY_TEXTS = ["页面显示出错", "页面文件加载失败", "这条消息显示出错，已改为显示原文"];
let target;

async function runCheck(browser, { name, options, steps }) {
  const { language = "zh-CN", storage, ...rest } = options;
  const problems = [];
  const context = await openContext(browser, token, { ...rest, storage: { "asv.language": language, ...storage } });
  context.setDefaultTimeout(STEP_TIMEOUT);
  let page;
  let timer;
  try {
    await context.route((url) => /^https?:$/.test(url.protocol) && url.origin !== target.base, (route) => {
      problems.push(`请求了外部地址：${route.request().url()}`);
      return route.abort();
    });
    page = await context.newPage();
    page.on("pageerror", (error) => problems.push(`未捕获异常：${error.stack ?? error}`));
    page.on("console", (message) => { if (message.type() === "error") problems.push(`console.error：${message.text()}`); });
    page.on("response", (response) => { if (response.status() >= 400) problems.push(`HTTP ${response.status()}：${response.url()}`); });
    page.on("crash", () => problems.push("页面进程崩溃"));

    const t = translator(language);
    const go = async (path) => { await page.goto(target.base + path, { waitUntil: "domcontentloaded" }); };
    const goSession = async (...session) => go((await sessionPath(target, ...session)).session);
    const see = (text) => page.locator("main").getByText(text).filter({ visible: true }).first().waitFor();
    await Promise.race([
      steps({ page, go, goSession, see, t }),
      new Promise((_, fail) => { timer = setTimeout(() => fail(new Error(`超过 ${CHECK_TIMEOUT / 1000} 秒`)), CHECK_TIMEOUT); }),
    ]);
    // 让后台请求和渲染结束，迟到的错误也算
    await page.waitForLoadState("networkidle", { timeout: 5_000 }).catch(() => {});
    await delay(200);
    const text = await page.evaluate(() => document.body.innerText);
    for (const key of BOUNDARY_TEXTS) if (text.includes(t(key))) problems.push(`出现错误边界：${t(key)}`);
  } catch (error) {
    problems.unshift(error.message);
  } finally {
    clearTimeout(timer);
  }
  if (problems.length > 0) {
    mkdirSync(args.out, { recursive: true });
    const file = join(args.out, name.replace(/[^\p{L}\p{N}]+/gu, "-"));
    writeFileSync(`${file}.log`, `${name}\n${page?.url() ?? ""}\n\n${problems.join("\n\n")}\n`);
    await page?.screenshot({ path: `${file}.png`, timeout: 10_000 }).catch(() => {});
  }
  await context.close().catch(() => {});
  return problems;
}

async function cleanUp() {
  for (const step of cleanups.splice(0).reverse()) await step();
  rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}

async function main() {
  if (!args.server === !args.image) throw new Error("请用 --server <session-web 路径> 或 --image <镜像> 指定要测试的程序（二选一）");
  const selected = checks.filter(({ name }) => !args.only || name.includes(args.only));
  if (selected.length === 0) throw new Error(`没有名称包含「${args.only}」的检查`);
  const server = args.server ? await startBinary(args.server) : await startImage(args.image);
  target = { base: server.base, token };
  await waitUntilReady(server);
  const browser = await launchBrowser();
  cleanups.push(() => browser.close());
  console.log(`${target.base} · 浏览器 ${browser.version()} · ${selected.length} 项检查`);

  let failed = 0;
  for (const item of selected) {
    if (server.ended() !== null) throw new Error(`session-web ${server.ended()}`);
    const started = Date.now();
    const problems = await runCheck(browser, item);
    if (problems.length > 0) failed++;
    console.log(`${problems.length ? "✗" : "✓"} ${item.name} (${((Date.now() - started) / 1000).toFixed(1)}s)`);
    for (const problem of problems) console.error(`    ${problem.split("\n").slice(0, 6).join("\n    ")}`);
  }
  return failed;
}

async function finish(code, message) {
  if (message) console.error(message);
  await cleanUp().catch((error) => console.error(`清理失败：${error.message}`));
  if (code !== 0 && serverLog) {
    mkdirSync(args.out, { recursive: true });
    writeFileSync(join(args.out, "server.log"), serverLog);
  }
  if (code !== 0 && existsSync(args.out)) console.error(`失败记录：${args.out}`);
  process.exit(code);
}

for (const signal of ["SIGINT", "SIGTERM"]) process.once(signal, () => void finish(1, `收到 ${signal}，已中止`));
setTimeout(() => void finish(1, `总时长超过 ${TOTAL_TIMEOUT / 60_000} 分钟`), TOTAL_TIMEOUT).unref();

// 只清理默认目录；用户指定的目录里可能有别的文件
if (args.out === DEFAULT_OUT) rmSync(DEFAULT_OUT, { recursive: true, force: true });
try {
  const failed = await main();
  await finish(failed ? 1 : 0, failed ? `${failed} 项失败` : "");
} catch (error) {
  await finish(1, error.message);
}
