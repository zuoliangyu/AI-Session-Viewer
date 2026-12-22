import assert from "node:assert/strict";
import { registerHooks } from "node:module";

// Run the real store against deferred in-memory API responses: background
// refreshes at the tail, page sizes, and failures that must stay visible.
const requests = [];
const defer = (method) => (...args) => new Promise((resolve, reject) => {
  requests.push({ method, args, resolve, reject });
});
globalThis.__storeCheckApi = {
  getProjects: async () => [],
  getSessions: async () => [],
  getMessages: defer("tail"),
  getMessagesRange: defer("range"),
  getStats: defer("stats"),
  getProjectCosts: defer("costs"),
  listBookmarks: defer("bookmarks"),
  addBookmark: defer("addBookmark"),
  removeBookmark: defer("removeBookmark"),
};
Object.defineProperty(globalThis, "localStorage", {
  configurable: true,
  value: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
});
const stubs = {
  "../services/api": "export const api = globalThis.__storeCheckApi;",
  "../utils/perfDiagnostics": `export const PERF_DIAGNOSTICS_ENABLED = false;
    export const getMessagesPerfFields = () => ({});
    export const markPendingMessageCommit = () => {};
    export const nextPerfTraceId = () => 'test';
    export const recordPerfDiagnostic = () => {};`,
};
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (Object.hasOwn(stubs, specifier)) return { url: "asv-store-test:" + specifier, shortCircuit: true };
    if (specifier === "../utils/dateTime" || specifier === "../utils/sources") {
      return { url: new URL(`${specifier.replace("../", "../src/")}.ts`, import.meta.url).href, shortCircuit: true };
    }
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url.startsWith("asv-store-test:")) {
      return { format: "module", source: stubs[url.slice("asv-store-test:".length)], shortCircuit: true };
    }
    return nextLoad(url, context);
  },
});
const savedConsoleError = console.error;
console.error = () => {}; // Failures below are expected.

const messages = (start, end, edited = Infinity) => Array.from({ length: end - start }, (_, i) => ({
  uuid: `m${start + i}`, role: "user",
  content: [{ type: "text", text: start + i >= edited ? `edited ${start + i}` : `${start + i}` }],
}));
const tail = (total, edited) => ({ total, hasMore: total > 30, messages: messages(Math.max(0, total - 30), total, edited) });
const range = (start, end, total = end) => ({ start, end, total, messages: messages(start, end) });
const settle = () => new Promise((resolve) => setImmediate(resolve));
const last = () => requests.at(-1);

try {
  const { useAppStore } = await import("../src/stores/appStore.ts");
  const state = () => useAppStore.getState();
  const openWindow = (start, end, total = end, extra = {}) => useAppStore.setState({
    source: "claude", selectedProject: null, selectedFilePath: "A",
    messagesGeneration: state().messagesGeneration + 1,
    messages: messages(start, end), messagesTotal: total, loadedStart: start, loadedEnd: end,
    messagesHasMore: start > 0, messagesHasNewer: end < total, messagesLoading: false, messagesError: null,
    olderPageFailed: false, newerPageFailed: false, ...extra,
  });
  // Resolves once the tail page is answered; `finished` may still await a gap read.
  const startRefresh = async (response) => {
    const finished = state().refreshInBackground();
    await settle();
    assert.equal(last().method, "tail");
    last().resolve(response);
    await settle();
    return { finished };
  };
  const refresh = async (response) => (await startRefresh(response)).finished;
  const expectWindow = (start, end, total, label) => {
    assert.equal(state().loadedStart, start, label);
    assert.equal(state().loadedEnd, end, label);
    assert.equal(state().messagesTotal, total, label);
    assert.equal(state().messages.length, end - start, label);
    assert.equal(state().messagesHasMore, start > 0, label);
    assert.equal(state().messagesHasNewer, end < total, label);
  };

  // Tail refresh: appended messages join the window the user already loaded.
  openWindow(940, 1000, 1000, { olderPageFailed: true });
  await refresh(tail(1001));
  expectWindow(940, 1001, 1001, "One message appended to an expanded window");
  assert.deepEqual(state().messages, messages(940, 1001));
  assert.equal(state().olderPageFailed, true, "Appending must not resume a paused older direction");

  openWindow(970, 1000);
  await refresh(tail(1030));
  expectWindow(970, 1030, 1030, "A page that starts exactly at the old end is contiguous");
  assert.deepEqual(state().messages, messages(970, 1030));

  openWindow(970, 1000);
  const before = state().messages;
  await refresh(tail(1000));
  assert.equal(state().messages, before, "An unchanged session keeps the same array");

  openWindow(940, 1000);
  let pending = await startRefresh(tail(1040));
  assert.deepEqual([last().method, ...last().args], ["range", "claude", "A", 1000, 1040]);
  last().resolve(range(1000, 1040));
  await pending.finished;
  expectWindow(940, 1040, 1040, "Forty messages appended at once");
  assert.deepEqual(state().messages, messages(940, 1040));

  // The file grew again while the gap was read: this snapshot is still complete.
  openWindow(940, 1000);
  pending = await startRefresh(tail(1040));
  last().resolve(range(1000, 1040, 1045));
  await pending.finished;
  expectWindow(940, 1040, 1040, "A later append is left to the next refresh");

  openWindow(940, 1000);
  pending = await startRefresh(tail(1300));
  assert.deepEqual([last().method, last().args[3]], ["range", 1300], "Exactly 300 messages are still fetched");
  last().resolve(range(1000, 1300));
  await pending.finished;
  expectWindow(940, 1300, 1300, "Gap at the limit");

  openWindow(940, 1000);
  const beforeLargeGap = requests.length;
  await refresh(tail(1301));
  assert.equal(requests.length, beforeLargeGap + 1, "A larger gap is not fetched");
  expectWindow(940, 1000, 1301, "Gap above the limit");

  for (const reply of [(call) => call.reject(new Error("range failed")), (call) => call.resolve(range(1000, 1020, 1020))]) {
    openWindow(940, 1000);
    pending = await startRefresh(tail(1040));
    reply(last());
    await pending.finished;
    expectWindow(940, 1000, 1040, "A failed or short gap read keeps the window");
    assert.deepEqual(state().messages, messages(940, 1000));
  }

  openWindow(940, 1000);
  await refresh(tail(980));
  expectWindow(950, 980, 980, "A truncated session is replaced");
  openWindow(940, 1000, 1000, { olderPageFailed: true });
  await refresh(tail(1005, 975));
  expectWindow(975, 1005, 1005, "A changed first overlapping message replaces the window although the total grew");
  assert.deepEqual(state().messages, messages(975, 1005, 975));
  assert.equal(state().olderPageFailed, false);

  // Only the end was rewritten in place: the history before it is unchanged.
  openWindow(940, 1000);
  await refresh(tail(1000, 999));
  expectWindow(940, 1000, 1000, "The last message rewritten in place");
  assert.deepEqual(state().messages, messages(940, 1000, 999));
  openWindow(940, 1000);
  await refresh(tail(1005, 990));
  expectWindow(940, 1005, 1005, "The end rewritten and more appended");
  assert.deepEqual(state().messages, messages(940, 1005, 990));
  openWindow(984, 1000);
  await refresh(tail(1000));
  expectWindow(970, 1000, 1000, "A page reaching further back replaces a short window");

  // Navigation or a foreground page during the gap read wins.
  openWindow(940, 1000);
  pending = await startRefresh(tail(1040));
  const staleGap = last();
  const opened = state().selectSession("B");
  last().resolve(tail(50));
  await opened;
  staleGap.resolve(range(1000, 1040));
  await pending.finished;
  assert.equal(state().selectedFilePath, "B");
  expectWindow(20, 50, 50, "A gap read cannot leak into another session");

  openWindow(940, 1000);
  pending = await startRefresh(tail(1040));
  const interrupted = last();
  const older = state().loadMoreMessages();
  const olderCall = last();
  interrupted.reject(new Error("range failed"));
  await pending.finished;
  assert.equal(state().messagesLoading, true);
  assert.equal(state().messagesTotal, 1000);
  olderCall.resolve(range(910, 940, 1000));
  await older;
  expectWindow(910, 1000, 1000, "An active older page is not disturbed");

  // Page size: the requested range and the window edges follow it.
  openWindow(900, 930, 1000);
  let page = state().loadMoreMessages(300);
  assert.deepEqual(last().args.slice(2), [600, 900]);
  last().resolve(range(600, 900, 1000));
  await page;
  expectWindow(600, 930, 1000, "Large older page");
  page = state().loadNewerMessages(300);
  assert.deepEqual(last().args.slice(2), [930, 1000], "A newer page stops at the known total");
  last().resolve(range(930, 1000, 1000));
  await page;
  expectWindow(600, 1000, 1000, "Large newer page");
  openWindow(100, 130, 1000);
  page = state().loadMoreMessages(300);
  assert.deepEqual(last().args.slice(2), [0, 100]);
  last().reject(new Error("older failed"));
  await page;
  assert.equal(state().olderPageFailed, true, "Large pages pause their direction on failure too");
  openWindow(100, 130, 1000);
  page = state().loadNewerMessages();
  assert.deepEqual(last().args.slice(2), [130, 160], "Default page size is unchanged");
  last().resolve(range(130, 160, 1000));
  await page;

  // Failed loads are reported and never clear what is already shown.
  const project = { source: "claude", id: "p", displayPath: "/p", shortName: "p", sessionCount: 1 };
  globalThis.__storeCheckApi.getProjects = async () => { throw new Error("scan failed"); };
  useAppStore.setState({ selectedFilePath: null, projects: [] });
  await state().loadProjects();
  assert.equal(state().projectsError, "scan failed");
  assert.equal(state().projectsLoading, false);
  useAppStore.setState({ projects: [project], projectsError: null });
  await state().refreshInBackground();
  assert.deepEqual(state().projects, [project]);
  assert.equal(state().projectsError, "scan failed");
  globalThis.__storeCheckApi.getProjects = async () => [project];
  await state().refreshInBackground();
  assert.equal(state().projectsError, null, "A successful refresh clears the notice");

  // Sessions still being counted are not offered as empty, and finishing the
  // count updates the list even when nothing else changed.
  const session = (id, extra = {}) => ({ sessionId: id, filePath: id, messageCount: 0, tags: null, ...extra });
  let sessionList = [
    session("ok", { messageCount: 3, status: "valid" }), session("old-api", { messageCount: 1 }),
    session("counting", { status: "empty", messageCountPending: true }), session("empty", { status: "empty" }),
    session("broken", { status: "corrupt", messageCountPending: true }),
  ];
  globalThis.__storeCheckApi.getSessions = async () => sessionList;
  globalThis.__storeCheckApi.getAllTags = async () => [];
  await state().selectProject("p");
  const ids = (list) => list.map((item) => item.sessionId);
  assert.deepEqual(ids(state().sessions), ["ok", "old-api", "counting"]);
  assert.deepEqual(ids(state().invalidSessions), ["empty", "broken"]);
  const listBefore = state().sessions;
  sessionList = sessionList.map((item) => ({ ...item, archived: false, compressed: false }));
  await state().refreshInBackground();
  assert.equal(state().sessions, listBefore, "A missing flag equals false");
  for (const change of [{ archived: true }, { compressed: true }, { messageCountPending: true }]) {
    sessionList = sessionList.map((item) => item.sessionId === "ok" ? { ...item, ...change } : item);
    const previous = state().sessions;
    await state().refreshInBackground();
    assert.notEqual(state().sessions, previous, `${Object.keys(change)} must update the list`);
  }
  sessionList = sessionList.map((item) => item.sessionId === "counting" ? { ...item, messageCountPending: false } : item);
  await state().refreshInBackground();
  assert.deepEqual(ids(state().invalidSessions), ["counting", "empty", "broken"], "Counted and really empty");
  const deleted = [];
  globalThis.__storeCheckApi.deleteSession = async (...args) => {
    deleted.push(args);
    if (args[4]) throw new Error("session has messages");
  };
  await state().deleteSession("ok", "ok");
  assert.deepEqual(deleted.at(-1), ["ok", "claude", "p", "ok", undefined], "A manual delete is unconditional");
  await assert.rejects(state().deleteSession("empty", "empty", true), /has messages/);
  assert.equal(deleted.at(-1)[4], true);
  assert.ok(ids(state().invalidSessions).includes("empty"), "A refused session stays listed");
  useAppStore.setState({ selectedProject: null });

  const summary = { dailyTokens: [], isFirstBuild: false };
  const statsCount = () => requests.filter((call) => call.method === "stats").length;
  const firstStats = state().loadStats();
  const secondStats = state().loadStats();
  assert.equal(statsCount(), 1, "Concurrent summary loads share one request");
  last().resolve(summary);
  await Promise.all([firstStats, secondStats]);
  assert.equal(state().tokenSummary, summary);
  const failedStats = state().loadStats();
  last().reject(new Error("stats failed"));
  await failedStats;
  assert.equal(state().tokenSummary, summary, "Older statistics stay visible");
  assert.equal(state().statsError, "stats failed");
  const oldZone = state().loadStats();
  const oldZoneCall = last();
  state().setTimeZone("UTC");
  assert.equal(state().tokenSummary, null);
  const newZone = state().loadStats();
  assert.equal(last().args[1], "UTC");
  last().resolve(summary);
  await newZone;
  oldZoneCall.reject(new Error("obsolete zone"));
  await oldZone;
  assert.equal(state().statsError, null);

  const costs = [state().loadProjectCosts(), state().loadProjectCosts()];
  assert.equal(requests.filter((call) => call.method === "costs").length, 1);
  last().reject(new Error("costs failed"));
  await Promise.all(costs);
  assert.equal(state().projectCostsError, "costs failed");

  const bookmark = { id: "b1", source: "claude", sessionId: "s", messageId: null };
  const listed = state().loadBookmarks();
  last().resolve([bookmark]);
  await listed;
  const relisted = state().loadBookmarks();
  last().reject(new Error("list failed"));
  await relisted;
  assert.deepEqual(state().bookmarks, [bookmark]);
  assert.equal(state().bookmarksError, "list failed");
  const removal = state().removeBookmark("b1");
  last().reject(new Error("locked"));
  await removal;
  assert.deepEqual(state().bookmarks, [bookmark]);
  assert.deepEqual(state().bookmarkActionError, { action: "remove", message: "locked" });
  const addition = state().addBookmark({});
  last().reject(new Error("disk full"));
  await addition;
  assert.deepEqual(state().bookmarkActionError, { action: "add", message: "disk full" });
  state().dismissBookmarkActionError();
  assert.equal(state().bookmarkActionError, null);

  console.log("Store refresh, paging, and failure-state checks passed");
} finally {
  console.error = savedConsoleError;
  hooks.deregister();
  delete globalThis.__storeCheckApi;
}
