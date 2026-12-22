---
title: 常见问题
description: AI Session Viewer 常见问题：Claude Code 续聊报 400（thinking block）、看不到会话、数据隐私、回收站、更新方式、服务器访问令牌等。
---

# 常见问题

## 如何切换阅读模式？为什么有些工具输出不见了？

在会话的「消息」视图点 **Aa → 阅读模式**。默认的智能阅读会合并连续的思考和工具记录，点击合并后的那一行即可展开。精简阅读保留正文与错误提示，完整阅读按原顺序逐条显示。这些设置只影响显示，不改写会话文件。

## 如何查找较早的工具输出？

按 `Ctrl+F`（macOS 用 `⌘F`），勾选「包含思考、工具调用和输出」。无需先加载全部消息。搜索覆盖当前会话各页已解析的内容，数据源解析时已截去的文本无法匹配。

## 续聊报 400：`each thinking block must contain thinking` 或 `Invalid signature in thinking block`

同一个 Claude Code 会话在切换供应商或中转站后继续对话时，可能出现这两种报错：

- `each thinking block must contain thinking`：新模型经官方 API 返回的思考块只有签名、内容为空，部分中转站拒收。
- `Invalid signature in thinking block`：思考块的签名来自另一个渠道。

用 3.7.0 及以上版本修复：

1. 先退出正在使用该会话的 Claude Code。
2. 在会话列表的操作菜单，或消息页的「⋯」菜单中选择「修复 thinking 块」。打开含空 thinking 块的会话时，顶部提示条也可以直接修复。
3. 选择模式并确认：
   - **只删除空 thinking**（默认）：解决 `each thinking block must contain thinking`。
   - **删除全部 thinking**：同时删除有内容的 thinking 与 `redacted_thinking`，解决签名报错。
4. 回到终端，用原来的续聊命令继续，例如 `claude --resume <会话ID>`。

修复会直接改写原会话文件，会话 ID 不变；改写前自动备份到应用数据目录的 `repair-backups` 文件夹，需要还原时把备份复制回原目录并改回 `<会话>.jsonl`。历史轮次的 thinking 不进入模型上下文，删除后对话内容不变。详见[功能详解：修复 thinking 块](/guide/features#修复-thinking-块claude)。

## 打开后项目列表是空的

1. 确认用过对应的 CLI，且会话目录存在，例如 Claude Code 的 `~/.claude/projects/`、Codex 的 `~/.codex/sessions/`。完整列表见[快速开始](/start#2-确认本机有会话数据)。
2. 打开「工具 → 应用」，查看每个来源的会话目录和是否检测到。
3. 确认侧边栏左侧窄栏选中的是正确的来源。Grok CLI 如果设置了 `GROK_HOME`，会读取 `$GROK_HOME/sessions/`；`CLAUDE_CONFIG_DIR` 和 `CODEX_HOME` 同理，但变量需要对应用本身生效，只在终端里设置时从桌面图标启动的应用读不到。

应用启动后才创建的会话目录也会被自动发现，不需要重启。

## 会上传我的会话内容吗？

不会。应用只读取本机文件，不需要账号，也不会把会话内容发到任何服务器。会联网的只有检查更新、可选的每日价格表在线更新、你点击加载的网络图片、你主动连接的远程机器，以及你主动在应用内续聊时调用的本机 CLI 和查询模型列表。Web 版运行在你自己的服务器上，数据同样不经过第三方。

## 删除的会话能找回吗？

可以。删除会话、项目或清理空项目都会先移入回收站，可随时恢复。例外是 Antigravity CLI 会话：它由 `agy` 自己删除，是永久删除，确认框会写明。

## 如何在终端恢复会话？

在会话列表或消息页点「终端续聊」，桌面版会打开系统终端执行对应命令，Web 版则复制命令：

| 来源 | 命令 |
|---|---|
| Claude Code | `claude --resume <id>` |
| Codex CLI | `codex resume <id>` |
| Grok CLI | `grok -r <id>` |
| Oh My Pi | `omp --resume <id>` |
| Gemini CLI | `gemini --resume <id>` |
| Antigravity | `agy --resume <id>`（仅 CLI 会话） |

Gemini CLI 与 `agy` 只在当前项目中查找会话。应用内一键恢复会自动切换目录；手动复制命令时请先进入会话所属的项目目录。已归档的 Codex 会话需先执行 `codex unarchive <id>`，才能续聊。

## 安装版和便携版的更新有什么区别？

安装版（`.exe` / `.msi` / `.dmg` / `.deb` / `.rpm` / `.AppImage`）在应用内下载安装新版并重启；Windows 便携版检测到新版后会打开 GitHub Release 页面，需要手动下载替换。3.8.1 及更早的 `.msi` 安装版会被误认为便携版，请先手动安装一次新版本。

## 想在局域网或公网访问 Web 版

`session-web` 默认只监听 `127.0.0.1`。监听其他地址时必须设置访问令牌：

```bash
./session-web --host 0.0.0.0 --token my-secret
```

也可以用环境变量 `ASV_HOST`、`ASV_PORT`、`ASV_TOKEN`。公网部署建议放在 HTTPS 反向代理之后，详见 [Web 服务器与部署](/guide/deployment)。

## 应用自己的数据存在哪里？

收藏、回收站、别名与标签、统计缓存、用量记录、修复备份等放在应用数据目录（Claude 与 Codex 会话的别名和标签保存在各自的数据目录中）：

- Windows：`%APPDATA%\ai-session-viewer`
- macOS：`~/Library/Application Support/ai-session-viewer`
- Linux：`~/.config/ai-session-viewer`

## 花费统计是怎么算的？

按会话里记录的 Token 用量计算，价格来自 LiteLLM 社区价格表（可选每日在线更新），工具自己记录了费用时优先采用。统计口径参考 cc-switch，例如按消息去重、计入子代理。结果是估算值，与供应商账单可能有出入。

## 还有其他问题

到 [GitHub Issues](https://github.com/zuoliangyu/AI-Session-Viewer/issues) 反馈。
