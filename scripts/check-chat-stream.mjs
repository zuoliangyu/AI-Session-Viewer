import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { readFile } from "node:fs/promises";
import ts from "typescript";
import { sourceModuleUrl } from "./source-modules.mjs";

// Feed CLI output lines to the production store. The API, animation frames and
// timers are in memory; no CLI, session file or network is used.
const savedStorage = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: () => null, setItem: () => {} } });
const saved = { raf: globalThis.requestAnimationFrame, setTimeout: globalThis.setTimeout, clearTimeout: globalThis.clearTimeout };
let frames = [];
globalThis.requestAnimationFrame = (callback) => frames.push(callback);
const timers = new Map();
let timerId = 0;
globalThis.setTimeout = (callback) => { timers.set(++timerId, callback); return timerId; };
globalThis.clearTimeout = (id) => { timers.delete(id); };
const runFrame = () => { const current = frames; frames = []; for (const callback of current) callback(); };
const runTimers = () => { const current = [...timers.values()]; timers.clear(); for (const callback of current) callback(); };

const requests = [];
const answered = [];
let refuseAnswer = null;
globalThis.__chatStreamApi = {
  continueChat: async (params) => { requests.push(params); },
  startChat: async () => "real",
  cancelChat: async () => {},
  answerChatPrompt: async (...call) => {
    answered.push(call);
    if (refuseAnswer) throw new Error(refuseAnswer);
  },
};
const stubs = {
  "../services/api": "export const api = globalThis.__chatStreamApi;",
  "../i18n/index.js": "export const t = (key, values = {}) => key.replace(/{{(\\w+)}}/g, (_, name) => values[name]);",
};
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (Object.hasOwn(stubs, specifier)) return { url: "asv-chat-stream:" + specifier, shortCircuit: true };
    const url = sourceModuleUrl(specifier, context.parentURL);
    return url ? { url, shortCircuit: true } : nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url.startsWith("asv-chat-stream:")) return { format: "module", source: stubs[url.slice("asv-chat-stream:".length)], shortCircuit: true };
    return nextLoad(url, context);
  },
});

try {
  const { useChatStore } = await import("../src/stores/chatStore.ts");
  const { mergeAssistantMessage, settleStream } = await import("../src/services/chatStream.ts");
  const state = () => useChatStore.getState();
  let paneCount = 0;
  const open = (source = "claude") => {
    const id = `pane-${++paneCount}`;
    state().setPaneSource(id, source);
    void state().continueExistingChatInPane(id, "session", "/project", "question", "model");
    const pane = () => state().getPaneState(id);
    return {
      id, pane,
      send: (event, options) => state().addStreamLineToPane(id, JSON.stringify(event), options),
      finish: (success) => state().completePane(id, "session", pane().turnId, success),
      assistants: () => pane().messages.filter((message) => message.role === "assistant"),
      system: () => pane().messages.filter((message) => message.role === "system").map((message) => message.content[0].text),
    };
  };
  const shown = (message) => message.content.map((block) => block.type === "tool_use" ? `tool:${block.id}` : `${block.type}:${block.text}`);
  const event = (value, extra = {}) => ({ type: "stream_event", event: value, ...extra });
  const start = (id) => event({ type: "message_start", message: { id, model: "m", usage: { input_tokens: 9, output_tokens: 1 } } });
  const blockStart = (index, type) => event({ type: "content_block_start", index, content_block: { type } });
  const text = (index, value) => event({ type: "content_block_delta", index, delta: { type: "text_delta", text: value } });
  const thinking = (index, value) => event({ type: "content_block_delta", index, delta: { type: "thinking_delta", thinking: value } });
  const input = (index) => event({ type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: "{" } });
  const stop = event({ type: "message_stop" });
  const assistant = (id, content, usage = { input_tokens: 9, output_tokens: 1 }) => ({ type: "assistant", message: { id, model: "m", content, usage } });
  const T = (value) => ({ type: "text", text: value });
  const K = (value) => ({ type: "thinking", thinking: value });
  const U = (id) => ({ type: "tool_use", id, name: "Bash", input: { command: "ls" } });
  const R = (id) => ({ type: "user", message: { role: "user", content: [{ type: "tool_result", tool_use_id: id, content: "ok" }] } });

  // Both shapes of a reply: one `assistant` event per block, or one for the
  // whole message. With and without partial messages before them.
  const blocks = [K("plan"), T("first I look"), U("t1"), T("then I act"), U("t2")];
  const expected = ["thinking:plan", "text:first I look", "tool:t1", "text:then I act", "tool:t2"];
  for (const partial of [true, false]) {
    for (const shape of ["blocks", "whole", "blocks then whole"]) {
      const { send, assistants } = open();
      if (partial) send(start("msg_1"));
      blocks.forEach((block, index) => {
        if (partial) {
          send(blockStart(index, block.type));
          if (block.type === "tool_use") send(input(index));
          else for (const part of [0, 1]) {
            const value = block.text ?? block.thinking;
            const piece = part ? value.slice(3) : value.slice(0, 3);
            send(block.type === "text" ? text(index, piece) : thinking(index, piece));
          }
        }
        if (shape !== "whole") send(assistant("msg_1", [block]));
      });
      if (shape !== "blocks") send(assistant("msg_1", blocks));
      if (partial) send(stop);
      assert.equal(assistants().length, 1, `${shape}, partial=${partial}`);
      assert.deepEqual(shown(assistants()[0]), expected, `${shape}, partial=${partial}`);
    }
  }

  // The reported bug: text of an earlier message must survive a later tool call.
  const turn = open();
  turn.send(assistant("msg_1", [T("I will read the file")]));
  turn.send(assistant("msg_1", [U("a")]));
  turn.send(R("a"));
  turn.send(assistant("msg_2", [U("b")]));
  turn.send(assistant("msg_3", [T("done")]));
  assert.deepEqual(turn.assistants().map(shown), [["text:I will read the file", "tool:a"], ["tool:b"], ["text:done"]]);
  assert.equal(new Set(turn.pane().messages.map((message) => message.id)).size, turn.pane().messages.length);

  // A block that is never shown still counts in the stream's block index.
  const hidden = open();
  hidden.send(start("msg_1"));
  hidden.send(blockStart(0, "redacted_thinking"));
  hidden.send(blockStart(1, "tool_use"));
  hidden.send(input(1));
  hidden.send(blockStart(2, "text"));
  hidden.send(text(2, "visible"));
  runFrame();
  assert.deepEqual(shown(hidden.assistants()[0]), ["text:visible"]);
  const key = hidden.assistants()[0].id;
  hidden.send(assistant("msg_1", [T("visible")]));
  assert.equal(hidden.assistants()[0].id, key, "Completing a message must not remount it");
  assert.equal(hidden.assistants()[0].content[0].streamIndex, 2);

  // A relay without message ids, and one that omits content_block_start.
  const relay = open();
  relay.send(start(undefined));
  relay.send(text(0, "partial"));
  relay.send(assistant(undefined, [T("partial reply")]));
  relay.send(stop);
  relay.send(assistant(undefined, [T("next")]));
  assert.deepEqual(relay.assistants().map(shown), [["text:partial reply"], ["text:next"]]);

  // Output token counts of 0 don't hide a reply; the CLI's own messages are.
  const usage = open();
  usage.send(assistant("msg_1", [T("kept")], { input_tokens: 0, output_tokens: 0 }));
  usage.send({ type: "assistant", message: { id: "x", model: "<synthetic>", content: [T("API Error")], usage: { output_tokens: 0 } } });
  assert.deepEqual(usage.assistants().map(shown), [["text:kept"]]);

  // Sub-agents stream in parallel; their partial text must not mix in.
  const agents = open();
  agents.send(start("main"));
  agents.send(blockStart(0, "text"));
  agents.send(text(0, "main "));
  agents.send({ ...text(0, "SUB"), parent_tool_use_id: "task" });
  agents.send({ ...assistant("sub", [T("sub reply")]), parent_tool_use_id: "task" });
  agents.send(text(0, "reply"));
  runFrame();
  assert.deepEqual(agents.assistants().map(shown), [["text:main reply"], ["text:sub reply"]]);

  // The final result line repeats the reply; it is shown once.
  const result = open();
  result.send(assistant("msg_1", [T("the answer")]));
  result.send({ type: "result", result: "the answer", duration_ms: 1500 });
  assert.deepEqual(result.system(), ["完成 (1.5s)"]);
  const command = open();
  command.send({ type: "result", result: "Session compacted" });
  assert.deepEqual(command.system(), ["Session compacted"]);

  // Deltas are applied once per frame, in order, and never lost.
  const batch = open();
  batch.send(start("msg_1"));
  batch.send(blockStart(0, "text"));
  let updates = 0;
  const unsubscribe = useChatStore.subscribe(() => { updates++; });
  for (let index = 0; index < 200; index++) batch.send(text(0, `${index} `));
  assert.equal(updates, 0);
  runFrame();
  assert.equal(updates, 1, "200 deltas are one update");
  const all = Array.from({ length: 200 }, (_, index) => `${index} `).join("");
  assert.equal(batch.assistants()[0].content[0].text, all);
  batch.send(text(0, "tail"));
  batch.send(stop);
  assert.equal(batch.assistants()[0].content[0].text, all + "tail", "Another event applies the queue first");
  unsubscribe();
  // Hidden windows get no frames; a timer takes over, and the late frame is harmless.
  const background = open();
  background.send(start("msg_1"));
  background.send(text(0, "in the background"));
  runTimers();
  assert.deepEqual(shown(background.assistants()[0]), ["text:in the background"]);
  runFrame();
  assert.deepEqual(shown(background.assistants()[0]), ["text:in the background"]);

  // Cancelling keeps received text, and later frames cannot bring back a pane.
  const cancelled = open();
  cancelled.send(start("msg_1"));
  cancelled.send(blockStart(0, "text"));
  cancelled.send(text(0, "half"));
  cancelled.send(blockStart(1, "text"));
  await state().cancelPane(cancelled.id);
  assert.deepEqual(shown(cancelled.assistants()[0]), ["text:half"]);
  assert.equal(cancelled.assistants()[0].open, false);
  const cleared = open();
  cleared.send(start("msg_1"));
  cleared.send(text(0, "gone"));
  state().clearPane(cleared.id);
  runFrame();
  assert.equal(cleared.pane().messages.length, 0);

  // Codex: replayed history belongs to pages that don't list the session.
  const notify = (method, params) => ({ type: "notification", method, params });
  const item = (type, id, extra) => notify("item/completed", { item: { type, id, ...extra } });
  const history = { type: "history", data: [{ items: [
    { type: "userMessage", id: "u0", content: [{ type: "text", text: "earlier" }] },
    { type: "agentMessage", id: "a0", text: "earlier reply" },
  ] }] };
  const listed = open("codex");
  listed.send(history, { historyShown: true });
  assert.equal(listed.pane().messages.length, 1, "A session page already shows earlier turns");
  const bare = open("codex");
  bare.send(history);
  assert.equal(bare.pane().messages.length, 3);

  const codex = open("codex");
  codex.send(item("userMessage", "u1", { content: [{ type: "text", text: "question" }] }));
  assert.equal(codex.pane().messages.length, 1, "The echoed prompt is not a second one");
  codex.send(notify("item/agentMessage/delta", { itemId: "a1", delta: "Hel" }));
  codex.send(notify("item/agentMessage/delta", { itemId: "a1", delta: "lo" }));
  codex.send(item("commandExecution", "c1", { command: "ls", aggregatedOutput: "x", exitCode: 0 }));
  codex.send(item("agentMessage", "a1", { text: "Hello" }));
  codex.send(notify("item/agentMessage/delta", { itemId: "a1", delta: "lo" }));
  runFrame();
  assert.deepEqual(shown(codex.assistants()[0]), ["text:Hello"]);
  assert.equal(codex.assistants().length, 2);

  // 1. A declined request is shown without ending the turn.
  codex.send(notify("viewer/requestDeclined", { threadId: "t", turnId: "1", request: "item/tool/requestUserInput", message: "declined: nobody can answer" }));
  assert.deepEqual(codex.system(), ["declined: nobody can answer"]);
  assert.equal(codex.pane().isStreaming, true);
  assert.equal(codex.pane().completion, null);

  // 2. An error that is being retried is a notice, gone when the turn goes on.
  const retry = notify("error", { willRetry: true, error: { message: "stream disconnected" } });
  for (const recovery of [
    notify("item/agentMessage/delta", { itemId: "a2", delta: "x" }),
    notify("item/started", { item: { type: "reasoning", id: "r" } }),
    item("agentMessage", "a3", { text: "back" }),
  ]) {
    codex.send(retry);
    assert.equal(codex.pane().retryNotice, "stream disconnected");
    assert.equal(codex.pane().error, null);
    assert.equal(codex.pane().isStreaming, true);
    codex.send(notify("thread/tokenUsage/updated", { tokenUsage: { last: { inputTokens: 1 } } }));
    assert.equal(codex.pane().retryNotice, "stream disconnected", "Token counts are not progress");
    codex.send(recovery);
    assert.equal(codex.pane().retryNotice, null);
  }
  codex.send(notify("turn/completed", { turn: { status: "completed" } }));
  codex.finish(true);
  assert.equal(codex.pane().completion, "success", "A retried error does not fail the turn");

  const fatal = open("codex");
  fatal.send(notify("item/agentMessage/delta", { itemId: "a", delta: "partial" }));
  fatal.send(notify("error", { willRetry: true, error: { message: "offline" } }));
  fatal.send(notify("error", { willRetry: false, error: { message: "gave up" } }));
  assert.equal(fatal.pane().error, "gave up");
  assert.equal(fatal.pane().retryNotice, null);

  // 3. `turn/completed` also ends failed and interrupted turns.
  for (const [params, completion, error] of [
    [{ turn: { status: "failed", error: { message: "usage limit" } } }, "error", "usage limit"],
    [{ turn: { status: "failed" } }, "error", "Codex 未能完成这一轮对话"],
    [{ turn: { status: "interrupted" } }, "interrupted", null],
    [{ turn: { status: "completed" } }, "success", null],
    [{ turn: { id: "old release" } }, "success", null],
  ]) {
    const { send, finish, pane, assistants, system } = open("codex");
    send(notify("item/agentMessage/delta", { itemId: "a", delta: "received" }));
    send(notify("thread/tokenUsage/updated", { tokenUsage: { last: { inputTokens: 5 } } }));
    send(notify("turn/completed", params));
    finish(completion === "success");
    assert.equal(pane().completion, completion, JSON.stringify(params));
    assert.equal(pane().error, error);
    assert.equal(pane().isStreaming, false);
    assert.deepEqual(assistants().map(shown), [["text:received"]], "Received content is kept");
    assert.equal(system().length, completion === "success" ? 1 : 0, "Only a success is reported as completed");
  }

  // Approvals and questions arrive the same way from every source.
  const approval = (id) => ({ type: "prompt", data: {
    id, toolName: "Bash", title: "Run it?", detail: "ls", reason: "", kind: "approval",
    options: [{ id: "no", label: "", kind: "reject_once" }, { id: "yes", label: "", kind: "allow_once" }, { id: "x", label: "?", kind: "unknown" }],
  } });
  for (const source of ["claude", "codex", "antigravity"]) {
    const { id, pane, send, finish, system } = open(source);
    send(approval("p1"));
    send(approval("p2"));
    assert.deepEqual(pane().prompts.map((entry) => entry.prompt.id), ["p1", "p2"], source);
    assert.deepEqual(pane().prompts[0].prompt.options.map((option) => option.id), ["yes", "no"], "Allowing comes first, unknown kinds are dropped");
    assert.equal(pane().questionPrompted, false);

    const answer = { type: "option", optionId: "yes" };
    await state().answerPrompt(id, "p1", answer);
    assert.deepEqual(answered.at(-1), ["session", "p1", answer]);
    const calls = answered.length;
    await state().answerPrompt(id, "p1", answer);
    assert.equal(answered.length, calls, "An answer is sent once");
    send({ type: "prompt_resolved", data: "p1" });
    assert.deepEqual(pane().prompts.map((entry) => entry.prompt.id), ["p2"]);

    refuseAnswer = "refused";
    await state().answerPrompt(id, "p2", answer);
    refuseAnswer = null;
    assert.equal(pane().prompts[0].error, "refused");
    assert.equal(pane().prompts[0].sending, false, "A refused answer can be given again");

    send({ type: "notice", data: "something to know" });
    assert.deepEqual(system(), ["something to know"]);
    assert.equal(pane().isStreaming, true);
    finish(true);
    assert.equal(pane().prompts.length, 0, "Nothing waits after the turn");
  }
  const asked = open();
  asked.send({ type: "prompt", data: { id: "q", kind: "questions", questions: [{ id: "0", question: "Which?", choices: [{ label: "A" }] }] } });
  assert.equal(asked.pane().questionPrompted, true);
  await state().cancelPane(asked.id);
  assert.equal(asked.pane().prompts.length, 0);

  // Answers are complete or not sent at all.
  const { collectAnswers, pickChoice, typeOther } = await import("../src/services/chatPrompt.ts");
  const single = { id: "a", multiSelect: false, secret: false }, multi = { id: "b", multiSelect: true, secret: false };
  const none = { picked: [], other: "" };
  assert.equal(collectAnswers([single, multi], { a: pickChoice(single, none, "x") }), null);
  assert.deepEqual(typeOther(single, pickChoice(single, none, "x"), "own"), { picked: [], other: "own" });
  const both = typeOther(multi, pickChoice(multi, pickChoice(multi, none, "x"), "y"), " z ");
  assert.deepEqual(collectAnswers([multi], { b: both }), { b: ["x", "y", "z"] });
  assert.deepEqual(collectAnswers([{ ...single, secret: true }], { a: { picked: [], other: " s " } }), { a: [" s "] });

  // The mode belongs to a source; the old switch only meant something to Claude.
  const { readPermissionModes } = await import("../src/services/permissionMode.ts");
  const stored = globalThis.localStorage.getItem;
  globalThis.localStorage.getItem = (key) => key === "chat_skipPermissions" ? "true" : null;
  assert.deepEqual(readPermissionModes(), { claude: "full", codex: "ask", omp: "ask", antigravity: "ask" });
  globalThis.localStorage.getItem = stored;
  state().setPermissionMode("codex", "acceptEdits");
  const sentMode = async (source) => { const count = requests.length; open(source); while (requests.length === count) { runFrame(); await Promise.resolve(); } return requests.at(-1).permissionMode; };
  assert.equal(await sentMode("codex"), "acceptEdits");
  assert.equal(await sentMode("claude"), "ask");

  // ACP: text, thinking and tool calls of one turn, without message boundaries.
  const acp = open("antigravity");
  const update = (sessionUpdate, extra) => acp.send(notify("session/update", { sessionId: "s", update: { sessionUpdate, ...extra } }));
  const chunk = (value) => ({ content: { type: "text", text: value } });
  update("agent_thought_chunk", chunk("hm"));
  update("agent_message_chunk", chunk("I will "));
  update("agent_message_chunk", chunk("look"));
  update("tool_call", { toolCallId: "c", title: "List", kind: "execute", status: "pending", rawInput: { command: "ls" } });
  update("tool_call_update", { toolCallId: "c", status: "completed", content: [{ type: "content", content: { type: "text", text: "a.txt" } }] });
  update("something_new", { content: 1 });
  update("agent_message_chunk", chunk("done"));
  update("usage_update", { used: 1000, size: 2000 });
  runFrame();
  const [work, reply] = acp.assistants();
  assert.deepEqual(work.content.map((block) => block.type), ["thinking", "text", "tool_use", "tool_result"]);
  assert.equal(work.content[1].text, "I will look");
  assert.equal(work.content[2].name, "Bash");
  assert.equal(JSON.parse(work.content[2].input).command, "ls", "An update keeps what it does not repeat");
  assert.equal(work.content[3].content, "a.txt");
  assert.deepEqual(shown(reply), ["text:done"]);
  acp.finish(true);
  assert.equal(acp.pane().completion, "success");
  assert.equal(acp.system().length, 1);

  // Reducers never mutate their input: rendering compares messages by identity.
  const frozen = Object.freeze([Object.freeze({ id: "1", cliMessageId: "m", role: "assistant", timestamp: "",
    open: true, content: Object.freeze([Object.freeze({ type: "text", text: "a", streaming: true })]) })]);
  assert.equal(mergeAssistantMessage(frozen, { ...frozen[0], id: "2", content: [{ type: "text", text: "ab" }] })[0].content[0].text, "ab");
  const settled = settleStream(frozen);
  assert.equal(settleStream(settled), settled, "Nothing to settle returns the same array");

  // Enter that belongs to an input method must not send.
  const { isImeKey } = await import("../src/utils/keyboard.ts");
  assert.equal(isImeKey({ isComposing: true, keyCode: 13 }), true);
  assert.equal(isImeKey({ isComposing: false, keyCode: 229 }), true);
  assert.equal(isImeKey({ isComposing: false, keyCode: 13 }), false);
  const inputFile = ts.createSourceFile("ChatInput.tsx",
    await readFile(new URL("../src/components/chat/ChatInput.tsx", import.meta.url), "utf8"),
    ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  let handler;
  (function find(node) {
    if (ts.isVariableDeclaration(node) && node.name.getText(inputFile) === "handleKeyDown") handler = node.initializer;
    ts.forEachChild(node, find);
  })(inputFile);
  assert.ok(handler);
  const compiled = ts.transpile(`(${handler.getText(inputFile)})`, { target: ts.ScriptTarget.ES2022 });
  let sent = 0;
  const onKeyDown = new Function("isImeKey", "handleSubmit", "openModelSelector", `return ${compiled}`)(isImeKey, () => { sent++; }, () => {});
  const press = (nativeEvent) => onKeyDown({ key: "Enter", shiftKey: false, nativeEvent, preventDefault() {} });
  press({ isComposing: true, keyCode: 13 });
  press({ isComposing: false, keyCode: 229 });
  assert.equal(sent, 0, "Confirming a candidate must not send the message");
  press({ isComposing: false, keyCode: 13 });
  assert.equal(sent, 1);

  console.log("Chat stream checks passed (block merging, frame batching, Codex turn outcomes, prompts, permission modes, ACP updates, IME input).");
} finally {
  hooks.deregister();
  globalThis.setTimeout = saved.setTimeout;
  globalThis.clearTimeout = saved.clearTimeout;
  if (saved.raf) globalThis.requestAnimationFrame = saved.raf; else delete globalThis.requestAnimationFrame;
  if (savedStorage) Object.defineProperty(globalThis, "localStorage", savedStorage); else delete globalThis.localStorage;
  delete globalThis.__chatStreamApi;
}
