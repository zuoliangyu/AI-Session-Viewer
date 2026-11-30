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

Browse, search, export, organize, and resume local AI coding conversations in one interface. Claude, Codex, Grok, and Oh My Pi support session browsing, search, export, tags, aliases, deletion, forking, and resume commands; Claude and Codex also support chatting inside the app through the locally installed CLI. Gemini CLI and Antigravity are read-only sources with browsing, search, export, usage statistics, and resume commands (Antigravity: CLI sessions only); Gemini CLI sessions can also be deleted and fully transferred between machines, while Antigravity sessions can only be exported as a backup.

The viewer reads local session files. Browsing does not upload them to a cloud service. Editing metadata, deleting sessions, connecting to remote nodes, syncing configuration, or starting a CLI conversation are explicit user actions.

**Interface language:** Chinese is the default on every system. To use English, click **设置 (Settings)** in the lower-left corner, open **显示设置 (Display)**, and select **English** under **界面语言 / Language**. The change takes effect immediately and is remembered after restarting. Session content and custom names are not translated.

**What's new in v3.5.0:** two new sources, **Gemini CLI** and **Antigravity** (IDE / CLI), with browsing, search, export, session transfer, and resume commands (`gemini --resume`, `agy --resume`; Antigravity CLI sessions only, and Antigravity transfer is export-only). Usage statistics now cover all six sources, following [cc-switch](https://github.com/farion1231/cc-switch)'s accounting: Claude requests are deduplicated by message and include subagents, Codex includes `.jsonl.zst` compressed and archived sessions, and Grok / Oh My Pi gain statistics that prefer the cost the tool reports itself. The sidebar now has two levels (sources and top-level entries on the left, the current source's pages and projects on the right, collapsible), source icons use the official marks, a new **Apps** page was added, and Skills are read from each source's own directory. Code that the desktop app and web server each had their own copy of (source dispatch, chat processes, file watching, …) is now shared, so both behave the same. See [CHANGELOG.md](./CHANGELOG.md#350---2026-11-30).

**Upgrade notes:** statistics change noticeably — historical Claude costs drop after deduplication, and historical Codex costs rise now that compressed sessions are counted; these are corrections, not regressions. The statistics, Codex usage, and Grok / Oh My Pi list cache formats changed, so the first visit rescans once (tens of seconds with many compressed Codex sessions, then served from the disk cache). Compressed Codex sessions are counted in statistics but not yet listed in the session list. App data now lives in the `ai-session-viewer` directory (`%APPDATA%\ai-session-viewer` on Windows, `~/.config/ai-session-viewer` on Linux, `~/Library/Application Support/ai-session-viewer` on macOS); on first start the old `~/.claude-code-viewer/` and `~/.session-viewer-bookmarks.json` (recycle bin, bookmarks, prices, …) are moved there and the old locations removed, so don't keep running an older version alongside. Building from source requires **Rust ≥ 1.91**. Clippy, all Rust tests, TypeScript, and the 20 check scripts pass on Windows; Linux/macOS compilation and production packaging remain unverified.

> ⚠️ **Upgrading from 2.x:** 3.0.0 contains breaking changes (web bind address, token requirement, chat scope). See [CHANGELOG.md](./CHANGELOG.md#300---2026-09-30).

## Screenshots

<table>
  <tr>
    <td><img src="./img/messages.png" width="400" alt="Message view and position rail"></td>
    <td><img src="./img/projects.png" width="400" alt="Projects"></td>
  </tr>
  <tr>
    <td><img src="./img/tool-viewers.png" width="400" alt="Tool call viewers"></td>
    <td><img src="./img/stats.png" width="400" alt="Token and cost statistics"></td>
  </tr>
</table>

More screenshots (search, settings, Codex, dark theme, …) are in [docs/screenshots.en.md](./docs/screenshots.en.md). They use fictional demo data.

## Quick start

### Desktop

Download an installer or portable package from [Releases](https://github.com/zuoliangyu/AI-Session-Viewer/releases).

| Platform | Packages |
|---|---|
| Windows | `.msi`, NSIS `.exe`, or portable `.zip` |
| macOS (Universal) | `.dmg` for Intel and Apple Silicon |
| Linux | `.deb` or `.AppImage` |

Open the application to scan local session directories. You must have used at least one supported CLI and have its session files available.

| Source | Session location |
|---|---|
| Claude Code | `~/.claude/projects/` |
| Codex CLI | `~/.codex/sessions/` |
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
| Reading | Markdown and highlighting, tool viewers, question index and position rail, question summary, Codex trace |
| Organizing | Aliases, tags, bookmarks, export (JSON / Markdown / HTML), batch delete to the recycle bin |
| Keep working | One-click terminal resume (all six sources; Antigravity CLI sessions only), fork from any question; in-app chat for Claude and Codex |
| Session transfer | Export whole sources or chosen projects into one `.zip` and import it on another computer, with path mapping and skip / backup-and-overwrite on conflicts (Antigravity: backup export only); move a project folder on this machine and its sessions follow |
| Search and stats | Cross-project full-text search; tokens, costs, and per-request bills for all six sources (cc-switch accounting: per-message deduplication, subagents and compressed Codex sessions included, tool-reported costs preferred), priced from LiteLLM's community price list (optional daily online update) |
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
