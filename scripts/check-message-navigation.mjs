import assert from "node:assert/strict";
import { blockSource, createExcerpt, indexMatches } from "../src/services/sessionFind.ts";
import { registerHooks } from "node:module";
import { currentQuestionAt } from "../src/services/reading.ts";
import { hitTicks, occurrenceAt, placeOf } from "../src/services/findPosition.ts";
import { followAfterScroll, isNearBottom } from "../src/services/followBottom.ts";
import { changesInclude, createChangeBatcher } from "../src/services/fileChanges.ts";
import { loadAllMessages } from "../src/services/messageLoading.ts";
import { filterByTerms } from "../src/services/questionFilter.ts";
import {
  buildSessionMessageUrl, getDisplayMessageId, getFocusedMessageWindow,
  navigateToMessage, readMessageTarget,
} from "../src/services/messageNavigation.ts";

// Real navigation and store code, with a 10k-message session represented by
// deterministic in-memory ranges. No session files, network, or compilation.
const requests = [];
const deferred = (method, args) => new Promise((resolve, reject) => requests.push({ method, args, resolve, reject }));
globalThis.__messageNavigationApi = {
  getMessageLocation: (...args) => deferred("location", args),
  getMessagesRange: (...args) => deferred("range", args),
};
const invocations = [];
globalThis.__messageNavigationInvoke = async (command, args) => {
  invocations.push({ command, args });
  return { messageIndex: 123 };
};
const savedStorage = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
  getItem: () => null, setItem: () => {}, removeItem: () => {},
} });
const stubs = {
  "../services/api": "export const api = globalThis.__messageNavigationApi;",
  "@tauri-apps/api/core": "export const invoke = globalThis.__messageNavigationInvoke;",
  "./nodeConfig": "export const getApiBaseUrl = () => 'https://memory.test'; export const getApiToken = () => null;",
  "../i18n/index.js": "export const t = (key) => key;",
  "../utils/perfDiagnostics": `export const PERF_DIAGNOSTICS_ENABLED = false;
    export const getMessagesPerfFields = () => ({});
    export const markPendingMessageCommit = () => {};
    export const nextPerfTraceId = () => 'test';
    export const recordPerfDiagnostic = () => {};`,
};
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (Object.hasOwn(stubs, specifier)) return { url: "asv-navigation-test:" + specifier, shortCircuit: true };
    if (specifier === "../utils/dateTime" || specifier === "../utils/sources" || specifier === "../utils/id") return {
      url: new URL(`${specifier.replace("../", "../src/")}.ts`, import.meta.url).href, shortCircuit: true,
    };
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url.startsWith("asv-navigation-test:")) return {
      format: "module", source: stubs[url.slice("asv-navigation-test:".length)], shortCircuit: true,
    };
    return nextLoad(url, context);
  },
});
const makeMessage = (index) => ({
  uuid: `id-${index}`, role: ["user", "assistant", "tool"][index % 3],
  parentUuid: null, timestamp: null, model: null,
  content: [{ type: "text", text: `message ${index}` }],
});
const range = (start, end) => ({
  start, end, total: 10000,
  messages: Array.from({ length: end - start }, (_, index) => makeMessage(start + index)),
});
const settle = async () => { for (let index = 0; index < 8; index++) await Promise.resolve(); };
const last = () => requests.at(-1);
const replyRange = () => {
  const request = last();
  assert.equal(request.method, "range");
  request.resolve(range(request.args[2], request.args[3]));
};

try {
  const { useAppStore } = await import("../src/stores/appStore.ts");
  const state = () => useAppStore.getState();
  const openWindow = (filePath = "A", start = 9970, end = 10000) => useAppStore.setState({
    source: "claude", selectedProject: "project", selectedFilePath: filePath,
    messagesGeneration: state().messagesGeneration + 1,
    messages: range(start, end).messages, messagesTotal: 10000,
    loadedStart: start, loadedEnd: end, messagesHasMore: start > 0,
    messagesHasNewer: end < 10000, messagesLoading: false, messagesError: null,
  });
  const navigate = (id, controller = new AbortController()) => navigateToMessage(
    state, globalThis.__messageNavigationApi.getMessageLocation, id, controller.signal,
  );

  // One URL format for search, bookmarks and billing, including special chars.
  const project = "project %/中文";
  const path = "C:/session %/文件.jsonl";
  const id = 'message +%&"[]/#';
  const url = new URL(buildSessionMessageUrl(project, path, id, { matchedOnly: true, searchQuery: "a & b" }), "https://example.test");
  assert.ok(url.pathname.includes(encodeURIComponent(path)));
  assert.equal(readMessageTarget(url.search, url.hash), id);
  assert.equal(url.searchParams.get("matchedOnly"), "1");
  assert.equal(url.searchParams.get("searchQuery"), "a & b");
  assert.equal(readMessageTarget("", "#m=legacy-assistant"), "legacy-assistant");
  assert.equal(readMessageTarget("", "#m=legacy+id&part"), "legacy+id&part");
  assert.equal(readMessageTarget("", "#m=legacy%20id"), "legacy id");
  assert.equal(readMessageTarget("?scrollTo=bookmark-user"), "bookmark-user");
  assert.equal(readMessageTarget("?scrollTo=new", "#m=old"), "new");
  assert.equal(readMessageTarget("", "#unrelated"), null);
  assert.equal(buildSessionMessageUrl("project", "A"), "/projects/project/session/A");

  // Old user, assistant and tool messages each use one lookup and one window.
  for (const index of [99, 100, 101]) {
    openWindow();
    const before = requests.length;
    const pending = navigate(`id-${index}`);
    assert.deepEqual(last().args, ["claude", "A", `id-${index}`]);
    last().resolve({ messageIndex: index });
    await settle();
    assert.deepEqual(last().args, ["claude", "A", index - 15, index + 16]);
    replyRange();
    const result = await pending;
    assert.deepEqual(result, { status: "found", messageIndex: index, generation: state().messagesGeneration });
    assert.equal(requests.length - before, 2, "Navigation never fetches all preceding pages");
    assert.equal(state().messages.length, 31);
    assert.equal(state().messages[index - state().loadedStart].role, makeMessage(index).role);
  }

  // Already loaded targets need neither a lookup nor another range request.
  const beforeLoaded = requests.length;
  assert.equal((await navigate("id-101")).messageIndex, 101);
  assert.equal(requests.length, beforeLoaded);

  // A focused search slice retains the original absolute indices for anchors.
  const focused = getFocusedMessageWindow(range(90, 115).messages, 90, "id-100");
  assert.equal(focused.offset, 99);
  assert.deepEqual(focused.messages.map((message) => message.uuid), ["id-99", "id-100", "id-101"]);
  assert.equal(focused.offset + focused.messages.findIndex((message) => message.uuid === "id-100"), 100);
  assert.equal(getFocusedMessageWindow(range(90, 115).messages, 90, "missing").messages.length, 0);
  const synthetic = { ...makeMessage(99), uuid: null };
  assert.equal(getDisplayMessageId(synthetic, 99), "user-99");
  const syntheticWindow = [makeMessage(98), synthetic, makeMessage(100)];
  assert.equal(getFocusedMessageWindow(syntheticWindow, 98, "user-99").offset, 99);

  // The current question comes from the full session index, including when
  // a focused slice starts beyond loadedStart or a reply spans several pages.
  const questions = [
    { messageIndex: 50, messageId: "id-50" },
    { messageIndex: 99, messageId: getDisplayMessageId(synthetic, 99) },
    { messageIndex: 180, messageId: "id-180" },
  ];
  const anchorsFor = (slice, visible = 98) => questions[currentQuestionAt(questions, slice, visible)]?.messageId;
  assert.equal(anchorsFor(getFocusedMessageWindow(syntheticWindow, 98, "user-99")), "user-99");
  assert.equal(anchorsFor(getFocusedMessageWindow(syntheticWindow, 98, "missing")), undefined);
  assert.equal(anchorsFor({ messages: range(100, 125).messages, offset: 100 }, 120), "user-99");
  assert.equal(anchorsFor({ messages: syntheticWindow, offset: 98 }, 98), "id-50");

  openWindow();
  const missing = navigate("deleted-id");
  const beforeMissing = requests.length;
  last().resolve({ messageIndex: null });
  assert.deepEqual(await missing, { status: "missing" });
  assert.equal(requests.length, beforeMissing);

  // Leaving a page while the index is pending prevents the window request.
  const controller = new AbortController();
  const cancelled = navigate("id-100", controller);
  const beforeCancel = requests.length;
  controller.abort();
  last().resolve({ messageIndex: 100 });
  assert.deepEqual(await cancelled, { status: "cancelled" });
  assert.equal(requests.length, beforeCancel);

  // Session and source A -> B -> A both invalidate the old target resolution.
  for (const switchSession of [true, false]) {
    openWindow();
    const pending = navigate("id-100");
    const obsolete = last();
    if (switchSession) { openWindow("B"); openWindow("A"); }
    else { state().setSource("codex"); state().setSource("claude"); }
    obsolete.reject(new Error("old lookup failure"));
    assert.deepEqual(await pending, { status: "cancelled" });
  }

  // A switch during the range request cannot install the old window or scroll.
  openWindow();
  const duringRange = navigate("id-100");
  last().resolve({ messageIndex: 100 });
  await settle();
  const obsoleteRange = last();
  openWindow("B");
  obsoleteRange.resolve(range(85, 116));
  assert.deepEqual(await duringRange, { status: "cancelled" });
  assert.equal(state().selectedFilePath, "B");
  assert.equal(state().loadedStart, 9970);

  openWindow();
  const lookupFailure = navigate("id-100");
  last().reject(new Error("index unavailable"));
  await assert.rejects(lookupFailure, /index unavailable/);

  const rangeFailure = navigate("id-100");
  last().resolve({ messageIndex: 100 });
  await settle();
  const savedConsoleError = console.error;
  console.error = () => {};
  try {
    last().reject(new Error("window unavailable"));
    await assert.rejects(rangeFailure, /window unavailable/);
  } finally { console.error = savedConsoleError; }
  const retry = navigate("id-100");
  last().resolve({ messageIndex: 100 });
  await settle();
  replyRange();
  assert.equal((await retry).status, "found");
  assert.equal(state().messagesError, null);

  // A deleted/replaced target between lookup and fetch is not highlighted.
  openWindow();
  const changed = navigate("id-100");
  last().resolve({ messageIndex: 100 });
  await settle();
  const changedRange = range(85, 116);
  changedRange.messages[15].uuid = "replacement";
  last().resolve(changedRange);
  assert.deepEqual(await changed, { status: "missing" });

  // "Load all" reads 300 messages per request, first backwards, then forwards.
  const waitForRange = async (start, end) => {
    await settle();
    assert.deepEqual(last().args, ["claude", "A", start, end]);
  };
  const loadAll = (signal = new AbortController().signal) => {
    const before = requests.length;
    return { done: loadAllMessages(state, signal), count: () => requests.length - before };
  };
  openWindow("A", 700, 9500);
  const whole = loadAll();
  for (const [start, end] of [[400, 700], [100, 400], [0, 100], [9500, 9800], [9800, 10000]]) {
    await waitForRange(start, end);
    replyRange();
  }
  await whole.done;
  assert.equal(whole.count(), 5, "The last page of each side is the remainder");
  assert.deepEqual([state().loadedStart, state().loadedEnd, state().messages.length], [0, 10000, 10000]);
  assert.ok(state().messages.every((message, index) => message.uuid === `id-${index}`), "No gap, no repetition");

  // Stopping lets the pending page finish and requests nothing more.
  openWindow("A", 700, 1000);
  const stop = new AbortController();
  const stopped = loadAll(stop.signal);
  await waitForRange(400, 700);
  stop.abort();
  replyRange();
  await stopped.done;
  assert.equal(stopped.count(), 1);
  assert.equal(state().messages.length, state().loadedEnd - state().loadedStart);

  // Opening another session ends the run, and its late page is not installed.
  openWindow("A", 700, 1000);
  const left = loadAll();
  await waitForRange(400, 700);
  openWindow("B", 9970, 10000);
  replyRange();
  await left.done;
  assert.equal(left.count(), 1);
  assert.deepEqual([state().selectedFilePath, state().loadedStart, state().messages.length], ["B", 9970, 30]);

  // Scrolling keeps its small pages.
  openWindow("A", 700, 1000);
  const scrolled = state().loadMoreMessages();
  await waitForRange(670, 700);
  replyRange();
  await scrolled;

  // Results of a session that grew: stay on the same hit, or the next one.
  const grown = [
    { messageIndex: 5, blockIndex: 0, count: 1 },
    { messageIndex: 82, blockIndex: 0, count: 2 },
    { messageIndex: 82, blockIndex: 1, count: 4 },
    { messageIndex: 200, blockIndex: 0, count: 1 },
  ];
  const before = indexMatches("q", grown.slice(1, 3)).select(3);
  const place = placeOf(before);
  assert.deepEqual(place, { messageIndex: 82, blockIndex: 1, relative: 1 });
  const after = indexMatches("q", grown).select(occurrenceAt(grown, place));
  assert.equal(after.occurrence, 4);
  assert.deepEqual(placeOf(after), place);
  assert.equal(occurrenceAt(grown, { messageIndex: 82, blockIndex: 1, relative: 9 }), 6, "Fewer hits in the block");
  assert.equal(occurrenceAt(grown, { messageIndex: 100, blockIndex: 0, relative: 0 }), 7, "A vanished hit moves on");
  assert.equal(occurrenceAt(grown, { messageIndex: 900, blockIndex: 0, relative: 0 }), 7);
  assert.equal(occurrenceAt([], place), 0);

  // Rail ticks: at most one per step, and no hit is lost by merging.
  const dense = indexMatches("q", Array.from({ length: 5000 }, (_, index) => ({ messageIndex: index, blockIndex: 0, count: 2 }))).select(0);
  const ticks = hitTicks(dense.byMessage, 5000, 200);
  assert.equal(ticks.length, 200);
  assert.equal(ticks.reduce((sum, tick) => sum + tick.count, 0), 10000);
  assert.deepEqual([ticks[0].percent, ticks.at(-1).percent], [0, 100]);
  assert.deepEqual(hitTicks(indexMatches("q", [{ messageIndex: 0, blockIndex: 0, count: 1 }]).select(0).byMessage, 1, 0.5), [{ percent: 0, count: 1 }]);

  // Question filter: every word has to match, in any order.
  const previews = ["Fix the login page", "登录页 报错", "page layout"];
  assert.deepEqual(filterByTerms(previews, " PAGE  fix ", (item) => item), ["Fix the login page"]);
  assert.deepEqual(filterByTerms(previews, "登录", (item) => item), ["登录页 报错"]);
  assert.equal(filterByTerms(previews, "  ", (item) => item), previews);

  // Following the end: leaving it is immediate, content growth is not leaving.
  const at = (scrollTop, scrollHeight = 1000) => ({ scrollTop, scrollHeight, clientHeight: 200 });
  assert.equal(followAfterScroll(true, at(800), at(800, 1600)), true, "Growth keeps following");
  assert.equal(followAfterScroll(true, at(800), at(790)), false, "A small step up stops it");
  assert.equal(followAfterScroll(false, at(300), at(500)), false);
  assert.equal(followAfterScroll(false, at(700), at(770)), true, "Returning near the end resumes it");
  assert.equal(followAfterScroll(true, at(800), at(600, 850)), true, "Shorter content is not a step up");
  assert.equal(isNearBottom(at(700)), false);

  // File changes: quiet period, but with an upper limit while writes go on.
  const realTimers = [globalThis.setTimeout, globalThis.clearTimeout];
  let clock = 0, nextTimer = 0;
  const pendingTimers = new Map();
  globalThis.setTimeout = (callback, delay) => { pendingTimers.set(++nextTimer, { callback, due: clock + delay }); return nextTimer; };
  globalThis.clearTimeout = (id) => { pendingTimers.delete(id); };
  const advance = (ms) => {
    clock += ms;
    for (const [id, timer] of [...pendingTimers]) {
      if (timer.due <= clock && pendingTimers.delete(id)) timer.callback();
    }
  };
  try {
    const flushed = [];
    const batcher = createChangeBatcher((paths) => flushed.push([clock, paths]), 2000, 4000);
    for (let index = 0; index < 10; index++) { batcher.add([`/f${index % 2}`]); advance(1000); }
    assert.deepEqual(flushed, [[4000, ["/f0", "/f1"]], [8000, ["/f0", "/f1"]]]);
    advance(1000);
    assert.equal(flushed.length, 3);
    batcher.add(["/known"]); batcher.add(undefined); advance(2000);
    assert.equal(flushed.at(-1)[1], undefined, "Unknown changes refresh everything");
    batcher.add(["/x"]); batcher.cancel(); advance(9000);
    assert.equal(flushed.length, 4);
  } finally { [globalThis.setTimeout, globalThis.clearTimeout] = realTimers; }
  assert.equal(changesInclude(["C:\\Data\\sessions"], "c:/data/sessions/a.jsonl"), true);
  assert.equal(changesInclude(["/data/sessions"], "/data/sessions-other/a.jsonl"), false);
  assert.equal(changesInclude([], "/a"), false);
  assert.equal(changesInclude(undefined, "/a"), true);

  const tauriApi = await import("../src/services/tauriApi.ts");
  const query = "中文 +%&.*";
  const hits = [
    { messageIndex: 82, blockIndex: 0, count: 2 },
    { messageIndex: 82, blockIndex: 1, count: 3 },
    { messageIndex: 9999, blockIndex: 0, count: 50000 },
  ];
  const matches = indexMatches(query, hits);
  assert.equal(matches.total, 50005);
  assert.equal(matches.select(-1).occurrence, 50004);
  assert.equal(matches.select(50005).active.messageIndex, 82);
  assert.equal(matches.select(2).active.blockIndex, 1);
  assert.equal(matches.select(5).active.messageIndex, 9999);
  assert.equal(indexMatches(query, []).select(0), null);
  const log = createExcerpt(("🚀" + query).repeat(50000), query);
  for (const i of [0, 127, 128, 49999, 130, 2]) {
    const excerpt = log(i);
    assert.equal(excerpt.active, i * (query.length + 2) + 2);
    assert.ok(excerpt.offsets.includes(excerpt.active));
    assert.ok(excerpt.offsets.length <= 128);
    assert.ok(excerpt.end - excerpt.start <= 6000 + query.length);
  }
  const tool = blockSource({ type: "function_call", name: "Read", arguments: "a".repeat(40000) + "READ" });
  assert.equal(createExcerpt(tool, "read")(1).active, 40005);
  assert.deepEqual(createExcerpt("aaaaa", "aa")(1).offsets, [0, 2]);
  assert.equal(createExcerpt("İß😀C++", "c++")(0).active, 4);
  openWindow();
  const cancelledFind = new AbortController();
  const oldJump = state().jumpToMessageIndex(82, cancelledFind.signal);
  cancelledFind.abort();
  replyRange();
  await oldJump;
  assert.equal(state().loadedStart, 9970);
  assert.equal(state().messagesLoading, false);
  const jump = state().jumpToMessageIndex(matches.select(0).active.messageIndex);
  assert.deepEqual(last().args, ["claude", "A", 67, 98]);
  replyRange();
  await jump;
  assert.equal(state().messages.length, 31);
  await tauriApi.findInSession("codex", path, query, true);
  assert.deepEqual(invocations.at(-1), {
    command: "find_in_session", args: { source: "codex", filePath: path, query, includeDetails: true },
  });
  assert.deepEqual(await tauriApi.getMessageLocation("claude", path, id), { messageIndex: 123 });
  assert.deepEqual(invocations.at(-1), {
    command: "get_message_location", args: { source: "claude", filePath: path, messageId: id },
  });

  const savedFetch = globalThis.fetch;
  const fetches = [];
  globalThis.fetch = async (url) => {
    fetches.push(new URL(url));
    return Response.json({ messageIndex: 321 });
  };
  try {
    const webApi = await import("../src/services/webApi.ts");
    assert.deepEqual(await webApi.getMessageLocation("codex", path, id), { messageIndex: 321 });
    assert.equal(fetches.at(-1).pathname, "/api/messages/location");
    assert.equal(fetches.at(-1).searchParams.get("source"), "codex");
    assert.equal(fetches.at(-1).searchParams.get("filePath"), path);
    assert.equal(fetches.at(-1).searchParams.get("messageId"), id);
    globalThis.fetch = async (url, options) => {
      assert.equal(new URL(url).pathname, "/api/messages/find");
      assert.equal(options.method, "POST");
      assert.deepEqual(JSON.parse(options.body), { source: "codex", filePath: path, query, includeDetails: false });
      return Response.json(hits);
    };
    assert.deepEqual(await webApi.findInSession("codex", path, query, false), hits);

    // Nodes older than 3.9 ignore new parameters and answer unknown routes with their web page.
    let answer;
    globalThis.fetch = async () => answer();
    const oldHits = [{ sessionId: "a", tags: ["x"] }, { sessionId: "b", tags: null }];
    answer = () => Response.json(oldHits);
    assert.deepEqual(await webApi.globalSearch("claude", "q", 50, "all", { tags: ["x"] }), { results: [oldHits[0]], truncated: false });
    assert.equal((await webApi.globalSearch("claude", "q", 2)).truncated, true);
    answer = () => new Response("<!doctype html>", { headers: { "content-type": "text/html" } });
    await assert.rejects(webApi.getSearchIndexStatus(), /版本较旧/);
    answer = () => new Response("everything");
    assert.equal(await webApi.exportSession("claude", path, "markdown"), "everything");
    await assert.rejects(webApi.exportSession("claude", path, "markdown", "conversation"), /版本较旧/);
    answer = () => new Response("dialogue", { headers: { "x-export-content": "conversation" } });
    assert.equal(await webApi.exportSession("claude", path, "markdown", "conversation"), "dialogue");
    answer = () => Response.json({ records: [{ model: "m" }], total: 1 });
    await assert.rejects(webApi.getRequestLog("claude", { sourceDeleted: true }), /版本较旧/);
    assert.equal((await webApi.getRequestLog("claude", { sourceDeleted: false })).total, 1);
  } finally { globalThis.fetch = savedFetch; }

  console.log("Message deep-link navigation regression checks passed");
} finally {
  hooks.deregister();
  if (savedStorage) Object.defineProperty(globalThis, "localStorage", savedStorage);
  else delete globalThis.localStorage;
  delete globalThis.__messageNavigationApi;
  delete globalThis.__messageNavigationInvoke;
}
