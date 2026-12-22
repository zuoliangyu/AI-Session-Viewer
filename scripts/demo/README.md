# 演示数据与界面截图

README、`docs/screenshots.md` 和官网用的截图都在这里生成。数据全部是虚构的，不含任何真实会话。

| 文件 | 作用 |
|---|---|
| `generate-demo-data.mjs` | 生成六种来源（Claude、Codex、Grok、Oh My Pi、Gemini CLI、Antigravity）的虚构会话，以及标签、收藏、Skills。只用 Node 内置模块，输出确定 |
| `take-screenshots.mjs` | 用本机 Edge（找不到时用 Chrome）打开 Docker 里的 Web 版，截取各界面，写入仓库 `img/` |
| `smoke.mjs` | 页面冒烟测试：自己生成数据、启动服务、逐页打开并走一遍关键操作 |
| `demo-client.mjs` | 上面两个脚本共用的会话定位与浏览器设置 |

演示数据包含：Codex 已压缩（`.jsonl.zst`）与已归档会话、`custom_tool_call`、图片消息，以及 Git 工作树项目（含目录已删除、主仓库没有会话两种情况）。生成脚本需要 Node.js 22.15+（内置 zstd）。

## 步骤

在仓库根目录执行：

```bash
# 1. 生成演示数据到 .tmp-demo-home（已 gitignore）
node scripts/demo/generate-demo-data.mjs .tmp-demo-home

# 2. 用已发布的 Web 镜像启动服务（Git Bash 需要 MSYS_NO_PATHCONV=1）
MSYS_NO_PATHCONV=1 docker run --rm -d --name asv-demo -p 3917:3000 \
  -e ASV_TOKEN=demo -e TZ=Asia/Shanghai \
  -v "$PWD/.tmp-demo-home:/root" \
  -v "$PWD/.tmp-demo-home/demo-workspace:/home/demo" \
  ghcr.io/zuoliangyu/ai-session-viewer-web:<版本>

# 3. 截图（首次需安装 playwright-core，不下载浏览器）
cd scripts/demo
npm install
node take-screenshots.mjs                     # 全部截图，写入 ../../img
node take-screenshots.mjs --only stats,search # 只截部分
node take-screenshots.mjs --out ../../.tmp-shots/app   # 先输出到临时目录检查

# 4. 结束后停止容器
docker stop asv-demo
```

## 页面冒烟测试

逐页打开主要页面（中文浅色、英文深色各一遍）和六种来源的会话，并检查上翻加载、会话内搜索、全局搜索、阅读模式、快速跳转、设置、工作树归组等操作。出现未捕获异常、`console.error`、失败的请求、对外部地址的请求或错误边界都算失败。

```bash
cd scripts/demo && npm ci && cd ../..

# Windows / macOS / Linux：测试本地构建的镜像
docker build -t asv-smoke .
node scripts/demo/smoke.mjs --image asv-smoke

# 仅 Linux：直接测试二进制（调试版需要 debug-embed 才会内嵌前端）
npm run build:web && cargo build -p session-web --features rust-embed/debug-embed
node scripts/demo/smoke.mjs --server target/debug/session-web
```

- `--only 搜索` 只跑名称包含该片段的检查；`--browser msedge|chrome|chromium` 指定浏览器，默认依次尝试 Playwright 自带的 Chromium、Edge、Chrome。
- 失败时的截图、问题清单和服务日志在 `.tmp-shots/smoke/`，可用 `--out` 改到别处。
- 端口与令牌随机，数据写在系统临时目录；结束或中断时只停止自己启动的进程或容器。
- Windows 和 macOS 不能用 `--server`：那里的 session-web 可能读到真实的用户目录，脚本会直接拒绝。
- 界面文案取自 `src/i18n/locales/`，改动文案不需要改脚本；删除被引用的文案时脚本会报错提示。
- CI 的 `smoke-web` 任务使用 `check-web` 构建的二进制运行同一脚本。

## 注意

- 第二个挂载 `/home/demo` 不能省：演示项目的路径是 `/home/demo/projects/<name>`，目录不存在时界面会标出“路径不存在”。
- 重新生成数据后要重启容器：服务把缓存写在 `.tmp-demo-home/.config/ai-session-viewer`，生成脚本每次会清掉它。
- 时间以 2026-12-04 为“今天”，分布在之前约 30 天，统计页选“全部”即可看到完整曲线。
- 截图尺寸为 1440×900，界面语言为简体中文，时区 Asia/Shanghai。
- 新增或改名截图时，同步更新 `docs/screenshots*.md` 和 `website/.vitepress/theme/components/GalleryGrid.vue`。
