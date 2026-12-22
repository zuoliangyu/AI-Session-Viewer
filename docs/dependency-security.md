# 依赖安全维护

2026-11-15 完成一次锁文件审计和安全更新。公告库会持续变化，以下结果不替代后续审计。

## 本次更新

- npm：Vite 6.4.6、React Router 7.18.5、PostCSS 8.5.33、lodash 4.18.1，以及相关构建依赖；审计由 17 个受影响包条目降至 0。
- Rust：Tauri 2.12.5、updater 2.14.1、rustls 0.23.46、rustls-webpki 0.103.17、webpki-roots 1.0.12、rusqlite 0.41.1、lru 0.18.5、zip 9.6.0。最低 Rust 版本统一为 1.91。
- YAML：移除停止维护的 `serde_yml` 转接库，直接使用 `noyalib 0.0.60` 的 `compat-serde-yaml` API；保留对技能额外字段的忽略行为。
- 删除未被 workspace 使用的 `src-tauri/Cargo.lock`。依赖解析和审计均以根 `Cargo.lock` 为准。
- `react-syntax-highlighter` 保留 15.x 的渲染接口，通过只针对 `refractor@3.6.0` 的 override 将 Prism 提升到 1.30.0。Typography 的 selector parser 同样限定为安全的 6.x，避免降级插件或升级不兼容接口。上游解除旧版本限制后再移除这两条 override。

## GLib 官方修复回补

Linux GTK3 依赖 GLib 0.18，上游尚未发布包含此修复的兼容版本。直接替换为 GLib 0.20 会破坏 GTK3 依赖关系，因此根 manifest 使用本地 `[patch.crates-io]`。

`vendor/glib-0.18.5/` 保留原发布版本、许可证和内容，只回补 [官方提交 b5a4071](https://github.com/gtk-rs/gtk-rs-core/commit/b5a4071e439bef2b5eea76c3aa25e5ae84839e34) 的两行改动，修复 [RUSTSEC-2024-0429](https://rustsec.org/advisories/RUSTSEC-2024-0429.html)。来源、完整摘要和撤销条件见 [vendor/README.md](../vendor/README.md)。

自动审计仍将这个版本送交 OSV 查询。只有完整文件集合、所有文件 SHA256、官方补丁文件及 Cargo patch 配置均校验通过，才将这条特定公告标为 `remediated`。新增、丢失或变更文件都会失败；新 GLib 公告不在此豁免范围内。不得用修改版本号或全局忽略的方式隐藏告警。

## 剩余维护提示

`proc-macro-error 1.0.4` 的 [RUSTSEC-2024-0370](https://rustsec.org/advisories/RUSTSEC-2024-0370.html) 是停止维护提示，没有独立的已知漏洞。它由 Linux GTK3 的 `glib-macros` / `gtk3-macros` 引入。本次保留该提示，等待兼容上游替换；不另建宏库分支来消除提示。

## 自动审计与更新

```bash
node scripts/audit-dependencies.mjs
node scripts/check-dependency-audit.mjs
node scripts/check-vendored-patches.mjs
```

需要 Node.js 24/npm 和网络，不需要安装项目依赖或 Rust 工具链。第一条命令使用 `npm audit --package-lock-only --ignore-scripts` 和 OSV API，检查根目录、`website/`、`scripts/demo/` 三个 npm 锁文件与 `Cargo.lock`，包含其他平台及可选依赖。后两条是内存/临时文件回归，不访问网络、不编译。

漏洞、未知依赖来源、网络/响应错误、本地补丁校验失败均使审计失败；停止维护提示保持可见。确需例外时写入 `scripts/security-exceptions.json`，必须同时写明精确包版本、公告、理由和到期日期；例外只对该版本的该条公告生效，过期及已无必要的例外会使审计失败。

当前没有例外。VitePress 1.6.4（最新稳定版）声明依赖 Vite 5，而 Vite 5 的安全公告没有对应修复，因此 `website/package.json` 用 `overrides` 固定到已修复的 Vite 6.4.6。VitePress 2 发布稳定版后升级并删除这条覆盖。

CI 在普通检查、发布前以及每日定时运行依赖审计。依赖版本由维护者手动锁定和升级，不启用 Dependabot 等自动升级 PR；审计报出公告时，审查版本兼容性后手动升级。不要直接运行 `npm audit fix --force`。Actions 固定完整提交 SHA，Docker 基础镜像固定版本和 digest。

## 验证边界

首次修复完成了依赖解析、在线审计、补丁完整性、Node 轻量回归与配置检查，未执行编译。随后经用户明确授权，在 Windows 本机运行 `cargo clippy --workspace --locked -- -D warnings` 和 `npx --no-install tsc --noEmit`，修正发现的问题后两项均通过，消息导航定向回归也通过；Rust 工具链为 1.96.1。

尚未执行全量 Rust 测试、生产打包或跨平台编译。Linux 桌面的 GLib 回补、数据库同步、ZIP 导入导出、更新流程与实际外链打开仍需相应平台验证。系统 WebView/WebKit 和已发布容器镜像的完整漏洞扫描不在锁文件审计范围内。
