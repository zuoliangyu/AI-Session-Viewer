# AI Session Viewer

**简体中文** | [English](./README.en.md)

<p align="center">
  <img src="src-tauri/icons/icon.png" width="128" height="128" alt="AI Session Viewer">
</p>

<p align="center">
  <strong>Claude Code、Codex CLI、Grok CLI、Oh My Pi、Gemini CLI 与 Antigravity 本地会话的统一可视化浏览器</strong>
</p>

<p align="center">
  <a href="https://github.com/zuoliangyu/AI-Session-Viewer/releases">
    <img src="https://img.shields.io/github/v/release/zuoliangyu/AI-Session-Viewer?style=flat-square" alt="Release">
  </a>
  <a href="https://github.com/zuoliangyu/AI-Session-Viewer/actions">
    <img src="https://img.shields.io/github/actions/workflow/status/zuoliangyu/AI-Session-Viewer/build.yml?style=flat-square&label=CI" alt="CI">
  </a>
  <a href="https://github.com/zuoliangyu/AI-Session-Viewer/blob/main/LICENSE">
    <img src="https://img.shields.io/github/license/zuoliangyu/AI-Session-Viewer?style=flat-square" alt="License">
  </a>
</p>

---

**AI Session Viewer** 是一个轻量级应用，让你可以在一个统一界面中浏览、搜索来自 [Claude Code](https://docs.anthropic.com/en/docs/claude-code)、[OpenAI Codex CLI](https://github.com/openai/codex)、Grok CLI、[Oh My Pi](https://github.com/can1357/oh-my-pi)、[Gemini CLI](https://github.com/google-gemini/gemini-cli) 和 Antigravity（IDE / CLI）的本地会话。前四种来源均支持浏览、搜索、导出、标签/别名、删除、分叉与一键恢复（Resume）；Claude 与 Codex 还支持在应用内继续对话（调用本机安装的 CLI）。Gemini CLI 与 Antigravity 为只读来源，支持浏览、搜索、导出、使用统计和续聊命令（Antigravity 仅限 CLI 会话），Gemini CLI 另支持删除和完整的会话迁移，Antigravity 迁移仅可导出备份。

本应用**仅处理本地会话文件**，不上传任何数据；删除、标签、别名等写操作只在用户主动触发时执行。

> **What's New（v3.5.0）**：新增 **Gemini CLI** 与 **Antigravity**（IDE / CLI）两个数据源，支持浏览、搜索、导出、会话迁移和续聊命令（`gemini --resume`、`agy --resume`，Antigravity 仅限 CLI 会话，迁移仅可导出备份）。使用统计扩展到全部六种来源，口径对齐 [cc-switch](https://github.com/farion1231/cc-switch)：Claude 按消息去重并计入子代理，Codex 计入 `.jsonl.zst` 压缩会话与归档会话，Grok / Oh My Pi 新增统计并优先采用工具自报的费用。界面改为二重侧栏（左侧来源与一级入口，右侧当前来源的页面与项目，可收起），来源图标改用官方图形，新增「应用」页；Skills 按来源读取各自的目录。桌面端与 Web 端的分发、对话进程、文件监听等代码合并为共用模块，两端行为保持一致。详见 [CHANGELOG.md](./CHANGELOG.md#350---2026-11-30)。
>
> **升级提示**：统计数字会明显变化——Claude 历史费用因去重而下降，Codex 历史费用因计入压缩会话而上升，这是修正而非新问题。统计、Codex 用量与 Grok / Oh My Pi 列表缓存格式升级，首次打开会重新扫描一次（Codex 压缩会话较多时约需数十秒，之后读取磁盘缓存）。Codex 压缩会话目前只计入统计，会话列表中暂不显示。应用数据目录改为 `ai-session-viewer`（Windows `%APPDATA%\ai-session-viewer`，Linux `~/.config/ai-session-viewer`，macOS `~/Library/Application Support/ai-session-viewer`），首次启动会把旧的 `~/.claude-code-viewer/` 与 `~/.session-viewer-bookmarks.json`（回收站、收藏、价格表等）自动搬入并删除旧位置；升级后请勿再同时运行旧版本。源码构建需要 **Rust ≥ 1.91**。已通过 Windows 下的 Clippy、全部 Rust 测试、TypeScript 与 20 项检查脚本，Linux/macOS 编译和生产打包仍待验证。
>
> ⚠️ **从 2.x 升级**：3.0.0 包含不兼容变更（Web 默认监听地址、令牌、续聊范围），详见 [CHANGELOG.md](./CHANGELOG.md#300---2026-09-30)。

## 截图

<table>
  <tr>
    <td><img src="./img/messages.png" width="400" alt="消息详情与位置条"></td>
    <td><img src="./img/projects.png" width="400" alt="项目列表"></td>
  </tr>
  <tr>
    <td><img src="./img/tool-viewers.png" width="400" alt="工具调用查看器"></td>
    <td><img src="./img/stats.png" width="400" alt="Token 与花费统计"></td>
  </tr>
</table>

更多截图（搜索、设置、Codex、暗色主题等）见 [docs/screenshots.md](./docs/screenshots.md)。截图使用虚构演示数据生成。

## 快速开始

### 桌面应用（推荐）

前往 [Releases](https://github.com/zuoliangyu/AI-Session-Viewer/releases) 下载对应平台的安装包：

| 平台 | 安装包 |
|------|--------|
| Windows | `.msi`（安装版）或 `.zip`（便携版） |
| macOS (Universal) | `.dmg`（同时支持 Intel 和 Apple Silicon） |
| Linux | `.deb` / `.AppImage` |

安装后打开即可使用，应用会自动扫描本地的 Claude / Codex / Grok / Oh My Pi / Gemini CLI / Antigravity 会话数据。

> 前提：至少使用过一种受支持 CLI，对应的 `~/.claude/projects/`、`~/.codex/sessions/`、`$GROK_HOME/sessions/`（默认 `~/.grok/sessions/`）、Oh My Pi 的 `~/.omp/agent/sessions/`、Gemini CLI 的 `~/.gemini/tmp/` 或 Antigravity 的 `~/.gemini/antigravity*/brain/` 目录存在。

### Web 服务器

在无 GUI 的服务器上运行，通过浏览器访问：

```bash
./session-web                                  # 仅本机：http://127.0.0.1:3000
./session-web --host 0.0.0.0 --token my-secret  # 局域网 / 公网（必须设置令牌）
```

参数、Docker、安全建议与多机节点见 [docs/deployment.md](./docs/deployment.md)。

## 功能概览

| 功能 | 说明 |
|---|---|
| 六种来源 | Claude Code、Codex CLI、Grok CLI、Oh My Pi、Gemini CLI、Antigravity 的本地会话，一处浏览 |
| 阅读会话 | Markdown 与代码高亮、工具调用查看器、提问目录与位置条、提问汇总、Codex 轨迹 |
| 整理 | 别名、标签、收藏、导出（JSON / Markdown / HTML）、批量删除进回收站 |
| 继续工作 | 终端一键恢复（六种来源，Antigravity 仅限 CLI 会话）、从任意提问分叉；Claude 与 Codex 可在应用内续聊 |
| 会话迁移 | 整个数据源或指定项目导出为一个 `.zip`，在另一台电脑导入；支持路径映射、冲突跳过 / 备份覆盖（Antigravity 仅导出备份）；本机项目搬家，会话随文件夹迁移 |
| 搜索与统计 | 跨项目全文搜索；六种来源的 Token、花费与逐请求账单（口径参考 cc-switch：按消息去重、计入子代理与 Codex 压缩会话、优先采用工具自报费用），价格来自 LiteLLM 社区价格表（可选每日在线更新） |
| 多机与 Web | `session-web` 浏览器访问，多节点切换，令牌与来源校验 |
| 其他 | 按来源区分的 Skills（含 `~/.agents/skills` 共享目录）、MCP / 插件跨机配置、Codex Provider 同步与旧会话修复、无效项清理、二重侧栏与「应用」页、中英文界面、应用内更新 |

每项功能的完整说明见 [docs/features.md](./docs/features.md)。

## 文档

| 文档 | 内容 |
|---|---|
| [截图](./docs/screenshots.md) | 全部界面截图 |
| [功能详解](./docs/features.md) | 每项功能的完整说明 |
| [Web 服务器与部署](./docs/deployment.md) | 参数、Docker、安全、多机节点 |
| [开发指南](./docs/development.md) | 本地开发、构建、技术栈、架构、REST API、发布、路线图 |
| [依赖安全维护](./docs/dependency-security.md) | 安全更新、GLib 官方补丁、自动审计与验证范围 |
| [CHANGELOG](./CHANGELOG.md) | 版本历史 |

## Star History

<a href="https://star-history.com/#zuoliangyu/AI-Session-Viewer&Date">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=zuoliangyu/AI-Session-Viewer&type=Date&theme=dark" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=zuoliangyu/AI-Session-Viewer&type=Date" />
   <img alt="Star History Chart" src="https://api.star-history.com/svg?repos=zuoliangyu/AI-Session-Viewer&type=Date" />
 </picture>
</a>

## 贡献

欢迎提交 Issue 和 Pull Request。

## 许可证

[MIT](LICENSE)。第三方许可见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
