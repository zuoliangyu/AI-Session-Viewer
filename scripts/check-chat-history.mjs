import assert from "node:assert/strict";
import { registerHooks } from "node:module";

// The real stores and hooks against a session file kept in memory: a turn is
// recorded while it streams, and history takes over without showing it twice.
let host;
const equalDeps = (left, right) => left?.length === right?.length && left.every((value, index) => Object.is(value, right[index]));
class HookHost {
  slots = [];
  render(callback) {
    host = this;
    this.index = 0;
    this.pending = [];
    this.dirty = false;
    const result = callback();
    host = null;
    for (const run of this.pending) run();
    return result;
  }
  unmount() { for (const slot of this.slots) slot?.cleanup?.(); this.slots = []; }
}
const slot = (create) => { const index = host.index++; return host.slots[index] ??= create(); };
const React = {
  useSyncExternalStore: (_subscribe, getSnapshot) => getSnapshot(),
  useDebugValue() {},
  useRef: (value) => slot(() => ({ current: value })),
  useState(initial) {
    const owner = host;
    const cell = slot(() => {
      const created = { value: typeof initial === "function" ? initial() : initial };
      created.set = (next) => {
        const value = typeof next === "function" ? next(created.value) : next;
        if (Object.is(value, created.value)) return;
        created.value = value;
        owner.dirty = true;
      };
      return created;
    });
    return [cell.value, cell.set];
  },
  useMemo(create, deps) {
    const index = host.index++;
    if (!equalDeps(host.slots[index]?.deps, deps)) host.slots[index] = { deps, value: create() };
    return host.slots[index].value;
  },
  useCallback: (callback, deps) => React.useMemo(() => callback, deps),
  useEffect(callback, deps) {
    const index = host.index++;
    const owner = host;
    const previous = host.slots[index];
    if (equalDeps(previous?.deps, deps)) return;
    host.pending.push(() => {
      previous?.cleanup?.();
      owner.slots[index] = { deps, cleanup: callback() };
    });
  },
};
globalThis.__historyReact = React;

// ── A session file and the API reading it ──
const files = new Map();
let failRange = null;
let beforeRange = null;
const reads = [];
const copy = (messages) => structuredClone(messages);
globalThis.__historyApi = {
  getProjects: async () => [], getSessions: async () => [],
  refreshProjectsCache: async () => [], refreshSessionsCache: async () => [],
  continueChat: async () => {}, cancelChat: async () => {},
  async getMessages(_source, path, _page, size) {
    const all = files.get(path);
    return { messages: copy(all.slice(-size)), total: all.length, page: 0, pageSize: size, hasMore: all.length > size };
  },
  async getMessagesRange(_source, path, start, end) {
    reads.push([start, end]);
    beforeRange?.(start, end);
    if (failRange?.(start, end)) throw new Error("range unavailable");
    const all = files.get(path);
    const from = Math.min(start, all.length), to = Math.min(end, all.length);
    return { messages: copy(all.slice(from, to)), total: all.length, start: from, end: Math.max(from, to) };
  },
};
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: { getItem: () => null, setItem: () => {} } });
globalThis.requestAnimationFrame = (callback) => queueMicrotask(callback);

const stubs = {
  "../services/api": "export const api = globalThis.__historyApi;",
  "../i18n/index.js": "export const t = (key) => key;",
  "../utils/perfDiagnostics": `export const PERF_DIAGNOSTICS_ENABLED = false;
    export const getMessagesPerfFields = () => ({});
    export const markPendingMessageCommit = () => {};
    export const nextPerfTraceId = () => 'test';
    export const recordPerfDiagnostic = () => {};`,
  react: `const react = globalThis.__historyReact;
    export default react;
    export const { useRef, useState, useMemo, useCallback, useEffect } = react;
    export const useLayoutEffect = useEffect;`,
};
const root = new URL("../src/", import.meta.url).href;
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    const parent = context.parentURL ?? "";
    if (Object.hasOwn(stubs, specifier) && (specifier !== "react" || /\/src\/hooks\/|\/zustand\//.test(parent))) {
      return { url: "asv-history:" + specifier, shortCircuit: true };
    }
    // Application modules import each other without the extension.
    if (specifier.startsWith(".") && parent.startsWith(root) && !/\.\w+$/.test(specifier)) {
      return { url: new URL(`${specifier}.ts`, parent).href, shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url.startsWith("asv-history:")) return { format: "module", source: stubs[url.slice("asv-history:".length)], shortCircuit: true };
    return nextLoad(url, context);
  },
});
const settle = async () => { for (let index = 0; index < 60; index++) await Promise.resolve(); };

try {
  const { useAppStore } = await import("../src/stores/appStore.ts");
  const { useChatStore } = await import("../src/stores/chatStore.ts");
  const { useChatHistoryHandoff } = await import("../src/hooks/useChatHistoryHandoff.ts");
  const { useVisibleHistory } = await import("../src/hooks/useVisibleHistory.ts");
  const { usePaneStatus } = await import("../src/hooks/usePaneStatus.ts");
  const { useSessionWindow } = await import("../src/hooks/useSessionWindow.ts");
  const { notifyFileChanges } = await import("../src/services/fileChanges.ts");
  const { loadToTail } = await import("../src/services/messageLoading.ts");
  const app = () => useAppStore.getState();
  const chat = () => useChatStore.getState();

  let uuid = 0;
  const record = (role, text) => ({ uuid: `r${++uuid}`, parentUuid: null, role, timestamp: new Date().toISOString(), model: null, content: [{ type: "text", text }] });
  const texts = (messages) => messages.map((message) => message.content.map((block) => block.text).join(""));
  const paneId = "messages:main";
  const session = (count) => Array.from({ length: count }, (_, index) => record(index % 2 ? "assistant" : "user", `old ${index}`));

  // What the session page renders: history, then the live area.
  const refresh = () => app().refreshInBackground(true, false, { reason: "chat-complete" });
  function mountPage() {
    const page = new HookHost();
    const catchUp = (from, signal) => loadToTail(useAppStore.getState, from, signal);
    const render = () => page.render(() => {
      const { source, selectedFilePath, messages, messagesTotal, loadedStart, messagesLoading } = app();
      const liveStart = useChatHistoryHandoff(paneId, usePaneStatus(paneId).finished, {
        source, filePath: selectedFilePath, messages, total: messagesTotal, loadedStart, loading: messagesLoading,
      }, refresh, catchUp);
      return useVisibleHistory(messages, loadedStart, liveStart);
    });
    return {
      page,
      render,
      // Render until effects and requests come to rest, like the page does.
      async rest() {
        let visible;
        for (let round = 0; round < 12; round++) { visible = render(); await settle(); }
        return visible;
      },
      shown: () => [...texts(render()), ...texts(chat().getPaneState(paneId).messages)],
    };
  }
  async function openSession(path, count) {
    files.set(path, session(count));
    chat().clearPane(paneId);
    await app().selectSession(path);
    assert.equal(app().loadedEnd, count);
    return mountPage();
  }
  const send = async (prompt) => {
    void chat().continueExistingChatInPane(paneId, "session", "/project", prompt, "model");
    await settle();
  };
  const live = (text) => chat().addStreamLineToPane(paneId, JSON.stringify({ type: "assistant", message: { id: `m-${text}`, content: [{ type: "text", text }] } }));
  const finish = (success = true) => {
    const pane = chat().getPaneState(paneId);
    chat().completePane(paneId, "session", pane.turnId, success);
  };
  const unique = (list) => assert.equal(new Set(list).size, list.length, `Shown twice: ${list.filter((item, index) => list.indexOf(item) !== index)}`);

  // Recorded while streaming: hidden above, because the live area shows it.
  {
    const view = await openSession("stream", 100);
    view.render();
    await send("question");
    files.get("stream").push(record("user", "question"), record("assistant", "step one"));
    live("step one");
    await app().refreshInBackground();
    assert.equal(app().messagesTotal, 102);
    let shown = view.shown();
    unique(shown);
    assert.deepEqual(shown.slice(-3), ["old 99", "question", "step one"]);
    const before = view.render();
    files.get("stream").push(record("assistant", "hidden growth"));
    await app().refreshInBackground();
    assert.equal(view.render(), before, "Hidden growth must not render the thread again");
    files.get("stream").push(record("assistant", "final"));
    live("hidden growth"); live("final");
    finish();
    await view.rest();
    assert.equal(chat().getPaneState(paneId).messages.length, 0, "History owns the finished turn");
    shown = view.shown();
    unique(shown);
    assert.equal(shown.at(-1), "final");
    view.page.unmount();
  }

  // A cancelled turn stays in the live area, together with the next one.
  {
    const view = await openSession("cancel", 40);
    view.render();
    await send("first");
    live("half an answer");
    files.get("cancel").push(record("user", "first"), record("assistant", "half an answer"), record("user", "[Request interrupted by user]"));
    await chat().cancelPane(paneId);
    await app().refreshInBackground();
    await view.rest();
    unique(view.shown());
    assert.deepEqual(view.shown().slice(-3), ["old 39", "first", "half an answer"]);
    await send("second");
    await app().refreshInBackground();
    unique(view.shown());
    files.get("cancel").push(record("user", "second"), record("assistant", "whole answer"));
    live("whole answer");
    finish();
    await view.rest();
    assert.equal(chat().getPaneState(paneId).messages.length, 0);
    unique(view.shown());
    assert.ok(view.shown().includes("half an answer"));
    view.page.unmount();
  }

  // A failed turn too. When someone continues elsewhere, history takes over.
  {
    const view = await openSession("fail", 40);
    view.render();
    await send("ask");
    live("partial");
    files.get("fail").push(record("user", "ask"), record("assistant", "partial"));
    finish(false);
    await app().refreshInBackground();
    await view.rest();
    unique(view.shown());
    assert.equal(chat().getPaneState(paneId).error !== null, true);
    files.get("fail").push(record("user", "from the terminal"), record("assistant", "terminal reply"));
    await app().refreshInBackground();
    await view.rest();
    unique(view.shown());
    assert.equal(view.shown().at(-1), "terminal reply");
    view.page.unmount();
  }

  // Written by another client just before our prompt: only shown by history.
  {
    const view = await openSession("other", 40);
    files.get("other").push(record("user", "other client"), record("assistant", "other reply"));
    view.render();
    await send("mine");
    files.get("other").push(record("user", "mine"));
    await app().refreshInBackground();
    assert.deepEqual(view.shown().slice(-3), ["other client", "other reply", "mine"]);
    await chat().cancelPane(paneId);
    view.page.unmount();
  }

  // The file was rewritten shorter (a rollback) while the turn runs.
  {
    const view = await openSession("rollback", 100);
    view.render();
    await send("again");
    files.set("rollback", [...files.get("rollback").slice(0, 60), record("user", "again"), record("assistant", "new way")]);
    live("new way");
    await app().refreshInBackground();
    unique(view.shown());
    assert.deepEqual(view.shown().slice(-3), ["old 59", "again", "new way"]);
    finish();
    await view.rest();
    assert.equal(chat().getPaneState(paneId).messages.length, 0);
    assert.equal(view.shown().at(-1), "new way");
    view.page.unmount();
  }

  // One turn recorded more than a background refresh fills in (300).
  const longTurn = async (path) => {
    const view = await openSession(path, 50);
    view.render();
    await send("long task");
    files.get(path).push(record("user", "long task"));
    for (let index = 0; index < 700; index++) files.get(path).push(record("assistant", `${path} step ${index}`));
    files.get(path).push(record("assistant", "all done"));
    live("all done");
    finish();
    return view;
  };
  {
    reads.length = 0;
    const view = await longTurn("long");
    await view.rest();
    assert.equal(app().messagesHasNewer, false);
    assert.equal(app().loadedEnd, 752);
    assert.equal(chat().getPaneState(paneId).messages.length, 0, "The turn is handed over once its end is loaded");
    unique(view.shown());
    assert.equal(view.shown().at(-1), "all done");
    assert.deepEqual(reads.slice(0, 3), [[50, 350], [350, 650], [650, 752]], "Catches up in large pages");
    view.page.unmount();
  }
  // Catching up fails: the reply stays, and nothing retries in a loop.
  {
    failRange = (start) => start === 350;
    const consoleError = console.error;
    console.error = () => {};
    const view = await longTurn("offline");
    await view.rest();
    const count = reads.length;
    await view.rest();
    console.error = consoleError;
    assert.equal(reads.length, count, "A failed page isn't requested again and again");
    assert.ok(count < 60);
    assert.equal(app().newerPageFailed, true);
    assert.equal(view.shown().at(-1), "all done");
    unique(view.shown());
    // The reader retries with the button; then history takes over.
    failRange = null;
    await app().loadNewerMessages(300);
    await app().loadNewerMessages(300);
    await view.rest();
    assert.equal(chat().getPaneState(paneId).messages.length, 0);
    assert.equal(view.shown().at(-1), "all done");
    view.page.unmount();
  }
  // Another session is opened while catching up: no request may follow it.
  {
    files.set("target", session(80));
    const view = await longTurn("leaving");
    let opened = null;
    beforeRange = (start) => { if (start === 350 && !opened) opened = app().selectSession("target"); };
    await view.rest();
    beforeRange = null;
    await opened;
    const count = reads.length;
    await view.rest();
    assert.equal(app().selectedFilePath, "target");
    assert.equal(app().loadedEnd, 80);
    assert.deepEqual(app().messages.at(-1).content[0].text, "old 79");
    assert.equal(reads.length, count);
    view.page.unmount();
  }
  // A reader looking at an earlier part keeps it.
  {
    const view = await openSession("reading", 400);
    view.render();
    await send("while reading");
    await app().jumpToMessageIndex(50);
    files.get("reading").push(record("user", "while reading"), record("assistant", "reply"));
    live("reply");
    finish();
    reads.length = 0;
    await view.rest();
    assert.equal(app().loadedStart, 35);
    assert.deepEqual(reads, []);
    assert.equal(view.shown().at(-1), "reply");
    view.page.unmount();
  }

  // Sent before the history arrived (opened from a search result, or the first
  // load failed): the old messages must still show up, even after a cancel.
  {
    files.set("early", session(500));
    chat().clearPane(paneId);
    useAppStore.setState({
      selectedFilePath: "early", messages: [], messagesTotal: 0, loadedStart: 0, loadedEnd: 0, messagesLoading: false,
    });
    const view = mountPage();
    view.render();
    await send("too early");
    live("early reply");
    await app().selectSession("early");
    await view.rest();
    assert.ok(view.shown().includes("old 499"), "History loaded after sending must not be hidden");
    unique(view.shown());
    files.get("early").push(record("user", "too early"), record("assistant", "early reply"));
    await chat().cancelPane(paneId);
    await app().refreshInBackground();
    await view.rest();
    unique(view.shown());
    assert.deepEqual(view.shown().slice(-3), ["old 499", "too early", "early reply"]);
    view.page.unmount();
  }

  // ── Split panes keep a window of their own ──
  {
    files.set("split", session(120));
    const pane = new HookHost();
    const render = () => pane.render(() => useSessionWindow("claude", "split"));
    render();
    await settle();
    let view = render();
    assert.deepEqual([view.loadedStart, view.messages.length, view.total, view.loading], [70, 50, 120, false]);
    // The session grows by 10: loading older pages must not repeat any.
    for (let index = 0; index < 10; index++) files.get("split").push(record("assistant", `added ${index}`));
    void view.loadOlder(); await settle();
    view = render();
    assert.deepEqual([view.loadedStart, view.messages.length], [20, 100]);
    unique(texts(view.messages));
    assert.deepEqual(texts(view.messages).slice(0, 2), ["old 20", "old 21"]);
    // Changes of its own file are appended, others ignored.
    const count = reads.length;
    notifyFileChanges(["/another"]); await settle();
    assert.equal(reads.length, count);
    notifyFileChanges(["split"]); await settle();
    view = render();
    assert.deepEqual([view.loadedStart, view.messages.length, view.total], [20, 110, 130]);
    assert.equal(texts(view.messages).at(-1), "added 9");
    const same = view.messages;
    notifyFileChanges(undefined); await settle();
    assert.equal(render().messages, same, "An unchanged session is not rendered again");
    // More than one page at once.
    for (let index = 0; index < 700; index++) files.get("split").push(record("assistant", `burst ${index}`));
    notifyFileChanges(undefined); await settle();
    view = render();
    assert.equal(view.loadedStart + view.messages.length, 830);
    unique(texts(view.messages));
    // Failures keep what is shown; a rewritten file starts over at its end.
    failRange = () => true;
    void view.loadOlder(); await settle();
    view = render();
    assert.equal(view.olderFailed, true);
    assert.equal(view.messages.length, 810);
    failRange = null;
    files.set("split", session(60));
    notifyFileChanges(undefined); await settle();
    view = render();
    assert.deepEqual([view.loadedStart, view.messages.length, view.total], [10, 50, 60]);
    pane.unmount();
    const after = reads.length;
    notifyFileChanges(undefined); await settle();
    assert.equal(reads.length, after, "A closed pane reads nothing");
  }

  console.log("Chat history checks passed (live overlap, handoff, catching up, split pane windows).");
} finally {
  hooks.deregister();
  delete globalThis.__historyReact;
  delete globalThis.__historyApi;
}
