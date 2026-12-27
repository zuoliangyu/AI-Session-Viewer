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

<p align="center">
  <strong>官网：<a href="https://zuoliangyu.github.io/AI-Session-Viewer/">zuoliangyu.github.io/AI-Session-Viewer</a></strong>（下载、快速开始、常见问题）
</p>

---

**AI Session Viewer** 是一个轻量级应用，让你可以在一个统一界面中浏览、搜索来自 [Claude Code](https://docs.anthropic.com/en/docs/claude-code)、[OpenAI Codex CLI](https://github.com/openai/codex)、Grok CLI、[Oh My Pi](https://github.com/can1357/oh-my-pi)、[Gemini CLI](https://github.com/google-gemini/gemini-cli) 和 Antigravity（IDE / CLI）的本地会话。前四种来源均支持浏览、搜索、导出、标签/别名、删除、分叉与一键恢复（Resume）；Claude、Codex 与 Antigravity CLI 会话还可以在应用内继续对话（调用本机安装的 CLI）。Gemini CLI 与 Antigravity 的会话文件只读，支持浏览、搜索、导出、使用统计和续聊命令（Antigravity 仅限 CLI 会话），Gemini CLI 另支持删除和完整的会话迁移；Antigravity CLI 会话可经 `agy` 永久删除，迁移仅可导出备份。

本应用**仅处理本地会话文件**，不上传任何数据；删除、标签、别名等写操作只在用户主动触发时执行。

> **v3.10.0**：应用内对话支持逐项审批和回答提问，并新增 Antigravity CLI 对话；任意会话可提取交接上下文，方便换一个工具接着做。Codex 会话的标题和提问目录只显示你真正的提问，全局搜索也更快。[体验官网演示](https://zuoliangyu.github.io/AI-Session-Viewer/) · [查看更新日志](./CHANGELOG.md#3100---2026-12-27)
>
> **升级提示**：桌面端的 Codex 对话现在默认先询问再修改文件，可在权限模式中改为「自动接受编辑」。Web 版需加 `--allow-approvals` 才能在浏览器中审批。源码构建需要 **Rust ≥ 1.91**。
>
> **从 3.8.x 或更早版本升级**：Web 版用 `--allow-no-auth` 并通过局域网 IP 或域名访问时，需把该地址加入 `--allowed-origins`。Docker 用户重建容器前，请先复制出 `/root/.config/ai-session-viewer`。`.msi` 安装版需手动安装一次本版本。
>
> ⚠️ **从 2.x 升级**：3.0.0 包含不兼容变更（Web 默认监听地址、令牌、续聊范围），详见 [CHANGELOG.md](./CHANGELOG.md#300---2026-09-30)。

## 截图

<table>
  <tr>
    <td><img src="./img/messages.png" width="400" alt="消息详情与位置条"></td>
    <td><img src="./img/reading-settings-dark.png" width="400" alt="暗色主题下的阅读设置"></td>
  </tr>
  <tr>
    <td><img src="./img/sessions.png" width="400" alt="会话卡片快捷操作"></td>
    <td><img src="./img/stats.png" width="400" alt="Token 与花费统计"></td>
  </tr>
</table>

更多截图（搜索、设置、Codex、暗色主题等）见 [docs/screenshots.md](./docs/screenshots.md)。截图使用虚构演示数据生成。

## 快速开始

### 桌面应用（推荐）

前往 [Releases](https://github.com/zuoliangyu/AI-Session-Viewer/releases) 下载对应平台的安装包：

| 平台 | 安装包 |
|------|--------|
| Windows | `.exe` / `.msi`（安装版，支持应用内更新）或 `.zip`（便携版，手动更新） |
| macOS (Universal) | `.dmg`（同时支持 Intel 和 Apple Silicon） |
| Linux | `.deb` / `.rpm` / `.AppImage` |

> 3.8.1 及更早版本会把 `.msi` 安装版误认为便携版，只能打开下载页。请手动安装一次之后的新版本，此后即可在应用内更新。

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
| 阅读会话 | 默认智能阅读，连续工具调用和思考过程可合并展开。精简阅读保留正文和工具错误提示，完整阅读逐条展示。通过 `Aa` 设置字号、行距、宽度、消息间距和代码换行。长代码可展开或复制 |
| 连续阅读 | 上下滚动自动加载邻近消息，支持从中间「加载全部」。顶部显示当前提问，可跳转上一问、下一问。主阅读区按机器、来源和会话在本地保留最近 100 个阅读位置，指定消息链接优先。专注模式隐藏导航和输入区，按 `Esc` 退出 |
| 会话内搜索 | 消息视图按 `Ctrl+F`（macOS 用 `⌘F`）搜索当前会话全部已保存的提问和回复，可勾选思考过程、工具调用和输出。按 `Enter` / `Shift+Enter` 循环跳转，`Esc` 关闭。按原文匹配，英文字母忽略大小写，长内容仅高亮展示命中附近的片段 |
| 整理 | 别名、标签、收藏、按仓库归组 Git 工作树、导出（JSON / Markdown / HTML，可选完整、含工具摘要或仅对话）、批量删除进回收站 |
| 继续工作 | 终端一键恢复（六种来源，Antigravity 仅限 CLI 会话）、从任意提问分叉；Claude、Codex 与 Antigravity CLI 会话可在应用内续聊并逐项审批；Claude 会话可修复切换供应商后报 400 的 thinking 块 |
| 会话迁移 | 整个数据源或指定项目导出为一个 `.zip`，在另一台电脑导入；支持路径映射、冲突跳过 / 备份覆盖（Antigravity 仅导出备份）；本机项目搬家，会话随文件夹迁移 |
| 搜索与统计 | 在当前来源的全部项目中全文搜索，可选开启索引加速；六种来源的 Token、花费与逐请求账单（口径参考 cc-switch：按消息去重、计入子代理与 Codex 压缩会话、优先采用工具自报费用），会话删除后仍保留用量，可导出 CSV / JSON；价格来自 LiteLLM 社区价格表（可选每日在线更新） |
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
