# Web 服务器与部署

**简体中文** | [English](./deployment.en.md) · [← 返回 README](../README.md)

在无 GUI 的服务器上运行 `session-web`，通过浏览器访问；以及 Docker、安全与多机节点。

## Web 服务器

适合无 GUI 的服务器环境，通过浏览器远程访问。二进制为 musl 静态编译，**零系统依赖**，任何 Linux 发行版（Ubuntu、Debian、Rocky、CentOS、Alpine 等）下载即可运行。

**直接运行（推荐）：**

```bash
# 最简启动（默认只监听 127.0.0.1:3000，仅本机可访问）
./session-web

# 局域网/公网访问：监听所有网卡时必须设置 --token，否则拒绝启动
./session-web --host 0.0.0.0 --port 8080 --token my-secret

# 环境变量
ASV_HOST=0.0.0.0 ASV_PORT=8080 ASV_TOKEN=my-secret ./session-web
```

| 参数 | 环境变量 | 默认值 | 说明 |
|------|---------|--------|------|
| `--host` | `ASV_HOST` | `127.0.0.1` | 监听地址（`127.0.0.1` = 仅本机，`0.0.0.0` = 所有网卡） |
| `--port` | `ASV_PORT` | `3000` | 监听端口 |
| `--token` | `ASV_TOKEN` | *(无)* | Bearer Token 认证；监听非本机地址时**必须设置** |
| `--allow-no-auth` | `ASV_ALLOW_NO_AUTH` | 关闭 | 允许非本机地址免认证启动（不安全，仅限可信内网） |
| `--allowed-origins` | `ASV_ALLOWED_ORIGINS` | *(无)* | 额外信任的网页来源，逗号分隔，如 `https://asv.example.com`；无令牌时也作为允许的访问地址 |
| `--allow-approvals` | `ASV_ALLOW_APPROVALS` | 关闭 | 允许续聊客户端批准 CLI 的操作、回答提问，以及使用「自动接受编辑」。能打开对话的人即可在服务器上执行命令 |
| `--allow-skip-permissions` | `ASV_ALLOW_SKIP_PERMISSIONS` | 关闭 | 允许续聊客户端请求跳过权限（Claude 与 Antigravity 为 `--dangerously-skip-permissions`，Codex 为完全访问），也允许「自动接受编辑」 |
| `--allow-client-credentials` | `ASV_ALLOW_CLIENT_CREDENTIALS` | 关闭 | 允许续聊客户端传入自定义 API Key / Base URL |

Web/远程节点查询模型列表时，自定义 Base URL 必须同时提供非空 API Key；使用服务器 CLI 配置时请将两者留空。服务器不会把本机自动发现的密钥发送到客户端指定的地址。桌面本机模式仍可自动发现本机凭据。

### 访问限制

服务器会拒绝其他网站借用你的浏览器发来的请求（返回 403，并说明原因）：

- **没有设置令牌时**，只响应发往以下地址的请求：`localhost` / `127.0.0.0/8` / `[::1]`（任意端口）、`--host` 指定的具体地址，以及 `--allowed-origins` 中的地址。使用 `--host 0.0.0.0 --allow-no-auth` 并通过局域网 IP 或域名访问时，需要把该地址加入 `--allowed-origins`，例如 `--allowed-origins http://192.168.1.5:3000`。
- **写操作与 WebSocket** 若来自网页，该网页必须与服务器同源，或来自本机页面、桌面应用、`--allowed-origins`。
- curl、脚本等命令行客户端不带来源信息，不受来源限制。

设置了令牌的反向代理通常无需额外配置：代理原样转发 `Host`，或通过 HTTPS 用现代浏览器访问，都能识别为同源。若写操作仍返回 403，把对外的地址加入 `--allowed-origins`。

**直接运行 vs Docker：**

|  | 直接运行二进制（推荐） | Docker |
|---|---|---|
| CLI 对话 / Resume | ✅ 完整支持（直接调用宿主机 CLI） | ❌ 容器隔离，无法访问宿主机 CLI |
| 系统依赖 | 无（musl 静态编译） | 需要 Docker |
| 部署方式 | 下载 → `chmod +x` → 运行 | `docker compose up` |
| 适用场景 | **个人服务器、需要对话功能** | **团队共享、只浏览历史记录** |

**Docker 运行：**

```bash
docker compose up        # 前台
docker compose up -d     # 后台
```

挂载路径、端口等在 [`docker-compose.yml`](../docker-compose.yml) 配置。容器监听 `0.0.0.0`，因此**必须设置令牌**：

```bash
ASV_TOKEN=my-secret docker compose up -d
```

默认挂载 Claude Code 与 Codex CLI 的数据目录；Grok CLI、Oh My Pi、Gemini CLI / Antigravity 的挂载已写在文件中，按需取消注释。

收藏、标签、回收站和用量记录等应用数据保存在命名卷 `asv-data`（容器内 `/root/.config/ai-session-viewer`），重建或升级容器后仍会保留；`docker compose down -v` 会删除它。使用 `docker run` 时请自行加上 `-v asv-data:/root/.config/ai-session-viewer`。

Compose 默认固定到已发布的 `3.10.0` 镜像及其 manifest digest，不会随 `latest` 自动变化；它不包含本地尚未发布的修复。升级时先核实新版本及 digest，再设置 `ASV_IMAGE=ghcr.io/zuoliangyu/ai-session-viewer-web:<版本>@sha256:<digest>`，执行 `docker compose pull` 和 `docker compose up -d`。若要部署当前源码，可先运行 `docker build -t asv-web:local .`，再运行 `ASV_IMAGE=asv-web:local ASV_TOKEN=my-secret docker compose up -d`。

Dockerfile 的 Node、Rust、Alpine 基础镜像也固定版本与 digest，由维护者手动升级并在合并前审核与验证。依赖安全检查通过普通 CI、发布前检查及每日定时任务执行，不会自动发布镜像。

> ⚠️ **安全警告**
>
> 应用会读取服务器上各 CLI 的会话目录（如 `~/.claude/projects/`、`~/.codex/sessions/`、`~/.grok/sessions/`、`~/.omp/`、`~/.gemini/`），包含**完整会话记录（可能含 API Key、代码、隐私对话）**。务必按部署场景采取措施：
>
> | 场景 | 建议措施 |
> |------|---------|
> | **仅本机使用** | 默认即 `127.0.0.1`，仅 localhost 可达 |
> | **局域网共享** | 设置 `ASV_TOKEN`，防火墙限制端口仅内网可达 |
> | **公网暴露** | 设置 `ASV_TOKEN` + 前置 Nginx/Caddy 反向代理 + 启用 HTTPS/TLS |
>
> 应用本身**不提供 HTTPS**，明文 HTTP 下 Token 亦明文传输，生产环境务必在反向代理层终止 TLS。

## Web 版与桌面版的差异

| 功能 | 桌面应用 | Web 服务器 |
|------|---------|-----------|
| 恢复会话 | 打开系统终端 | 复制命令到剪贴板 |
| 删除会话 | 移入回收站 | 移入回收站 |
| 会话分叉 | 四来源创建新会话 + 终端打开 | 四来源创建新会话 + 跳转浏览/续聊 |
| CLI 对话 | 本地 spawn CLI 进程 | WebSocket 转发 |
| 自动更新 | 应用内更新 | 不适用 |
| 文件监听 | Tauri 事件 | WebSocket 推送 |
| 认证 | 不需要 | 仅本机监听时可选；非本机监听必须设置 Bearer Token |

## 多机节点

在左侧窄栏底部的机器选择中可注册多个 `session-web` 地址、保存各节点独立的 Bearer Token，并显示当前节点连接状态。切换机器后，项目、会话、搜索、统计、文件监听和 CLI 对话会统一访问所选节点；桌面端的“本机”节点仍使用 Tauri IPC。

- 远程节点必须填写 `http://` 或 `https://` 根地址，不接受 URL 内嵌账号密码
- 桌面端连接远程节点时，文件夹选择和终端恢复按 Web 模式处理，避免误操作本机路径
- 节点配置仅保存在当前客户端的 `localStorage`，不会上传到服务器
- 多机统计当前按所选节点独立展示，不会静默合并
- Skill、MCP 和插件安装声明同步的安全边界见 [`MULTI_NODE_SYNC_DESIGN.md`](../MULTI_NODE_SYNC_DESIGN.md)
