---
title: 快速开始
description: 下载安装 AI Session Viewer，首次启动后浏览、搜索和恢复 Claude Code、Codex 等 AI CLI 的本地会话。
---

# 快速开始

## 1. 下载安装

在[首页下载区](/#download)或 [GitHub Releases](https://github.com/zuoliangyu/AI-Session-Viewer/releases/latest) 选择对应平台的安装包：

| 平台 | 安装包 | 说明 |
|---|---|---|
| Windows | `.exe` / `.msi`（安装版）、`.zip`（便携版） | 安装版支持应用内更新；便携版解压即用 |
| macOS | `.dmg` | Universal，同时支持 Intel 与 Apple Silicon |
| Linux | `.deb` / `.AppImage` / `.rpm` | x86_64 |
| 服务器 | `session-web` 压缩包或 Docker 镜像 | 无 GUI 环境，浏览器访问，见下文 |

## 2. 确认本机有会话数据

应用读取各 CLI 写在本机的会话文件，至少使用过下面一种工具即可：

| 来源 | 会话目录 |
|---|---|
| Claude Code | `~/.claude/projects/` |
| Codex CLI | `~/.codex/sessions/`、`~/.codex/archived_sessions/` |
| Grok CLI | `$GROK_HOME/sessions/`，默认 `~/.grok/sessions/` |
| Oh My Pi | `~/.omp/agent/sessions/` |
| Gemini CLI | `~/.gemini/tmp/` |
| Antigravity | `~/.gemini/antigravity*/brain/` |

`~` 在 Windows 上是 `C:\Users\<用户名>`。设置了 `CLAUDE_CONFIG_DIR` 或 `CODEX_HOME` 时，读取对应目录。

## 3. 首次启动

打开应用后会自动扫描上述目录：

- **切换来源**：侧边栏左侧窄栏的来源图标，当前来源会被记住。
- **检查检测结果**：「工具 → 应用」列出每个来源在本机的会话目录和是否检测到，也可以在这里选择侧栏显示哪些来源。
- **切换英文界面**：左下角「设置 → 显示设置 → 界面语言 / Language」。

## 4. 常用操作

- **打开会话**。进入项目后点击卡片。悬停或聚焦卡片可显示快捷操作，右键或按 `Shift+F10` 查看完整菜单。
- **调整阅读体验**。点击顶部的 **Aa**，选择精简、智能或完整阅读。智能阅读默认将连续工具调用合并，点击即可展开。上下滚动可连续阅读，再次打开时恢复阅读位置。
- **搜索一段对话**。在消息视图按 `Ctrl+F`（macOS 用 `⌘F`），输入关键词，用 `Enter` 和 `Shift+Enter` 前后跳转，按 `Esc` 退出。查找其他项目的对话请使用全局搜索。
- **恢复会话**：一键在系统终端执行对应 CLI 的恢复命令，例如 `claude --resume <id>`、`codex resume <id>`。
- **分叉**：在任意提问下点「Fork 分叉」，从这一轮开始一个新会话，原会话不变。
- **统计**：查看各来源的 Token、花费、逐请求账单和项目花费排行。

完整说明见[功能详解](/guide/features)。

## 5. 更新

- **安装版**（`.exe` / `.msi` / `.dmg` / `.deb` / `.rpm` / `.AppImage`）：启动后自动检查，发现新版可在应用内下载安装并重启。3.8.1 及更早的 `.msi` 安装版需先手动安装一次新版本。
- **便携版**（Windows `.zip`）：检测到新版后会打开对应的 GitHub Release 页面，手动下载替换。

## 在服务器上使用

在无 GUI 的 Linux 服务器上运行 Web 版，通过浏览器访问：

```bash
./session-web                                   # 仅本机：http://127.0.0.1:3000
./session-web --host 0.0.0.0 --token my-secret  # 局域网 / 公网访问，必须设置令牌
```

参数、Docker、安全建议与多机节点见 [Web 服务器与部署](/guide/deployment)。
