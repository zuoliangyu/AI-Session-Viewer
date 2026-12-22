## 改了什么

<!-- 说明问题与做法；有对应 Issue 时写 Closes #编号 -->

## 影响范围

- 数据源：<!-- 全部 / Claude Code / Codex CLI / Grok CLI / Oh My Pi / Gemini CLI / Antigravity -->
- 端：<!-- 桌面（Windows / macOS / Linux） / Web 服务器 / 官网 / 仅文档 -->
- 是否改动用户的会话文件、缓存格式或 REST API：

## 验证

<!-- 只勾选实际运行过的 -->

- [ ] `npm run check:scripts`
- [ ] `npm run check:regressions`（Node.js 24+）
- [ ] `cargo clippy --workspace -- -D warnings` 与 `cargo test --workspace`
- [ ] `npx tsc --noEmit`
- [ ] 在界面中实际操作过（界面改动请附截图，使用虚构数据）

## 检查

- [ ] 界面文案走 `t()`，并已补充 `src/i18n/locales/en.json`
- [ ] 行为变化已写入 `CHANGELOG.md` 的 `[Unreleased]`
- [ ] 描述、截图和测试数据中没有密钥、令牌或真实会话内容
