# Web server and deployment

[简体中文](./deployment.md) | **English** · [← Back to README](../README.en.md)

Run `session-web` on a headless server and use it from a browser; plus Docker, security, and multiple machines.

## Web server

The Linux web server is a static musl executable. It runs without WebKit or other desktop GUI dependencies.

```bash
chmod +x ./session-web

# Default: loopback only (127.0.0.1:3000)
./session-web

# Network access: a token is required when binding to a non-loopback address
./session-web --host 0.0.0.0 --port 8080 --token my-secret

# Equivalent environment variables
ASV_HOST=0.0.0.0 ASV_PORT=8080 ASV_TOKEN=my-secret ./session-web
```

| Option | Environment variable | Default |
|---|---|---|
| `--host` | `ASV_HOST` | `127.0.0.1` |
| `--port` | `ASV_PORT` | `3000` |
| `--token` | `ASV_TOKEN` | None; required for non-loopback hosts |
| `--allow-no-auth` | `ASV_ALLOW_NO_AUTH` | Off; allow a non-loopback host without a token (unsafe) |
| `--allowed-origins` | `ASV_ALLOWED_ORIGINS` | None; extra trusted page origins, comma separated, e.g. `https://asv.example.com`; without a token these are also accepted as server addresses |
| `--allow-approvals` | `ASV_ALLOW_APPROVALS` | Off; let chat clients approve CLI actions, answer questions, and use **Accept edits**. Anyone who can open the chat can then run commands on the server |
| `--allow-skip-permissions` | `ASV_ALLOW_SKIP_PERMISSIONS` | Off; let chat clients skip permissions (`--dangerously-skip-permissions` for Claude and Antigravity, full access for Codex); also allows **Accept edits** |
| `--allow-client-credentials` | `ASV_ALLOW_CLIENT_CREDENTIALS` | Off; let chat clients supply their own API key / base URL |

When querying models through Web/remote nodes, a custom Base URL requires an explicit, non-empty API key. Leave both blank to use the server's CLI configuration. Server-discovered keys are never implicitly sent to a client-supplied endpoint. Local desktop mode still supports local credential discovery.

### Access rules

The server refuses requests that another website makes through your browser (status 403, with the reason):

- **Without a token**, it only answers requests addressed to `localhost` / `127.0.0.0/8` / `[::1]` (any port), the specific address given to `--host`, or an address in `--allowed-origins`. If you run `--host 0.0.0.0 --allow-no-auth` and open the server by LAN IP or domain, add that address, e.g. `--allowed-origins http://192.168.1.5:3000`.
- **Writes and WebSockets** from a web page require the page to be same-origin, a local page, the desktop app, or listed in `--allowed-origins`.
- Command-line clients such as curl send no origin and are not affected by the origin rule.

A reverse proxy in front of a server with a token usually needs no extra setup: requests count as same-origin if the proxy forwards `Host` unchanged, or if a modern browser opens the site over HTTPS. If writes still return 403, add the public address to `--allowed-origins`.

## Docker

```bash
docker compose up -d
```

Configure mounts and ports in [docker-compose.yml](../docker-compose.yml). The container binds `0.0.0.0`, so a token is **required**: `ASV_TOKEN=my-secret docker compose up -d`.

Claude Code and Codex CLI data are mounted by default. Mounts for Grok CLI, Oh My Pi, and Gemini CLI / Antigravity are included as comments; enable the ones you use.

Application data such as bookmarks, tags, the recycle bin, and usage records lives in the named volume `asv-data` (`/root/.config/ai-session-viewer` in the container) and survives rebuilding or upgrading the container; `docker compose down -v` deletes it. With `docker run`, add `-v asv-data:/root/.config/ai-session-viewer` yourself.

Compose pins the published `3.10.0` image and its manifest digest; it does not follow `latest` or include unpublished local fixes. To upgrade, verify the new version and digest, set `ASV_IMAGE=ghcr.io/zuoliangyu/ai-session-viewer-web:<version>@sha256:<digest>`, then run `docker compose pull` and `docker compose up -d`. To deploy the current source instead, run `docker build -t asv-web:local .`, then `ASV_IMAGE=asv-web:local ASV_TOKEN=my-secret docker compose up -d`.

The Dockerfile also pins Node, Rust, and Alpine base-image versions and digests; maintainers upgrade them by hand and review and validate each change before merging. Dependency security checks run in regular CI, before releases, and daily; they do not publish images automatically.

| | Native web executable | Docker |
|---|---|---|
| Browse, search, statistics | Supported | Supported |
| Host CLI conversations | Calls the installed host CLI | Host CLIs are inaccessible due to container isolation |
| Runtime requirement | Static Linux executable | Docker |
| Typical use | Personal server with CLI access | Shared history browser |

**Access protection:** session histories may contain source code, credentials, and private conversations. Local use needs nothing extra — the default bind is `127.0.0.1`. For LAN access, configure a token and restrict the port with a firewall. For public access, also use an HTTPS reverse proxy such as Nginx or Caddy. The server itself does not provide HTTPS; tokens sent over plain HTTP are not encrypted.

## Desktop and web differences

| Feature | Desktop | Web |
|---|---|---|
| Resume | Open a system terminal | Copy a resume command |
| Delete session | Move to recycle bin | Move to recycle bin |
| Fork | Create a session and open its terminal | Create and navigate to the new session |
| In-app chat | Local CLI process | Server CLI through WebSocket |
| Updates | In-app updater / release link | Manual deployment |
| File changes | Tauri events | WebSocket events |
| Authentication | None for local IPC | Optional on loopback; bearer token required for network binds |

## Multiple machines

Register `session-web` root URLs in the sidebar's machine selector. Each node has its own token and connection status. Browsing, search, statistics, file watching, and chat use the selected node. The desktop's local node continues to use Tauri IPC.

- Use an `http://` or `https://` root URL without embedded credentials.
- Remote folder selection and resume behavior follow web mode, even from the desktop app.
- Node preferences stay in the current client's localStorage.
- Statistics are displayed per node rather than merged.
- See [MULTI_NODE_SYNC_DESIGN.md](../MULTI_NODE_SYNC_DESIGN.md) for synchronization boundaries.
