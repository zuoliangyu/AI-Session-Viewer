# 脚本说明

根目录提供两个统一入口：

- Windows：`.\menu.ps1`
- Linux/macOS：`./menu.sh`

两个菜单的动作保持一致：

| 动作 | PowerShell | Bash |
|---|---|---|
| 桌面开发 | `scripts/dev.ps1` | `scripts/dev.sh` |
| 桌面开发（性能诊断） | `scripts/dev.ps1 -PerfDiagnostics` | `scripts/dev.sh --perf` |
| Web 开发 | `scripts/dev-web.ps1` | `scripts/dev-web.sh` |
| 本地桌面构建 | `scripts/build.ps1` | `scripts/build.sh` |
| Web 构建 | `scripts/build-web.ps1` | `scripts/build-web.sh` |
| Linux 静态构建 | `scripts/build-linux.ps1` | `scripts/build-linux.sh` |
| Rocky 部署 | `scripts/deploy-rocky.ps1` | `scripts/deploy-rocky.sh` |
| 清理 | `scripts/clean.ps1` | `scripts/clean.sh` |
| 性能日志分析 | `scripts/analyze-perf-log.ps1` | `scripts/analyze-perf-log.sh` |
| 轻量检查 | `scripts/check.ps1` | `scripts/check.sh` |

## 关键行为

- 普通开发默认不记录性能日志，必须显式选择性能诊断模式。
- 本地桌面构建临时设置 `createUpdaterArtifacts=false`，不需要发布签名私钥。
- 正式发布继续使用 `tauri.conf.json` 和 GitHub Actions Secrets 生成 updater 签名。
- 所有脚本都会先定位仓库根目录，因此可以从任意当前目录调用。
- 图标生成通过当前 Node.js 直接启动项目安装的 Tauri CLI，不经 `npx.cmd`，兼容 Windows 及含空格的仓库路径。
- 轻量检查会验证节点 URL、时区格式化，以及聊天/OMP 的提示词、CLI 检测、profile/XDG 路径和环境继承契约；还会检查四来源 Fork 的桌面/Web 调用流程与终端失败后保留新会话的行为。它不替代 Rust/TypeScript 编译检查。
- 可单独运行 `node scripts/check-session-fork.mjs` 检查分叉调用流程。会话文件的 Rust 回归用例位于 `crates/session-core/src/fork/tests.rs`，覆盖工具轮次、OMP 祖先链与附件、Grok 原始历史、分叉失败清理、分页定位及 Codex 回退；这些用例需要人工运行 `cargo test -p session-core fork::tests`。
- `node scripts/check-i18n.mjs` 检查中英文词典、占位符、默认中文、语言持久化与相对时间，并用解析器检查前端源码的语法及漏抽取的中文文案；不执行类型检查或构建。维护规则见 [src/i18n/README.md](../src/i18n/README.md)。
- `node scripts/check-updates.mjs`（Node.js 24+）用模拟桌面 API 运行真实更新状态逻辑，检查自动/手动详情展示、忽略版本、下载进度、失败重试和便携版跳转；不访问网络、不安装更新、不编译。
- `node scripts/check-sync-version.mjs` 在临时目录测试版本同步、只读检查、重复运行和锁文件异常，覆盖同名第三方包与 CRLF 换行；已纳入 `npm run check:scripts`。
- `node scripts/check-appimage.mjs` 检查 Tauri CLI 的版本锁定，避免重新引入绝对 `.DirIcon` 符号链接的上游缺陷；两项检查均已纳入 `npm run check:scripts`。

以下 21 项定向回归可用 `npm run check:regressions` 一次运行（Node.js 24+），CI 使用独立任务运行并纳入发布门禁。每项在独立进程中并行执行，避免模拟环境互相影响；输出按脚本分组，任何一项失败都会使整体失败，并在最后列出失败的脚本。`npm run check:scripts` 仍兼容 Node.js 22。此入口不执行构建或类型检查。

`check-sync-preview`、`check-cross-project-tags`、`check-question-depths`、`check-request-isolation`、`check-request-log-pagination`、`check-chat-lifecycle`、`check-message-navigation`、`check-markdown-links`、`check-chat-page-lifecycle`、`check-chat-stream`、`check-chat-history`、`check-chat-render`、`check-updates`、`check-reading`、`check-node-isolation`、`check-line-diff`、`check-store-refresh`、`check-tool-calls`、`check-workspace-tools`、`check-project-groups`、`check-release-assets`

新增的检查若不依赖构建产物，请登记到 `scripts/check-regressions.mjs` 并更新这里的清单。`check-dependency-audit` 与 `check-vendored-patches` 由依赖审计工作流运行，`check-markdown-bundle` 在 CI 的前端构建之后运行。

发布产物的定向回归：`node scripts/check-release-assets.mjs`（Node.js 24+）。以 v3.8.1 实际发布的文件为准，检查发布前的产物清单、`latest.json` 平台键与下载地址，以及标签格式；不访问网络。

Store 刷新的定向回归：`node scripts/check-store-refresh.mjs`（Node.js 24+）。运行真实 store，检查后台刷新、分页大小与失败状态。

工具调用的定向回归：`node scripts/check-tool-calls.mjs`（Node.js 24+）。检查各来源工具名到查看器的映射、活动摘要与搜索词解析。

工作区工具的定向回归：`node scripts/check-workspace-tools.mjs`（Node.js 24+）。检查用量 CSV 导出、活动图、快速切换与键盘处理。

项目归组的定向回归：`node scripts/check-project-groups.mjs`（Node.js 24+）。检查 Git 工作树的归组、排序、筛选、列表分行与整组选择。

页面冒烟测试：`node scripts/demo/smoke.mjs`，用虚构数据打开已构建的 Web 版并检查各页面，需要构建产物与浏览器，由 CI 的 `smoke-web` 任务运行。用法见 [scripts/demo/README.md](demo/README.md)。

阅读体验定向回归使用 `node scripts/check-reading.mjs`（Node.js 24+），覆盖消息分组、工具错误、阅读设置、位置恢复和 Markdown 搜索高亮。使用 `node scripts/check-request-isolation.mjs` 检查从会话中间向前后加载全部消息、取消与错误恢复。

会话链接安全回归：`node scripts/check-markdown-links.mjs`（Node.js 24+）。验证危险协议、相对路径、凭据与控制字符过滤、锚点保留和系统浏览器调用；不实际打开链接、不编译。

同步预览的定向回归：`node scripts/check-sync-preview.mjs`（Node.js 24+）。使用真实预览守卫和内存请求，检查乱序响应、节点切换、重复提交与卸载失效；不访问节点、不写配置、不编译。

标签加载的定向回归：`node scripts/check-cross-project-tags.mjs`（Node.js 24+）。使用真实 store 和内存 API，检查空结果缓存、请求合并、显式重试与跨来源旧响应隔离；不编译。

提问树深度的定向回归：`node scripts/check-question-depths.mjs`（Node.js 24+）。覆盖乱序分支、缺失父节点、循环数据及 5 万节点长链，检查父节点读取次数为线性增长；不编译。

Markdown 分包回归：在带 `--manifest` 的 Vite 构建后执行 `node scripts/check-markdown-bundle.mjs [输出目录]`（默认 `dist`），检查入口静态依赖、包大小与语法按需加载。此检查本身不构建。

行差异定向回归：`node scripts/check-line-diff.mjs`（Node.js 24+）。覆盖增删行号、空文本、万行内容和计算上限。

节点隔离的定向回归：`node scripts/check-node-isolation.mjs`（Node.js 24+）。模拟多个标签页切换机器、刷新、改址和删除，不连接实际服务器。

异步请求隔离的定向回归：`node scripts/check-request-isolation.mjs`（Node.js 24+）。运行真实 store，覆盖搜索乱序、分页与跳转冲突、旧错误/清理回调、会话往返及加载全部取消；不编译。

账单分页的定向回归：`node scripts/check-request-log-pagination.mjs`（Node.js 24+）。运行真实 store 与 1203 条内存记录，覆盖后续页访问、失败重试、筛选重置、乱序响应、来源与时区切换；不编译。

聊天生命周期的定向回归：`node scripts/check-chat-lifecycle.mjs`（Node.js 24+）。用内存 WebSocket 和真实状态逻辑检查双流断线、启动期取消、旧连接及旧启动响应隔离；不连接服务器、不启动 CLI、不编译。

消息定位的定向回归：`node scripts/check-message-navigation.mjs`（Node.js 24+）。使用真实 store 和一万条逻辑消息，覆盖旧链接、任意角色定位、窗口加载、取消/来源切换、失败重试、会话内搜索循环跳转、密集命中片段与桌面/Web 参数编码。该脚本不编译。数据源索引与完整解析的一致性另有 Rust 用例，需手动编译运行。

聊天页面的定向回归：`node scripts/check-chat-page-lifecycle.mjs`（Node.js 24+）。验证失败/取消保留、成功回复移交历史、离页取消、延时续聊撤销及旧轮次事件隔离；不启动 CLI、不编译。

## 依赖安全审计

`node scripts/audit-dependencies.mjs` 读取根目录、`website/`、`scripts/demo/` 三个 npm 锁文件和 `Cargo.lock`，执行 npm 审计、查询 OSV 的 Rust 公告，并校验 GLib 官方回补的完整文件摘要。需要 Node.js 24/npm 和网络，不安装依赖、不编译。漏洞、未知来源、网络失败、补丁不一致或过期例外均返回失败；停维提示保持可见。CI 每日及普通检查/发布前运行，详见 [依赖安全维护](../docs/dependency-security.md)。

`node scripts/check-dependency-audit.mjs` 和 `node scripts/check-vendored-patches.mjs` 分别验证异常响应/分页/精确例外规则，以及源码篡改/新增文件/补丁失配/配置遗漏；两者均不联网或编译。

## AppImage 产物验证

Tauri CLI 2.11.4 包含 [#15596](https://github.com/tauri-apps/tauri/pull/15596)，修复 `.DirIcon` 和根目录 `.desktop` 指向构建机器绝对路径的问题。`package.json` 与 `package-lock.json` 锁定该版本；升级时应保留此修复。

轻量检查只能验证依赖版本，不能证明实际 Linux 产物有效。由维护者在 Linux 构建后，在新的临时目录手动解包检查：

```bash
workdir=$(mktemp -d)
cd "$workdir"
/absolute/path/to/AI.Session.Viewer_VERSION_amd64.AppImage --appimage-extract
test -f squashfs-root/.DirIcon
icon_target=$(readlink squashfs-root/.DirIcon)
case "$icon_target" in /*) echo 'ERROR: absolute .DirIcon link'; exit 1 ;; esac
file -L squashfs-root/.DirIcon
find squashfs-root -maxdepth 1 -name '*.desktop' -exec test -f '{}' \;
```

`.DirIcon` 应解析到包内有效图片；根目录 `.desktop` 也应解析到包内文件。另需在中文/英文界面下手动启动 AppImage，检查导航与设置，并让 AppImage 目录重新测试新版本。当前默认中文是产品选择，未承诺满足目录的英文默认语言政策。

## 常用参数

```bash
# Web 服务参数会传给 session-web
./scripts/dev-web.sh --port 8080

# Rocky 部署，也可使用 ASV_DEPLOY_HOST / USER / PATH / FILE
./scripts/deploy-rocky.sh --host 192.168.124.133 --user root

# 清理依赖或显示释放空间
./scripts/clean.sh --deps --stats
./scripts/clean.sh --all --stats

# 指定性能日志和阈值
./scripts/analyze-perf-log.sh --path target/perf/dev-example.log --ipc-threshold-ms 5000
```
