# AI Session Viewer

[简体中文](./README.md) | **English**

<p align="center">
  <img src="src-tauri/icons/icon.png" width="128" height="128" alt="AI Session Viewer">
</p>

<p align="center">
  <strong>A unified local session browser for Claude Code, Codex CLI, Grok CLI, Oh My Pi, Gemini CLI, and Antigravity</strong>
</p>

<p align="center">
  <a href="https://github.com/zuoliangyu/AI-Session-Viewer/releases"><img src="https://img.shields.io/github/v/release/zuoliangyu/AI-Session-Viewer?style=flat-square" alt="Release"></a>
  <a href="https://github.com/zuoliangyu/AI-Session-Viewer/actions"><img src="https://img.shields.io/github/actions/workflow/status/zuoliangyu/AI-Session-Viewer/build.yml?style=flat-square&label=CI" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/zuoliangyu/AI-Session-Viewer?style=flat-square" alt="License"></a>
</p>

<p align="center">
  <strong>Website: <a href="https://zuoliangyu.github.io/AI-Session-Viewer/en/">zuoliangyu.github.io/AI-Session-Viewer</a></strong> (downloads, getting started, FAQ)
</p>

Browse, search, export, organize, and resume local AI coding conversations in one interface. Claude, Codex, Grok, and Oh My Pi support session browsing, search, export, tags, aliases, deletion, forking, and resume commands; Claude, Codex, and Antigravity CLI sessions can also be continued inside the app through the locally installed CLI. Session files of Gemini CLI and Antigravity are read-only, with browsing, search, export, usage statistics, and resume commands (Antigravity: CLI sessions only); Gemini CLI sessions can also be deleted and fully transferred between machines; Antigravity CLI sessions can be deleted permanently through `agy`, and Antigravity sessions can only be exported as a backup.

The viewer reads local session files. Browsing does not upload them to a cloud service. Editing metadata, deleting sessions, connecting to remote nodes, syncing configuration, or starting a CLI conversation are explicit user actions.

**Interface language:** Chinese is the default on every system. To use English, click **设置 (Settings)** in the lower-left corner, open **显示设置 (Display)**, and select **English** under **界面语言 / Language**. The change takes effect immediately and is remembered after restarting. Session content and custom names are not translated.

**New in v3.10.0** — In-app chat can ask for approval of each action and lets you answer the CLI's questions, and it now works with the Antigravity CLI. Any session can be turned into handoff context for another tool. Codex titles and question lists show only what you actually asked, and global search is faster. [Try the demo](https://zuoliangyu.github.io/AI-Session-Viewer/en/) · [Read the changelog](./CHANGELOG.md#3100---2026-12-27)

**Upgrade notes:** Codex chats in the desktop app now ask before changing files; choose **Accept edits** as the permission mode to restore direct writes. The web server needs `--allow-approvals` before actions can be approved in the browser. Building from source requires **Rust ≥ 1.91**.

**Upgrading from 3.8.x or earlier:** If you run the web server with `--allow-no-auth` and open it by LAN IP or domain, add that address to `--allowed-origins`. Docker users: copy `/root/.config/ai-session-viewer` out of the old container before recreating it. `.msi` installs need this version installed by hand once.

> ⚠️ **Upgrading from 2.x:** 3.0.0 contains breaking changes (web bind address, token requirement, chat scope). See [CHANGELOG.md](./CHANGELOG.md#300---2026-09-30).

## Screenshots

<table>
  <tr>
    <td><img src="./img/messages.png" width="400" alt="Message view and position rail"></td>
    <td><img src="./img/reading-settings-dark.png" width="400" alt="Reading settings in dark mode"></td>
  </tr>
  <tr>
    <td><img src="./img/sessions.png" width="400" alt="Session card shortcuts"></td>
    <td><img src="./img/stats.png" width="400" alt="Token and cost statistics"></td>
  </tr>
</table>

More screenshots (search, settings, Codex, dark theme, …) are in [docs/screenshots.en.md](./docs/screenshots.en.md). They use fictional demo data.

## Quick start

### Desktop

Download an installer or portable package from [Releases](https://github.com/zuoliangyu/AI-Session-Viewer/releases).

| Platform | Packages |
|---|---|
| Windows | `.exe` (NSIS) or `.msi` installer with in-app updates, or portable `.zip` updated by hand |
| macOS (Universal) | `.dmg` for Intel and Apple Silicon |
| Linux | `.deb`, `.rpm`, or `.AppImage` |

> Version 3.8.1 and earlier mistake `.msi` installs for the portable build and only open the download page. Install a newer version by hand once; in-app updates work from then on.

Open the application to scan local session directories. You must have used at least one supported CLI and have its session files available.

| Source | Session location |
|---|---|
| Claude Code | `~/.claude/projects/` |
| Codex CLI | `~/.codex/sessions/`, `~/.codex/archived_sessions/` |
| Grok CLI | `$GROK_HOME/sessions/`, or `~/.grok/sessions/` |
| Oh My Pi | Default/named profile session directories under `~/.omp/agent/`, or an initialized `$XDG_DATA_HOME/omp/` on Linux/macOS |
| Gemini CLI | `~/.gemini/tmp/<project>/chats/` |
| Antigravity | `~/.gemini/antigravity*/brain/` (IDE and CLI) |

### Web server

Run it on a headless server and open it in a browser:

```bash
./session-web                                  # loopback only: http://127.0.0.1:3000
./session-web --host 0.0.0.0 --token my-secret  # LAN / public (token required)
```

Options, Docker, security advice, and multiple machines: [docs/deployment.en.md](./docs/deployment.en.md).

## Features at a glance

| Feature | What it does |
|---|---|
| Six sources | Browse local Claude Code, Codex CLI, Grok CLI, Oh My Pi, Gemini CLI, and Antigravity sessions in one place |
| Reading | Smart mode groups consecutive tool activity and reasoning. Text only retains prose and tool error alerts. Full shows individual messages. Use `Aa` to adjust text, spacing, column width and code wrapping. Long code blocks can be expanded or copied. |
| Continuous scrolling | Scrolling loads adjacent messages in either direction. Load all works from the middle too. Jump between questions or use focus mode to hide navigation and the composer (`Esc` to exit). The main pane remembers the last 100 reading positions locally by node, source and session. Direct links take priority. |
| Find in conversation | Press `Ctrl+F` (`⌘F` on macOS) in the message view to search all saved questions and replies, optionally including reasoning, tool calls and output. Use `Enter` / `Shift+Enter` to cycle through matches and `Esc` to close. Search matches literal source text, ignores ASCII case and shows highlighted excerpts for long blocks. |
| Organizing | Aliases, tags, bookmarks, Git worktrees grouped by repository, export (JSON / Markdown / HTML; everything, with tool summaries, or conversation only), batch delete to the recycle bin |
| Keep working | One-click terminal resume (all six sources; Antigravity CLI sessions only), fork from any question; in-app chat with approvals for Claude, Codex and Antigravity CLI sessions; repair Claude thinking blocks that fail with 400 after a provider switch |
| Session transfer | Export whole sources or chosen projects into one `.zip` and import it on another computer, with path mapping and skip / backup-and-overwrite on conflicts (Antigravity: backup export only); move a project folder on this machine and its sessions follow |
| Search and stats | Full-text search across all projects of the current source, with an optional index; tokens, costs, and per-request bills for all six sources (cc-switch accounting: per-message deduplication, subagents and compressed Codex sessions included, tool-reported costs preferred), kept after sessions are deleted and exportable as CSV / JSON; priced from LiteLLM's community price list (optional daily online update) |
| Web and machines | `session-web` in the browser, multiple nodes, token and origin checks |
| More | Per-source Skills (including the shared `~/.agents/skills`), MCP / plugin configuration across machines, Codex provider sync and old-session repair, invalid-item cleanup, two-level sidebar and Apps page, Chinese/English UI, in-app updates |

Full details are in [docs/features.en.md](./docs/features.en.md).

## Documentation

| Document | Contents |
|---|---|
| [Screenshots](./docs/screenshots.en.md) | Every screen |
| [Features](./docs/features.en.md) | Full description of each feature |
| [Web server and deployment](./docs/deployment.en.md) | Options, Docker, security, multiple machines |
| [Development](./docs/development.en.md) | Local setup, builds, tech stack, architecture, REST API, release, roadmap |
| [Dependency security](./docs/dependency-security.md) | Security updates, the official GLib backport, automated audits, and validation scope (Chinese) |
| [CHANGELOG](./CHANGELOG.md) | Release history |

## Releases and contributing

The version in `package.json` is authoritative. Run `npm run sync-version` to synchronize Cargo manifests and Tauri configuration. Pushing a version tag triggers desktop packages, the Linux web executable, Docker images, updater signatures, and the release manifest.

Issues and pull requests are welcome. See [CHANGELOG.md](./CHANGELOG.md) for release history and the [feature guide](./docs/features.en.md) for the feature checklist.

## License

[MIT](./LICENSE). Third-party licenses are listed in [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md).
