# AGENTS.md

本文件为 Codex (Codex.ai/code) 提供本仓库的开发指引。

## 重要约束

**禁止执行任何编译/构建命令**（包括但不限于 `cargo build`、`cargo check`、`cargo clippy`、`npx tauri build`、`npm run build`、`tsc` 等）。
完成代码修改后，必须提醒用户手动执行编译验证，例如：
> "代码已修改完毕，请运行 `cargo clippy --workspace -- -D warnings` 和 `npx tsc --noEmit` 验证编译。"

## 常用命令

```bash
# 桌面应用开发（Tauri + Vite HMR，必须用 tauri dev 而不是单独 npm run dev）
npx tauri dev

# Web 服务器开发
npm run build:web          # 构建前端（Web 模式）
cargo run -p session-web   # 启动 Axum 服务器

# 构建生产包（MSI/NSIS/DMG/DEB + 更新签名）
# 需要环境变量 TAURI_SIGNING_PRIVATE_KEY 和 TAURI_SIGNING_PRIVATE_KEY_PASSWORD
npx tauri build

# 构建 Web 服务器
npm run build:web && cargo build -p session-web --release

# 本地开发/构建（PowerShell）
.\menu.ps1                     # Windows 统一菜单
.\scripts\dev.ps1              # 兼容入口：直接启动桌面开发
.\scripts\dev.ps1 -PerfDiagnostics
.\scripts\build.ps1            # 本地构建，不生成 updater 产物，无需签名密钥

# Linux/macOS
./menu.sh                       # Bash 统一菜单
./scripts/dev.sh --perf         # 显式开启性能诊断
./scripts/build.sh              # 本地构建，不生成 updater 产物

# Node 轻量检查
npm run check:scripts                      # Node.js >= 22
npm run check:regressions                  # Node.js >= 24，状态与并发专项回归，不编译

# 代码检查
cargo clippy --workspace -- -D warnings   # Rust lint（全 workspace）
npx tsc --noEmit                           # TypeScript 类型检查

# 前端构建（tauri 会自动调用）
npm run build    # 版本校验 + 图标生成 + tsc -b + vite build

# 将 package.json 版本号同步到 tauri.conf.json、三个 Cargo.toml、Cargo.lock 和 package-lock.json
npm run sync-version
```

## 架构

Cargo Workspace 包含三个 crate：

- **`crates/session-core`** — 共享 Rust 核心库（models/provider/parser/search/stats/state），无 Tauri 依赖
- **`src-tauri`** — Tauri v2 桌面应用后端，依赖 session-core
- **`crates/session-web`** — Axum HTTP 服务器 + WebSocket，依赖 session-core，rust-embed 嵌入前端

前端通过编译时变量 `__IS_TAURI__`（Vite define）自动切换 API 层：
- Tauri 模式：`tauriApi.ts`（invoke IPC）
- Web 模式：`webApi.ts`（HTTP fetch + WebSocket）
- 统一入口：`api.ts`（动态 import）

### 多数据源模式

会话 API 接收 `source` 参数（`"claude" | "codex" | "grok" | "omp" | "gemini" | "antigravity"`），调度到对应 `provider/`：

- `provider/claude.rs` — 读取 `~/.claude/projects/{encoded-path}/`（sessions-index.json + *.jsonl）
- `provider/codex.rs` — 读取 `$CODEX_HOME`（默认 `~/.codex`）下 `sessions/{year}/{month}/{day}/` 与 `archived_sessions/` 的 `rollout-*.jsonl`，以及 Codex 自己压缩的 `.jsonl.zst`
- `provider/grok.rs` — 读取 `$GROK_HOME/sessions/` 或 `~/.grok/sessions/` 下的 `summary.json` + `chat_history.jsonl`
- `provider/omp.rs` — 读取 Oh My Pi 默认或命名 profile 的 session JSONL；Linux/macOS 支持已初始化的 `$XDG_DATA_HOME/omp/`，`PI_CODING_AGENT_DIR` 仅覆盖默认 profile 的非 XDG agent 目录
- `provider/gemini.rs` — 读取 `~/.gemini/tmp/<项目>/chats/session-*.jsonl`（兼容旧版 `.json`），项目根取自 `.project_root` 或 `~/.gemini/projects.json`
- `provider/antigravity.rs` — 读取 `~/.gemini/antigravity{,-cli,-ide,-acp}/brain/<id>/.system_generated/logs/transcript_full.jsonl`；标题/工作区来自只读打开的 `conversation_summaries.db`、`annotations/*.pbtxt` 与 CLI `history.jsonl`

所有 provider 解析为共享的 `models/` 类型（`ProjectEntry`、`SessionIndexEntry`、`DisplayMessage`）。Grok 与 Oh My Pi 接入本地会话浏览、搜索、导出、删除/回收站、分叉、恢复和文件监听；应用内续聊支持 Claude、Codex 与 Antigravity CLI 会话（`src/utils/sources.ts` 的 `INLINE_CHAT_SOURCE_IDS` 与 `sessionSupportsInlineChat`）。Gemini CLI 与 Antigravity 的会话文件只读（Antigravity 续聊由 `agy` 自己写入）：`SessionSourceKind::parse` 不返回它们，因此 fork 与写入路径天然拒绝；会话迁移另走 `transfer::archive::transfer_kind`，Gemini 可导出和导入，Antigravity 仅可导出备份。两者的路径校验在 `paths::validate_session_file` 中单独处理。Gemini 会话可删除进回收站；Antigravity 仅 CLI 会话可删除，由 `agy` 永久删除，不进回收站；续聊（`agy --resume`）同样仅限 `antigravity-cli/brain/` 下的 CLI 会话（`sources::ensure_resumable` / 前端 `sessionSupportsResume`）。Token 统计口径对齐 cc-switch：Claude 走 `stats.rs`（按 `message.id` 全局去重、扫子代理目录），Codex 走 `provider/codex.rs` 的 usage_cache（含 `.jsonl.zst`、archived、重复快照与 fork 重放前缀处理），Gemini / Antigravity / Grok / Oh My Pi 走 `transcript_stats.rs` 的 `BACKENDS` 表（各 provider 提供 `usage_sessions` / `usage_session_for_file` / `transcript_usage`）。Provider 同步仍仅支持已有的 Claude/Codex 能力。

**新增或修改按数据源分发的逻辑时，只改 session-core 一处：**

- `sources.rs` — `Source` 枚举与统一入口（项目/会话列表、删除与归属校验、元数据、消息分页、缓存失效、续聊命令）。Tauri `commands/*` 与 Web `routes/*` 只做传输，不再各自 `match source`。
- `provider/common.rs` — 只读型 provider 共用：`group_projects`、`recycle_project_group`、`cached_page/cached_range`、`SnapshotCache`、截断与短名工具、zstd 多帧解码。
- `stats.rs` — `summarise_records` / `project_costs_from_records` 是所有来源共用的汇总。
- `watcher_batch.rs` — 两端文件监听共用的根目录表与失效分发。
- `chat_cli.rs` — 两端应用内对话的统一入口 `run_turn`，按来源分发到 `claude_chat.rs`（stream-json 控制协议）、`codex_chat.rs`（`codex app-server`）和 `acp_chat.rs`（ACP，目前用于 `agy acp`）；两端各自实现 `ChatSink`。
- `chat_prompt.rs` — 所有来源共用的审批与提问（`ChatPrompts`）和权限模式（`PermissionMode`）；各来源只负责把自己的请求转成 `ChatPrompt`，再把 `PromptAnswer` 转回协议。没有回答一律按拒绝处理。
- `app_dir.rs` — 磁盘缓存的读写（`cache_file` / `read_json_cache` / `write_json_cache`）；`state::FileSignature` 是统一的文件签名。
- 前端：数据源 id、名称、能力判断在不含 JSX 的 `src/utils/sources.ts`（`appStore` 与检查脚本依赖它不引入组件），图标在 `components/layout/sourceOptions.ts`。

### 前端 → 后端通信

```
# Tauri 桌面模式
React 组件 → appStore.ts → api.ts → tauriApi.ts → invoke() → Tauri command → session-core → 文件系统

# Web 服务器模式
React 组件 → appStore.ts → api.ts → webApi.ts → fetch() → Axum route → session-core → 文件系统
```

### 消息分页

消息默认从**末尾**加载（`fromEnd: true`）。`page=0` = 最后一页，`page=1` = 倒数第二页。分页计算使用 `saturating_sub` 模式。JSONL 文件通过 `BufReader` 逐行解析。

### 状态管理

- `appStore.ts` — 主应用状态（source、projects、sessions、messages、search、stats）
- `updateStore.ts` — 独立的自动更新系统 store（`__IS_TAURI__` 守卫）
- 切换数据源（`setSource`）会清空所有下游状态（projects、sessions、messages）

### 后端状态

`AppState` 持有 LRU 缓存（容量 20），以文件路径为 key。通过 `parking_lot::Mutex` 保护。位于 `session-core/src/state.rs`。

### 更新系统

混合更新方式：安装版（MSI/NSIS/DMG/DEB/RPM/AppImage）使用 `tauri-plugin-updater` 应用内下载安装；便携版（Windows ZIP）检测更新后打开 GitHub Release 页面。`get_install_type` 命令读取打包时写入 exe 的安装包类型（`tauri::utils::platform::bundle_type`，MSI / NSIS 为安装版），并以同目录的 `uninstall.exe` 作后备。便携包取自 `target/release` 中未写入类型的 exe，不要改成从安装包里取。Web 模式下自动隐藏更新相关 UI。

### 安全边界

- `session-web` 的 `request_guard.rs` 对所有路由生效：无令牌时 Host 必须是回环地址、`--host` 指定的地址或 `--allowed-origins` 中的地址（防 DNS 重绑定）；写请求与 WebSocket 若带 `Origin`，必须同源或受信。新增路由无需另行检查。
- 桌面端的 CSP 与权限在 `src-tauri/tauri.conf.json` 和 `capabilities/default.json`。脚本只允许应用自身的文件；新增外部资源类型或插件命令时要同步放行。

### 主题系统

CSS 变量定义在 `index.css`（`:root` 浅色，`.dark` 深色）。Tailwind 通过 `tailwind.config.js` 的 theme 扩展引用这些变量。偏好存储在 localStorage。

## 开发约定

- Rust 命令返回 `Result<T, String>` — 错误转字符串传给前端
- Model 使用 `#[serde(rename_all = "camelCase")]` 做 JSON ↔ Rust 字段映射
- React 组件统一使用函数组件 + hooks
- URL 参数中的项目 ID 经过 `encodeURIComponent` 编码（路径含特殊字符）
- UI 默认简体中文，支持手动切换英文；文案通过 `src/i18n/` 管理，两套词典同步更新。组件使用 `useTranslation`，工具函数使用共享 `t`；不得翻译会话原文或用户自定义名称。维护方法见 `src/i18n/README.md`。
- 图标来自 `lucide-react`，样式使用 Tailwind CSS 工具类
- 字体：Inter（正文）+ JetBrains Mono（代码），内嵌 woff2
- Web 模式条件渲染使用 `__IS_TAURI__` 编译时变量

## 构建脚本

位于 `scripts/` 目录：

- **`*.ps1` / `*.sh`** — Windows 与 Linux/macOS 对称的开发、构建、部署、清理、性能分析和轻量检查入口；完整参数见 `scripts/README.md`。
- **`generate-icons.mjs`** — 读取 `src-tauri/app-icon.png`（原图，不随应用打包），对比与 `src-tauri/icons/icon.png` 的修改时间，仅在原图变更时执行 `tauri icon` 重新生成，并更新 `public/favicon.png`。已挂载到 `dev` 和 `build` 脚本。
- **`sync-version.mjs`** — 版本号唯一来源：`package.json`。`sync` 模式写入 `tauri.conf.json`、3 个 `Cargo.toml`（src-tauri、session-core、session-web）、`Cargo.lock` 中对应的本地包，以及 `package-lock.json`；`check` 模式（`build` 时使用）版本不一致则报错阻止构建。
- **`check-project.mjs`** — 运行节点 URL、时区格式化以及聊天/OMP 命令与环境契约的轻量回归检查，由 `npm run check:scripts` 和两个平台菜单调用。
- **`check-regressions.mjs`** — 并行运行状态与并发专项回归（`npm run check:regressions`）；新增的 `check-*.mjs` 若不依赖构建产物，在这里登记并更新 `scripts/README.md` 的清单。
- **`analyze-perf-log.mjs`** — 跨平台性能日志分析核心，PowerShell/Bash 包装器共享同一实现。

## 测试环境

- **Rocky 9 开发机**：VMware 虚拟机，通过 `ssh root@192.168.124.133` 访问，用于 Linux 平台测试

### Rocky 9 常见问题

**端口被占用（Address in use）**

`session-web` 默认绑定 **127.0.0.1**（仅本机；监听 `0.0.0.0` 等非本机地址时必须设置 `--token` / `ASV_TOKEN`，可通过 `--host` 或 `ASV_HOST` 修改），默认监听 **3000** 端口（可通过 `--port` 或 `ASV_PORT` 环境变量修改）。
若启动报 `Failed to bind address: Os { code: 98, kind: AddrInUse }`，执行：

```bash
# 查看占用进程
ss -tlnp | grep :3000

# 杀掉残留的 session-web 进程
pkill -f session-web

# 或换端口启动
ASV_PORT=8080 ./session-web
./session-web --port 8080
```

## 官网（website/）

独立的 VitePress 站点，有自己的 `package.json` / `package-lock.json`，与应用前端无关。

- 手写页面：`website/` 下的 `index.md`、`start.md`、`faq.md` 及 `en/` 对应英文版；主题与组件在 `website/.vitepress/theme/`
- 生成页面：`website/scripts/sync-docs.mjs` 在 dev/build 前把 `docs/*.md`、`CHANGELOG.md` 转为 `guide/*`、`changelog`，并复制 `img/` 与图标（已 gitignore，改原文档，不改生成文件）
- 新增 `docs/` 文档时，同步在 `sync-docs.mjs` 的 `PAGES` 和 `.vitepress/config.mts` 的侧栏中登记
- 本地预览子路径：`BASE_PATH=/AI-Session-Viewer npm run build` 后 `vitepress preview` 也要带同样的 `BASE_PATH`；重新构建后要重启预览服务（它会缓存文件列表）
- 部署：`.github/workflows/website.yml` 发布到 GitHub Pages（`/AI-Session-Viewer/` 子路径）；配置 `NETLIFY_AUTH_TOKEN`、`NETLIFY_SITE_ID` secrets 后同时以根路径发布到 Netlify
- 截图：`scripts/demo/` 生成虚构数据并在 Docker 中截图，见 `scripts/demo/README.md`

## 发布

标签触发，标签必须与 `package.json` 的版本一致：`git tag v3.x.y && git push origin v3.x.y`。所有产物先上传到草稿 Release，全部通过后才公开：
- 桌面应用：Windows（MSI / NSIS / 便携 ZIP）、macOS universal（同时支持 Apple Silicon 与 Intel）、Linux（DEB / RPM / AppImage），附 `.sig` 签名
- Web 服务器 Linux x86_64 二进制（tar.gz）
- Docker 镜像推送到 GHCR；`latest` 与 `主.次` 标签在 Release 公开后才更新
- `publish` 任务核对产物清单并生成 `latest.json`，然后公开 Release

版本工作流：修改 `package.json` 中的 version → 执行 `npm run sync-version` → 在 `CHANGELOG.md` 写好该版本条目（缺少会阻止发布）→ 提交并打标签。构建时会自动校验版本一致性，不一致则阻止构建。发布后把 `docker-compose.yml` 更新为新镜像，步骤见 `docs/development.md`。
