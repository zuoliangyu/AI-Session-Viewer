import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

// Render the production components to HTML. Each .tsx file is transpiled on
// its own in memory; there is no type check, bundle or network.
const root = new URL("../src/", import.meta.url).href;
const exists = (url) => { try { readFileSync(fileURLToPath(url)); return true; } catch { return false; } };
globalThis.__IS_TAURI__ = false;
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: () => null, setItem: () => {} } });
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    // Syntax colors need Vite's virtual grammar list.
    if (specifier.endsWith("/SyntaxHighlighter")) return { url: "asv-render:highlighter", shortCircuit: true };
    if (/\.(png|svg)(\?.*)?$/.test(specifier)) return { url: "asv-render:asset", shortCircuit: true };
    if (specifier.endsWith("/utils/perfDiagnostics")) return { url: "asv-render:perf", shortCircuit: true };
    if (specifier.startsWith(".") && context.parentURL?.startsWith(root) && !/\.(js|json|ts|tsx)$/.test(specifier)) {
      const url = [".ts", ".tsx", "/index.ts", "/index.tsx"].map((extension) => new URL(specifier + extension, context.parentURL).href).find(exists);
      assert.ok(url, `${specifier} from ${context.parentURL}`);
      return { url, shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url === "asv-render:asset") return { format: "module", source: "export default 'asset';", shortCircuit: true };
    if (url === "asv-render:perf") return { format: "module", shortCircuit: true,
      source: `export const PERF_DIAGNOSTICS_ENABLED = false;
        export const getMessagesPerfFields = () => ({});
        export const markPendingMessageCommit = () => {};
        export const nextPerfTraceId = () => 'test';
        export const recordPerfDiagnostic = () => {};` };
    if (url === "asv-render:highlighter") return { format: "module", shortCircuit: true,
      source: `import { createElement } from ${JSON.stringify(import.meta.resolve("react"))};
        export const SyntaxHighlighter = ({ children }) => createElement("pre", null, children);` };
    if (url.startsWith(root) && url.endsWith(".tsx")) {
      const { outputText } = ts.transpileModule(readFileSync(fileURLToPath(url), "utf8"), { compilerOptions: {
        module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX, isolatedModules: true,
      } });
      return { format: "module", source: outputText, shortCircuit: true };
    }
    return nextLoad(url, context);
  },
});

try {
  const { MemoryRouter } = await import("react-router-dom");
  const { MarkdownContent } = await import("../src/components/message/MarkdownContent.tsx");
  const { MessageThread } = await import("../src/components/message/MessageThread.tsx");
  const { MessageFallback } = await import("../src/components/message/MessageFallback.tsx");
  const { ThreadSummaryView } = await import("../src/components/message/ThreadSummaryView.tsx");
  const { MessageTOCSidebar } = await import("../src/components/message/MessageTOCSidebar.tsx");
  const { SplitSessionPane } = await import("../src/components/message/SplitSessionPane.tsx");
  const { LiveMessages } = await import("../src/components/chat/LiveMessages.tsx");
  const { useChatStore } = await import("../src/stores/chatStore.ts");
  const html = (component, props) => renderToStaticMarkup(createElement(MemoryRouter, null, createElement(component, props)));

  // Nothing remote is loaded by rendering a message.
  const images = html(MarkdownContent, { content: "![chart](https://track.example.com/p.png) ![dot](data:image/png;base64,iVBORw0KGgo=) ![local](a.png)" });
  assert.equal(images.match(/<img /g).length, 1);
  assert.match(images, /<img src="data:image\/png/);
  assert.match(images, /<button[^>]*>.*track\.example\.com.*点击加载/s);
  assert.match(images, /local.*无法显示/s);
  const linked = html(MarkdownContent, { content: "[![badge](https://img.example.com/b.svg)](https://example.com/)" });
  assert.doesNotMatch(linked, /<img |<button/, "No button inside a link");
  assert.match(linked, /<a href="https:\/\/example.com\/".*img\.example\.com/s);

  // Long code is folded in history, but never while it is being written.
  const code = "```js\n" + "line();\n".repeat(60) + "```";
  assert.doesNotMatch(html(MarkdownContent, { content: code }), /line\(\)/);
  assert.match(html(MarkdownContent, { content: code, streaming: true }), /line\(\)/);
  const long = "word ".repeat(6000);
  assert.match(html(MarkdownContent, { content: long }), /纯文本预览/);
  assert.doesNotMatch(html(MarkdownContent, { content: long, streaming: true }), /纯文本预览/);

  const message = (role, content, uuid) => ({ uuid, parentUuid: null, role, timestamp: null, model: null, content });
  const T = (text) => [{ type: "text", text }];
  const messages = [
    message("user", T("question"), "u1"),
    message("assistant", [{ type: "function_call", name: "shell", arguments: '{"command":"ls"}', call_id: "c1" }], "a1"),
    message("tool", [{ type: "function_call_output", call_id: "c1", output: "file-from-output" }], "t1"),
    message("assistant", T("answer"), "a2"),
  ];
  const thread = { messages, source: "codex", showTimestamp: false, showModel: false, filePath: "/s.jsonl", messageOffset: 40, mode: "full" };
  const rendered = html(MessageThread, thread);
  assert.deepEqual([...rendered.matchAll(/data-message-index="(\d+)"/g)].map((match) => match[1]), ["40", "41", "42", "43"]);
  assert.equal(rendered.match(/file-from-output/g).length, 2, "A tool card shows the output of its own call");
  assert.match(html(MessageThread, { ...thread, mode: "smart" }), /data-reading-start="41" data-reading-end="43"/);

  // Notes the CLI records are one folded line, not a question to fork from.
  const { parseNotice } = await import("../src/services/systemNotice.ts");
  const report = (value) => `<subagent_notification>\n${JSON.stringify(value)}\n</subagent_notification>`;
  const notice = (text) => html(MessageThread, { ...thread, messages: [message("system", T(text), "n1")] });
  const done = notice(report({ agent_path: "/root/reviewer", status: { completed: "report-body" } }));
  assert.match(done, /data-message-index="40"/);
  assert.match(done, /子 Agent reviewer · 已完成/);
  assert.doesNotMatch(done, /report-body|分叉|data-user-msg-id/);
  assert.match(notice("<turn_aborted>\nnote-body\n</turn_aborted>"), /已中断上一轮/);
  assert.deepEqual(parseNotice(report({ agent_path: "/root/reviewer", status: { completed: "report-body" } })),
    { kind: "subagent", agent: "reviewer", status: "completed", detail: "report-body" });
  const uuid = "01234567-89ab-7def-8123-456789abcdef";
  for (const key of ["agent_id", "agent_path"]) {
    const { agent, status, detail } = parseNotice(report({ [key]: uuid, status: "shutdown" }));
    assert.deepEqual([agent, status, detail], ["01234567", "shutdown", JSON.stringify({ [key]: uuid, status: "shutdown" })]);
  }
  for (const broken of ["{", "null", '{"status":null}', '{"status":{"completed":null}}']) {
    const parsed = parseNotice(`<subagent_notification>${broken}</subagent_notification>`);
    assert.deepEqual([parsed.kind, parsed.detail], ["subagent", broken], "Unreadable reports stay as recorded");
  }
  assert.deepEqual(parseNotice("plain"), { kind: "other", detail: "plain" });

  // Archived Codex sessions: forking is disabled with the reason.
  const forkButton = (markup) => markup.match(/<button[^>]*>(?:(?!<\/button>).)*分叉<\/button>/s)[0];
  assert.doesNotMatch(forkButton(rendered), /disabled=""/);
  const blocked = forkButton(html(MessageThread, { ...thread, forkBlocked: "archived reason" }));
  assert.match(blocked, /disabled=""/);
  assert.match(blocked, /title="archived reason"/);
  const question = { messageIndex: 0, messageId: "u1", preview: "question", timestamp: null, parentMessageIndex: null, replyPreview: "", replyModel: null, replyTimestamp: null, hasTool: false };
  const summary = { questions: [question], source: "codex", onSelect() {}, filePath: "/s.jsonl" };
  assert.doesNotMatch(forkButton(html(ThreadSummaryView, summary)), /disabled=""/);
  assert.match(forkButton(html(ThreadSummaryView, { ...summary, forkBlocked: "archived reason" })), /disabled=""/);

  // Each split pane follows its own session: only `archived` blocks the input.
  const session = { sessionId: "id", filePath: "/s.jsonl", projectPath: "/project" };
  const split = (extra) => html(SplitSessionPane, { mode: "full", source: "codex", filePath: "/s.jsonl", showTimestamp: false, showModel: false,
    session: { ...session, ...extra }, cliAvailable: true, fallbackProjectPath: "", splitDirection: "horizontal", onClose() {} });
  const textarea = (markup) => markup.match(/<textarea[^>]*>/)[0];
  const store = useChatStore.getState();
  store.setPaneProjectPath("messages:/s.jsonl", "/project");
  assert.match(textarea(split({ archived: true })), /disabled="".*codex unarchive|codex unarchive.*disabled=""/);
  assert.doesNotMatch(textarea(split({ compressed: true })), /disabled=""/);

  // A message that can't be rendered shows its text, whatever its shape.
  const fallback = (content) => html(MessageFallback, { content, error: new Error("broken"), retry() {} });
  assert.match(fallback([{ type: "text", text: "still readable" }, null, { type: "tool_use", name: "Read", input: "{}" }]), /still readable[^]*Read/);
  for (const content of [undefined, null, "plain", { odd: 1 }]) assert.match(fallback(content), /已改为显示原文/);

  const toc = html(MessageTOCSidebar, { items: [{ id: "u1", preview: "first question", timestamp: null }], activeId: null, onSelect() {}, collapsed: false, onToggleCollapsed() {}, error: "offline", onRetry() {} });
  assert.match(toc, /筛选提问/);
  assert.match(toc, /刷新失败/);

  // The live area subscribes by itself, and explains how a turn ended. On the
  // server a store hook reads the initial state, so the pane is put there.
  const initial = useChatStore.getInitialState();
  const pane = (state) => { initial.panes = { live: { ...store.getPaneState("live"), ...state } }; };
  const area = () => html(LiveMessages, { paneId: "live", source: "codex", onSubmitAnswers() {} });
  const reply = [{ id: "1", role: "assistant", timestamp: "", content: [{ type: "text", text: "received so far" }] }];
  assert.equal(html(LiveMessages, { paneId: "none", source: "codex", onSubmitAnswers() {} }), "");
  pane({ messages: reply, isStreaming: true, retryNotice: "stream disconnected" });
  assert.match(area(), /received so far[^]*正在重试：stream disconnected/);
  pane({ messages: reply, completion: "interrupted" });
  assert.match(area(), /received so far[^]*已中断/);
  pane({ messages: reply, completion: "error", error: "usage limit" });
  assert.match(area(), /received so far[^]*usage limit/);

  // A result next to its call is shown once, in the card of the call. The same
  // command run twice stays two cards; a result without a call is still shown.
  const call = (id, name, input) => ({ type: "tool_use", id, name, input });
  const result = (toolUseId, content) => ({ type: "tool_result", toolUseId, content, isError: true });
  const count = (text) => area().split(text).length - 1;
  const live = (...content) => pane({ messages: [{ id: "1", role: "assistant", timestamp: "", content }] });
  live(call("a", "File", '{"Path":"a.txt"}'), result("a", "invalid arguments"));
  assert.equal(count("invalid arguments"), 1);
  live(call("a", "shell", "git status"), result("a", "not a repo"), call("b", "shell", "git status"), result("b", "not a repo"));
  assert.equal(count("not a repo"), 2);
  live(result("gone", "orphaned output"));
  assert.equal(count("orphaned output"), 1);

  console.log("Chat rendering checks passed (images, code folding, tool results, archived sessions, fallbacks, live area).");
} finally {
  hooks.deregister();
  delete globalThis.__IS_TAURI__;
}
