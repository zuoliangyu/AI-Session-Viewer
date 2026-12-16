// 在 Docker 中运行的 Web 版上截取 README / 官网用的界面截图。
//
// 前置：
//   1. node scripts/demo/generate-demo-data.mjs .tmp-demo-home
//   2. 按上一步打印的 docker run 命令启动 3.7.0+ 的 Web 镜像（端口 3917，令牌 demo）
//   3. cd scripts/demo && npm install（只装 playwright-core，使用本机 Edge / Chrome）
//
// 用法：node take-screenshots.mjs [--base http://localhost:3917] [--token demo] [--out ../../img] [--only name1,name2]
//
// 截图全部来自虚构演示数据；文件名与 docs/screenshots.md、官网 GalleryGrid 引用的一致。

import { mkdir } from 'node:fs/promises';
import { resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const here = dirname(fileURLToPath(import.meta.url));
const args = Object.fromEntries(
  process.argv.slice(2).reduce((pairs, value, i, all) => {
    if (value.startsWith('--')) pairs.push([value.slice(2), all[i + 1]]);
    return pairs;
  }, []),
);
const BASE = args.base || 'http://localhost:3917';
const TOKEN = args.token || 'demo';
const OUT = resolve(here, args.out || '../../img');
const ONLY = args.only ? new Set(args.only.split(',')) : null;
const VIEWPORT = { width: 1440, height: 900 };

async function api(path) {
  const res = await fetch(BASE + path, { headers: { Authorization: `Bearer ${TOKEN}` } });
  if (!res.ok) throw new Error(`${path} -> ${res.status} ${await res.text()}`);
  return res.json();
}

/** 按项目名片段和会话标题片段找到会话，返回页面路径 */
async function sessionPath(source, projectHint, titleHint) {
  const projects = await api(`/api/projects?source=${source}`);
  const project = projects.find((p) => JSON.stringify(p).includes(projectHint));
  if (!project) throw new Error(`找不到项目 ${source}/${projectHint}`);
  const sessions = await api(
    `/api/sessions?source=${source}&projectId=${encodeURIComponent(project.id)}`,
  );
  const session = sessions.find((s) => JSON.stringify(s).includes(titleHint));
  if (!session) throw new Error(`找不到会话 ${source}/${projectHint}/${titleHint}`);
  return {
    project: `/projects/${encodeURIComponent(project.id)}`,
    session: `/projects/${encodeURIComponent(project.id)}/session/${encodeURIComponent(session.filePath)}`,
  };
}

const browser = await chromium
  .launch({ channel: 'msedge' })
  .catch(() => chromium.launch({ channel: 'chrome' }));

async function openPage({ theme = 'light', source = 'claude', storage = {} } = {}) {
  const context = await browser.newContext({
    viewport: VIEWPORT,
    deviceScaleFactor: 1,
    colorScheme: theme,
    locale: 'zh-CN',
    timezoneId: 'Asia/Shanghai',
  });
  const initial = {
    asv_token: TOKEN,
    'asv.source': source,
    theme,
    timeZone: 'Asia/Shanghai',
    ...storage,
  };
  await context.addInitScript((entries) => {
    for (const [key, value] of Object.entries(entries)) localStorage.setItem(key, value);
  }, initial);
  const page = await context.newPage();
  return { page, close: () => context.close() };
}

async function settle(page, extra = 900) {
  await page.waitForLoadState('networkidle').catch(() => {});
  await page
    .waitForFunction(() => !/加载中|正在加载/.test(document.body.innerText), null, { timeout: 15000 })
    .catch(() => {});
  await page.waitForTimeout(extra);
}

async function capture(name, options, steps) {
  if (ONLY && !ONLY.has(name)) return;
  const { page, close } = await openPage(options);
  try {
    await steps(page);
    await settle(page);
    await page.screenshot({ path: resolve(OUT, `${name}.png`) });
    console.log(`✓ ${name}.png`);
  } catch (error) {
    console.error(`✗ ${name}: ${error.message}`);
    process.exitCode = 1;
  } finally {
    await close();
  }
}

async function go(page, path) {
  await page.goto(BASE + path, { waitUntil: 'domcontentloaded' });
  await settle(page);
}

await mkdir(OUT, { recursive: true });

const darkTheme = await sessionPath('claude', 'acme-dashboard', '给仪表盘加暗色主题');
const axios = await sessionPath('claude', 'acme-dashboard', 'axios');
const race = await sessionPath('codex', 'inventory-api', '竞态');

const EXPANDED = { messagesAllExpanded: 'true' };

// 项目与会话
for (const theme of ['light', 'dark']) {
  const suffix = theme === 'dark' ? '-dark' : '';
  await capture(`projects${suffix}`, { theme }, (page) => go(page, '/projects'));
  await capture(`sessions${suffix}`, { theme }, async (page) => {
    await go(page, darkTheme.project);
    await page.locator('.session-card').first().hover();
  });
  await capture(`messages${suffix}`, { theme, storage: EXPANDED }, (page) => go(page, darkTheme.session));
  await capture(`reading-settings${suffix}`, { theme, storage: EXPANDED }, async (page) => {
    await go(page, darkTheme.session);
    await page.locator('summary[aria-label="阅读设置"]').click();
    await page.getByLabel('阅读模式').waitFor();
  });
}
await capture('codex-projects', { source: 'codex' }, (page) => go(page, '/projects'));

// 消息详情
await capture('messages-toc', { storage: { ...EXPANDED, messageTocCollapsed: 'false' } }, (page) =>
  go(page, darkTheme.session),
);
await capture(
  'tool-viewers',
  { storage: { ...EXPANDED, 'asv.hideThinkingRepairHint': 'true', 'asv.reading.v1': JSON.stringify({ mode: 'full' }) } },
  async (page) => {
    await go(page, axios.session);
    // 滚到第一个 Edit 调用（差异视图）
    await page.evaluate(() => {
      const label = [...document.querySelectorAll('main *')].find(
        (el) => el.children.length === 0 && el.textContent?.trim() === 'Edit',
      );
      label?.scrollIntoView({ block: 'start' });
    });
  },
);
await capture('thread-summary', {}, async (page) => {
  await go(page, darkTheme.session);
  await page.getByRole('button', { name: '提问汇总', exact: true }).click();
});
await capture('repair-thinking', { storage: EXPANDED }, async (page) => {
  await go(page, axios.session);
  await page.getByRole('button', { name: '修复', exact: true }).first().click();
});

// Codex
// Codex：消息视图（含推理摘要，需 3.7.1+）与轨迹视图
await capture('codex-session', { source: 'codex', storage: EXPANDED }, (page) => go(page, race.session));
await capture('codex-trajectory', { source: 'codex' }, async (page) => {
  await go(page, race.session);
  await page.getByRole('button', { name: '轨迹', exact: true }).click();
});

// 搜索与统计
await capture('search', {}, async (page) => {
  await go(page, '/search');
  const input = page.locator('main input[type="text"], main input[type="search"], main input:not([type])').first();
  await input.fill('暗色主题');
  await input.press('Enter');
});
await capture('stats', {}, (page) => go(page, '/stats'));
await capture('request-log', {}, (page) => go(page, '/stats/requests'));

// 其他页面
await capture('bookmarks', {}, (page) => go(page, '/bookmarks'));
await capture('settings', {}, (page) => go(page, '/settings'));
await capture('settings-chat', {}, async (page) => {
  await go(page, '/settings');
  await page.getByText('对话设置', { exact: true }).first().click();
});
await capture('apps', {}, (page) => go(page, '/apps'));

await browser.close();
