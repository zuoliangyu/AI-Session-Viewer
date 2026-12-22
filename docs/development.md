# 开发指南

**简体中文** | [English](./development.en.md) · [← 返回 README](../README.md)

本地开发、构建、技术栈、架构与 REST API。

## 开发

## 前置要求

- [Node.js](https://nodejs.org/) >= 22（常规开发默认 22.x，仓库提供 `.nvmrc`；专项状态回归需要 24+）
- [Rust](https://www.rust-lang.org/tools/install) >= 1.91（workspace 统一声明；安全依赖升级后的最低版本）
- 至少使用过一种受支持的 CLI（Claude Code、Codex CLI、Grok CLI、Oh My Pi、Gemini CLI 或 Antigravity），本机已有对应的会话目录

**平台依赖（仅桌面应用需要）：**

- **Windows:** [Visual C++ Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) + [WebView2](https://developer.microsoft.com/en-us/microsoft-edge/webview2/)（Win10/11 通常已内置）
- **macOS:** `xcode-select --install`
- **Linux (Ubuntu/Debian):** `sudo apt install libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf`

> Web 服务器版本不需要上述 WebKit/GUI 依赖，只需 Rust 工具链。

## 本地开发

```bash
git clone https://github.com/zuoliangyu/AI-Session-Viewer.git
cd AI-Session-Viewer
npm install
```

Windows 可直接打开统一菜单：

```powershell
.\menu.ps1
```

Linux/macOS 使用对应的 Bash 菜单：

```bash
./menu.sh
```

完整脚本和参数说明见 [scripts/README.md](../scripts/README.md)。

也可以继续直接执行底层命令：

```bash
# 桌面应用开发（Tauri + Vite HMR）
npx tauri dev

# Web 服务器开发
npm run dev:web
```

> **注意**: 桌面应用不能只运行 `npm run dev`，那只会启动 Vite 前端。必须用 `npx tauri dev` 才能同时编译 Rust 后端并启动完整应用。

## 构建

Windows 使用 `.\menu.ps1`，Linux/macOS 使用 `./menu.sh`。菜单中的桌面构建仅生成本地安装包，会临时关闭 updater 产物生成，因此不需要发布签名私钥；正式发布仍由 CI 使用仓库 Secrets 完成签名。下列命令仍可独立使用。

**桌面应用：**

```bash
npx tauri build
```

产物位于 `target/release/bundle/`（`.msi` / `.exe` / `.dmg` / `.deb` / `.AppImage`）。

Linux AppImage 打包使用锁定的 `@tauri-apps/cli` **2.11.4**。该版本包含 [Tauri #15596](https://github.com/tauri-apps/tauri/pull/15596) 的修复，将 `.DirIcon` 和根目录 `.desktop` 改为相对符号链接，避免产物离开构建机器后链接失效。请使用仓库的 `package-lock.json` 安装依赖；无需额外配置 `bundle.linux.appimage.files`。Linux 产物验证方式见 [scripts/README.md](../scripts/README.md#appimage-产物验证)。

**Web 服务器：**

```bash
npm run build:web && cargo build -p session-web --release
```

产出单文件可执行：`target/release/session-web`

**Docker：**

```bash
docker build -t ai-session-viewer-web .
```

## 代码检查

依赖安全审计使用 `node scripts/audit-dependencies.mjs`，只读取锁文件、校验本地补丁并联网查询公告，不安装依赖或编译。审计范围、GLib 官方补丁及剩余停维提示见 [依赖安全维护](./dependency-security.md)。

```bash
npm run check:scripts                     # 轻量脚本与 i18n 回归检查
npm run check:regressions                 # Node.js 24+，状态与并发专项回归，不编译
cargo clippy --workspace -- -D warnings   # Rust lint
npx tsc --noEmit                           # TypeScript 类型检查
```

> Linux 上如果 `cargo check --workspace` / `cargo clippy --workspace` 报 `glib`、`gobject`、`gio`、`libsoup` 等原生库缺失，通常不是 Rust 代码错误，而是桌面端 Tauri 依赖未安装完整。请先按上面的 Linux 桌面依赖说明补齐环境后再检查；如果你当前只开发 Web 服务器，可先只验证 `session-web` 相关目标。

## 会话链接与桌面导航

会话 Markdown 中的 HTTP(S) 和 `mailto:` 链接在桌面端交给系统默认应用打开，Web 端在新标签页打开并隔离 `opener`。页内锚点保留；文件、脚本、自定义协议及相对路径链接仅显示文字，不作为应用路由执行。桌面主 WebView 额外限制为完整匹配的应用来源；开发模式仅额外允许 `devUrl` 指定的协议、主机和端口，避免远程页面获得本地 IPC 权限。

`node scripts/check-markdown-links.mjs` 使用内存模拟验证链接过滤与系统浏览器调用，不实际打开链接。Rust 导航限制用例位于 `src-tauri/src/navigation.rs`，需手动编译运行。

## 技术栈

| 层级 | 技术 |
|------|------|
| 桌面框架 | [Tauri v2](https://v2.tauri.app/) (Rust + WebView) |
| Web 服务器 | [Axum](https://github.com/tokio-rs/axum) 0.8 + WebSocket |
| 前端 | React 19 + TypeScript + Vite 6 |
| 样式 | Tailwind CSS 3 + @tailwindcss/typography |
| 状态管理 | Zustand 5 |
| 国际化 | i18next + react-i18next（简体中文 / English） |
| Markdown | react-markdown 9 + remark-gfm + react-syntax-highlighter |
| 图表 | Recharts 2 |
| 共享核心 | session-core（Rust crate，models/provider/search/stats） |
| 并行搜索 | Rayon 1.10 (Rust) |
| 自动更新 | tauri-plugin-updater 2 (Rust) |

## 架构

```
              React 前端（100% 复用）
   ┌──────────────────────────────────────┐
   │  Zustand Store + Components          │
   │  ┌──────────┐    ┌────────────────┐  │
   │  │tauriApi.ts│    │  webApi.ts     │  │
   │  │(invoke)   │    │  (fetch/ws)    │  │
   │  └─────┬─────┘    └───────┬────────┘  │
   └────────┼───────────────────┼──────────┘
            │                   │
    Tauri IPC              REST + WebSocket
            │                   │
   ┌────────┴────────┐  ┌──────┴─────────┐
   │   src-tauri/    │  │  session-web/  │
   │  (Tauri 桌面)   │  │  (Axum HTTP)   │
   └────────┬────────┘  └──────┬─────────┘
            │                  │
            └────────┬─────────┘
                     │
           ┌─────────┴─────────┐
           │   session-core    │  ← 共享 Rust 核心
           │ models / provider │
           │ search / stats    │
           └─────────┬─────────┘
                     │
          ┌──────────┼──────────┐
          │          │          │
     ~/.claude/  ~/.codex/   文件系统
```

前端通过编译时变量 `__IS_TAURI__` 自动切换 API 层（Tauri invoke vs HTTP fetch），组件代码 100% 复用。

## REST API

Web 服务器暴露以下 REST API，可供自定义客户端调用。`source` 取 `claude`、`codex`、`grok`、`omp`、`gemini`、`antigravity`；设置了令牌时需带 `Authorization: Bearer <token>`。浏览器页面跨域调用还受[访问限制](./deployment.md#访问限制)约束。参数名后的 `?` 表示可选。

**项目与会话**

| 方法 | 路径 | 参数 | 说明 |
|------|------|-----------|------|
| GET | `/api/projects` | `source, rebuild?` | 获取项目列表；`rebuild=true` 丢弃缓存重新扫描 |
| DELETE | `/api/projects` | `source, projectId, level?` | 删除项目 |
| PUT | `/api/projects/alias` | JSON `source, projectId, alias` | 设置项目别名 |
| GET | `/api/source-locations` | — | 各数据源的会话目录及是否检测到 |
| GET | `/api/scan-progress` | — | 冷启动扫描进度 |
| GET | `/api/sessions` | `source, projectId, refresh?` | 获取会话列表；`refresh=true` 先检查磁盘上的变化 |
| GET | `/api/sessions/invalid` | `source, projectId` | 空会话与损坏的会话 |
| DELETE | `/api/sessions` | `source, filePath, projectId?, sessionId?, onlyIfEmpty?` | 删除会话；`onlyIfEmpty=true` 时会话已有消息则拒绝 |
| PUT | `/api/sessions/meta` | JSON `source, projectId, sessionId, alias, tags, filePath?` | 更新会话别名和标签 |
| POST | `/api/sessions/rename` | JSON `source, projectPath, sessionId, alias` | 重命名正在对话的会话 |
| POST | `/api/sessions/fork` | JSON `source, originalFilePath, userMsgUuid` | 从某条提问分叉出新会话 |
| POST | `/api/sessions/repair-thinking` | JSON `source, filePath, mode?, apply?` | 修复 Claude 会话的 thinking 块；`apply` 缺省时只预览 |
| GET | `/api/tags` | `source, projectId` | 获取项目内所有标签 |
| GET | `/api/cross-tags` | `source` | 获取跨项目全局标签 |

**消息、搜索与导出**

| 方法 | 路径 | 参数 | 说明 |
|------|------|-----------|------|
| GET | `/api/messages` | `source, filePath, page, pageSize, fromEnd` | 分页加载消息 |
| GET | `/api/messages/range` | `source, filePath, start, end` | 加载 `[start, end)` 区间的消息 |
| GET | `/api/messages/questions` | `source, filePath` | 精简提问目录（与消息绝对索引一致） |
| POST | `/api/messages/find` | JSON `source, filePath, query, includeDetails` | 搜索当前会话所有分页中的已解析消息，按顺序返回 `{messageIndex, blockIndex, count}[]`。索引从 0 开始，次数按不重叠匹配计算。可选包含思考、工具调用和输出，数据源解析时已截去的内容不参与搜索 |
| GET | `/api/messages/location` | `source, filePath, messageId` | 返回 `{ messageIndex: number \| null }`；支持任意消息角色，未找到为 `null` |
| GET | `/api/message-image` | `source, filePath, imageRef` | 读取消息中的一张图片 |
| GET | `/api/trajectory` | `source, filePath, maxRecords?, beforeRecord?, fast?` | 加载 Codex Turn / Step 轨迹与事件账本 |
| GET | `/api/search` | `source, query, maxResults?, scope?, tags?, clientId?, sequence?` | 全局搜索；`tags` 为 JSON 字符串数组 |
| GET | `/api/export` | `source, filePath, format, content?` | 导出会话为 JSON / Markdown / HTML；`content` 为 `full`（默认）/ `summary` / `conversation` |

**统计、价格与收藏**

| 方法 | 路径 | 参数 | 说明 |
|------|------|-----------|------|
| GET | `/api/stats` | `source, timeZone?` | Token 统计汇总（含 cache / cost，IANA 时区默认 UTC） |
| GET | `/api/stats/requests` | `source, projectId?, sessionId?, startDate?, endDate?, model?, page?, pageSize?, timeZone?` | 按所选时区筛选逐请求账单 |
| GET | `/api/stats/projects` | `source` | 项目花费排行（按 cost 降序） |
| GET | `/api/stats/session` | `source, filePath` | 单会话累计账单 + 每条请求明细 |
| GET | `/api/pricing` | — | 价格来源状态（内置快照 / 在线数据、更新时间、上次错误） |
| PUT | `/api/pricing/auto-update` | JSON `enabled` | 开关在线更新价格；关闭时删除已下载数据 |
| POST | `/api/pricing/refresh` | — | 立即下载 LiteLLM 价格表（需已开启在线更新） |
| GET | `/api/bookmarks` | `source?` | 获取收藏列表 |
| POST | `/api/bookmarks` | *(JSON body)* | 添加收藏 |
| DELETE | `/api/bookmarks/{id}` | — | 删除收藏 |

**回收站与会话迁移**

| 方法 | 路径 | 参数 | 说明 |
|------|------|-----------|------|
| GET | `/api/recyclebin` | — | 回收站列表 |
| POST | `/api/recyclebin/{id}/restore` | — | 还原 |
| DELETE | `/api/recyclebin/{id}` | — | 永久删除一项 |
| POST | `/api/recyclebin/empty` | — | 清空回收站 |
| POST | `/api/recyclebin/cleanup-orphans` | `source` | 清理空项目目录 |
| POST | `/api/transfer/export/preview` | *(JSON body)* | 预览导出内容与无法包含的文件 |
| POST | `/api/transfer/export` | *(JSON body)* | 开始导出迁移包，返回 `jobId` |
| GET | `/api/transfer/jobs/{id}` | — | 导出 / 导入 / 搬家任务的进度与结果 |
| POST | `/api/transfer/jobs/{id}/cancel` | — | 取消任务 |
| GET | `/api/transfer/exports/{id}/download` | `ticket?, name?` | 下载迁移包；设置了令牌时用一次性票据认证 |
| DELETE | `/api/transfer/exports/{id}` | — | 删除服务器上的迁移包 |
| POST | `/api/transfer/uploads` | *(zip body)* | 上传迁移包，返回 `uploadId` |
| GET | `/api/transfer/uploads/{id}/preview` | — | 预览上传的迁移包 |
| DELETE | `/api/transfer/uploads/{id}` | — | 删除上传的迁移包 |
| POST | `/api/transfer/import` | JSON `uploadId` + 导入选项 | 开始导入 |
| POST | `/api/transfer/relocate/preview` | *(JSON body)* | 预览项目搬家 |
| POST | `/api/transfer/relocate` | *(JSON body)* | 开始项目搬家 |

**Skills、配置同步与 Provider 同步**

| 方法 | 路径 | 参数 | 说明 |
|------|------|-----------|------|
| GET | `/api/skills` | `source?, projectPath?` | 列出全局 / 插件 / 项目级 skills |
| GET | `/api/skills/content` | `path` | 读取单个 `SKILL.md` 全文 |
| POST | `/api/skills/import` | `source?, scope, projectPath?, overwrite?, archiveName?` + *(zip body)* | 导入 skill 压缩包 |
| DELETE | `/api/skills` | `source?, scope, projectPath?, slug` | 删除全局 / 项目 skill |
| GET | `/api/skills/sync-export` | `slug` | 打包一个 Claude 全局 skill，供跨机同步 |
| POST | `/api/skills/sync-apply` | `slug, overwrite?` + *(zip body)* | 写入跨机同步的 skill |
| GET | `/api/sync/config-manifest` | — | MCP 声明（已脱敏）与插件声明 |
| POST | `/api/sync/mcp-apply` | JSON `client, name, config, expectedHash, overwrite?` | 写入一条 MCP 声明；目标已变化时拒绝 |
| GET | `/api/provider-sync/status` | — | Codex provider 同步状态总览 |
| POST | `/api/provider-sync/sync` | JSON `provider?, keep?` | 同步老 rollout / SQLite 到当前 provider |
| POST | `/api/provider-sync/switch` | JSON `provider, keep?` | 改 config.toml + 同步到新 provider |
| POST | `/api/provider-sync/clone` | JSON `filePaths, provider, keep?` | 把会话复制到另一个 provider |
| POST | `/api/provider-sync/repair` | JSON `providers, template?, keep?` | 修复缺少 provider 定义的旧会话 |
| POST | `/api/provider-sync/restore` | JSON `backupDir, options?` | 从备份恢复（粒度可选） |
| POST | `/api/provider-sync/prune` | `keep` | 清理旧备份只保留 N 份 |

**CLI 与实时连接**

| 方法 | 路径 | 参数 | 说明 |
|------|------|-----------|------|
| GET | `/api/cli/detect` | — | 检测本地已安装的 CLI 工具 |
| GET | `/api/cli/config` | `source` | 读取 CLI 配置（API Key 遮罩） |
| POST | `/api/models` | JSON `source, apiKey?, baseUrl?` | 获取模型列表；自定义 `baseUrl` 必须同时提供 `apiKey` |
| POST | `/api/auth/ws-ticket` | — | 签发 30 秒内有效的一次性票据，用于 WebSocket 与下载 |
| WS | `/ws` | `ticket?` | 文件变更实时推送 |
| WS | `/ws/chat` | `ticket?` | CLI 对话 WebSocket |

## 发布

标签触发，标签必须与 `package.json` 的版本一致：`git tag v3.x.y && git push origin v3.x.y`。

发布工作流先调用同一提交中的 CI 检查，全部通过后才开始打包和发布；检查失败或取消会阻止发布。PR、`main`/`master` 分支提交及手动触发也会运行 CI，标签不会重复触发独立的 CI 工作流。

专项状态回归在独立的 Node.js 24 CI 任务中运行，使用内存 API / WebSocket 和真实状态逻辑，清单见 [scripts/README.md](../scripts/README.md)。每个脚本在独立进程并行执行，避免模拟环境互相影响；它们不替代 Rust/TypeScript 编译和真实界面验证。

GitHub Actions 依次执行：

1. 从 `CHANGELOG.md` 取出该版本的条目，创建**草稿** Release；缺少条目会直接失败
2. 并行构建 Windows、macOS（universal，同时支持 Intel 与 Apple Silicon）、Linux 桌面应用及 `.sig` 签名，Web 服务器 Linux 二进制，以及 Docker 镜像（此时只推送精确版本标签），安装包全部上传到草稿
3. `publish` 任务核对产物清单，用已上传的签名生成 `latest.json`，再公开 Release
4. 公开之后才把 Docker 的 `latest` 与 `主.次` 标签指向新镜像

中途失败时草稿不会公开，用户的应用内更新不受影响。修复临时故障后点 "Re-run failed jobs" 即可继续；需要改代码时，删除草稿和标签后重新打标签，或发布新的修订版本。已公开的版本不能重跑覆盖。

版本工作流：修改 `package.json` 中的 `version` → 执行 `npm run sync-version` → 用 `node scripts/sync-version.mjs check` 只读核对版本 → 写好 `CHANGELOG.md` 条目 → 审查差异、提交并打标签。

同步范围包括 `package-lock.json`、`src-tauri/tauri.conf.json`、三个工作区包的 `Cargo.toml` 和 `Cargo.lock` 中对应的本地包版本。脚本不会重新解析或升级第三方依赖。若锁文件缺失、本地包记录缺失或重复，先修复锁文件再重试。

**发布后更新 Compose 默认镜像：** `docker-compose.yml` 固定了版本和 digest，不会随发布自动变化。`docker-latest` 任务的运行摘要会给出完整的镜像地址（也可以用 `docker manifest inspect --verbose ghcr.io/zuoliangyu/ai-session-viewer-web:<版本>` 查看 digest）。用它替换文件中的默认值，同步更新[部署文档](./deployment.md)中英文版里的版本号，然后提交。

## 路线图

- [x] 中英文界面切换（默认中文）与双语 README
- [x] 六数据源支持（Claude Code + Codex CLI + Grok CLI + Oh My Pi + Gemini CLI + Antigravity）
- [x] 消息详情渲染（Markdown / 代码高亮 / 工具调用 / 思考过程）
- [x] Resume 会话（跨平台终端启动）
- [x] 全局搜索 + Token 统计面板
- [x] 暗色 / 亮色主题切换
- [x] 应用内自动更新
- [x] Web 服务器变体（Axum + Docker）
- [x] 关于作者信息弹窗
- [x] 会话标签与别名系统 + 跨项目标签筛选
- [x] 全局搜索会话分组模式 + 应用内使用说明
- [x] 应用内 CLI 对话（Claude `--resume` / Codex `app-server` 续聊）
- [x] CLI 配置自动检测（API Key / Base URL / 默认模型）
- [x] 工具调用专用查看器（Read/Edit/Write/Bash/Grep/Glob）
- [x] 对话轮次分组 + Token 详细统计 + 虚拟化滚动
- [x] 模型智能记忆与自动选择（持久化 + 历史会话模型匹配）
- [x] 收藏系统（会话级 + 消息级收藏，跳转导航）
- [x] 会话分叉（Fork）— 从任意用户消息处分叉新会话
- [x] 终端类型选择（Windows CMD / PowerShell）
- [x] Docker GLIBC 兼容性修复 + CI 构建流水线加速
- [x] 侧边栏布局优化（macOS 兼容）+ 更新检测移入设置弹窗
- [x] Web 服务器 musl 静态编译 — 零依赖跨发行版运行
- [x] Web 模式 CLI 对话稳定性修复（错误反馈 + 权限确认卡死）
- [x] Web 服务器默认仅监听 127.0.0.1，对外监听必须设置令牌 + 跨站请求与 DNS 重绑定防护 + crypto.randomUUID HTTP 兼容修复
- [x] CLI 对话自定义路径 + 流式增量输出 + ASCII 图表渲染优化
- [x] 项目路径智能解码（文件系统验证）+ 路径不存在警告 + 切换竞态修复
- [x] Codex Provider 同步工具（rollout / SQLite / global-state 三处元数据对齐 + 自动备份与粒度恢复）
- [x] 逐请求账单 / 会话级账单徽标 / 项目花费排行 / 缓存命中率走势（内置模型价格表 + 单日按小时聚合 + 可点选 Legend + 进程内 cache 50ms 响应）
- [x] 会话导出（JSON / Markdown / HTML，单个 + 批量）
- [x] 批量删除会话 / 项目（移入回收站可还原）+ 补齐 Codex 项目删除
- [x] 冷启动扫描进度条 + rayon 限流留核给 UI + 会话/项目列表虚拟化（`@tanstack/react-virtual`）
- [x] Skills 浏览 / 查看全文 / 导入压缩包 / 删除（全局 + 插件 + 项目级，软链安全 + zip-slip 防护）
