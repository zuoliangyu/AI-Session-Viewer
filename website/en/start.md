---
title: Get started
description: Install AI Session Viewer, then browse, search and resume local sessions from Claude Code, Codex and other AI CLIs.
---

# Get started

## 1. Download and install

Pick the package for your platform in the [download section](/en/#download) or on [GitHub Releases](https://github.com/zuoliangyu/AI-Session-Viewer/releases/latest):

| Platform | Package | Notes |
|---|---|---|
| Windows | `.exe` / `.msi` (installer), `.zip` (portable) | Installers update from inside the app; the portable build runs after unzipping |
| macOS | `.dmg` | Universal: Intel and Apple Silicon |
| Linux | `.deb` / `.AppImage` / `.rpm` | x86_64 |
| Server | `session-web` archive or Docker image | Headless; use it from a browser, see below |

## 2. Make sure you have session data

The app reads the session files each CLI writes on your machine. You need to have used at least one of these:

| Source | Session folder |
|---|---|
| Claude Code | `~/.claude/projects/` |
| Codex CLI | `~/.codex/sessions/`, `~/.codex/archived_sessions/` |
| Grok CLI | `$GROK_HOME/sessions/`, default `~/.grok/sessions/` |
| Oh My Pi | `~/.omp/agent/sessions/` |
| Gemini CLI | `~/.gemini/tmp/` |
| Antigravity | `~/.gemini/antigravity*/brain/` |

On Windows, `~` is `C:\Users\<your name>`. If `CLAUDE_CONFIG_DIR` or `CODEX_HOME` is set, that directory is read instead.

## 3. First launch

The app scans the folders above when it starts:

- **Switch sources** with the icons in the narrow rail on the left of the sidebar. The current source is remembered.
- **Check what was detected** under Tools → Apps, which lists each source's session folder on this machine and whether it was found. You can also choose which sources appear in the sidebar there.
- **Switch to English** under Settings (bottom left) → Display → 界面语言 / Language. The interface starts in Simplified Chinese.

## 4. Everyday use

- **Open a session** by clicking its card. Hover or focus for shortcuts. Right-click or press `Shift+F10` for all actions.
- **Choose a reading mode** under **Aa**. Smart groups tool calls into expandable summaries. Text only and Full are also available. Scroll in either direction and reopen a conversation where you left off.
- **Find a phrase** in the message view with `Ctrl+F` (`⌘F` on macOS). Use `Enter` and `Shift+Enter` to cycle through matches and `Esc` to close. Use global search to look across projects.
- **Resume** a session in your system terminal with one click, e.g. `claude --resume <id>` or `codex resume <id>`.
- **Fork** from any prompt to start a new session from that turn; the original stays unchanged.
- **Statistics**: tokens, cost, per-request bills and per-project cost rankings for each source.

See [Features](/en/guide/features) for the full details.

## 5. Updates

- **Installers** (`.exe` / `.msi` / `.dmg` / `.deb` / `.rpm` / `.AppImage`) check for updates on startup and can download, install and restart from inside the app. If you installed 3.8.1 or earlier from the `.msi`, install a newer version by hand once first.
- **Portable build** (Windows `.zip`) opens the matching GitHub Release page when a new version is out, so you can download it manually.

## Running on a server

Run the web build on a headless Linux server and use it from a browser:

```bash
./session-web                                   # Local only: http://127.0.0.1:3000
./session-web --host 0.0.0.0 --token my-secret  # LAN / internet access requires a token
```

See [Web server and deployment](/en/guide/deployment) for options, Docker, security and multiple nodes.
