import assert from "node:assert/strict";
import { registerHooks } from "node:module";

// Pure logic behind usage export, the activity map, the quick switcher and
// keyboard handling. Everything runs on made-up records.
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    // Vite resolves these without an extension; Node needs one.
    return nextResolve(specifier === "../utils/dateTime" ? specifier + ".ts" : specifier, context);
  },
});
const usage = await import("../src/services/usageExport.ts");
hooks.deregister();
const { setLanguage } = await import("../src/i18n/index.js");
const { canOpenRequest, deletedUsageOf, parseSourceFileFilter, sourceDeletedOf } = await import("../src/services/deletedUsage.ts");
const { buildActivity, weekdayOf, ACTIVITY_WEEKS } = await import("../src/services/activity.ts");
const { rankMatches, queryWords } = await import("../src/services/quickSwitch.ts");
const { isImeKey, hasShortcutModifier, isApplePlatform, shortcutLabel } = await import("../src/utils/keyboard.ts");
const { isChunkLoadError } = await import("../src/utils/errors.ts");

// --- CSV -------------------------------------------------------------------
const { csvCell, CSV_BOM } = usage;
assert.equal(csvCell("plain 中文"), "plain 中文");
assert.equal(csvCell('a "b", c'), '"a ""b"", c"');
assert.equal(csvCell("two\nlines"), '"two\nlines"');
for (const text of ["=1+1", "+1", "-1", "@SUM(A1)", "\tx"]) assert.equal(csvCell(text), `'${text}`);
assert.equal(csvCell("\r=1"), '"\'\r=1"', "Protection and quoting combine");
assert.equal(csvCell('=HYPERLINK("x","y")'), `"'=HYPERLINK(""x"",""y"")"`);
assert.equal(csvCell(-12.5), "-12.5", "Real negative numbers stay numeric");
assert.equal(csvCell(0), "0");
assert.equal(csvCell(null), "");

/** Minimal RFC 4180 reader, so the checks see what a spreadsheet would. */
function parseCsv(text) {
  assert.ok(text.startsWith(CSV_BOM));
  const rows = [];
  let row = [];
  let cell = "";
  let quoted = false;
  for (let i = 1; i < text.length; i++) {
    const char = text[i];
    if (quoted) {
      if (char !== '"') cell += char;
      else if (text[i + 1] === '"') { cell += '"'; i++; }
      else quoted = false;
    } else if (char === '"') quoted = true;
    else if (char === ",") { row.push(cell); cell = ""; }
    else if (char === "\r" && text[i + 1] === "\n") { rows.push([...row, cell]); row = []; cell = ""; i++; }
    else cell += char;
  }
  assert.equal(row.length + cell.length, 0, "Every row ends with a line break");
  return rows;
}

const day = (date, extra = {}) => ({
  date, inputTokens: 1, outputTokens: 2, cacheReadTokens: 3, cacheCreationTokens: 4, totalTokens: 10,
  costUsd: 0, tokensByModel: {}, costByModel: {}, unpricedModels: [], messageCount: 1, cacheHitRatioByModel: {}, ...extra,
});
const days = [
  day("2026-01-01", { costUsd: 1.5, tokensByModel: { a: 10 }, costByModel: { a: 1.5 } }),
  day("2026-01-02", { tokensByModel: { b: 7 }, costByModel: { b: 0 }, unpricedModels: ["b"] }),
  day("2026-01-03", { costUsd: 2, tokensByModel: { a: 5, b: 5 }, costByModel: { a: 2, b: 0 }, unpricedModels: ["b"] }),
  day("2026-01-04", { tokensByModel: { free: 3 }, costByModel: { free: 0 } }),
];
const daily = parseCsv(usage.dailyCsv(days, "Asia/Shanghai"));
assert.equal(daily.length, 5);
assert.match(daily[0][0], /Asia\/Shanghai/, "The header names the time zone");
assert.deepEqual(daily.slice(1).map((row) => [row[7], row[8]]),
  [["1.5", ""], ["", "b"], ["2", "b"], ["0", ""]], "Unpriced is blank and named; free is 0");
const models = parseCsv(usage.modelsCsv(days));
assert.deepEqual(models.slice(1), [["a", "15", "3.5", "已定价"], ["b", "12", "", "未定价"], ["free", "3", "0", "已定价"]]);
const project = { projectId: "-home-x", displayName: "=cmd", requestCount: 1, totalTokens: 2, cacheReadTokens: 0, costUsd: 0, hasUnpricedUsage: true };
assert.deepEqual(parseCsv(usage.projectsCsv([project]))[1], ["'=cmd", "'-home-x", "1", "2", "0", "", "含未定价用量", "0"]);
assert.equal(parseCsv(usage.projectsCsv([{ ...project, deletedRequestCount: 1 }]))[1][7], "1");
const summary = JSON.parse(usage.summaryJson({ source: "claude", timeZone: "UTC", startDate: "", endDate: "2026-01-04", days, projects: [project] }));
assert.equal(summary.daily[1].costUsd, null);
assert.equal(summary.daily[3].costUsd, 0);
assert.equal(summary.startDate, null);
assert.equal(summary.projectsAllTime[0].project, "=cmd", "JSON keeps the text as it is");
assert.equal(JSON.parse(usage.summaryJson({ source: "claude", timeZone: "UTC", startDate: "", endDate: "", days, projects: null })).projectsAllTime, null,
  "Totals that failed to load are not an empty list");
await setLanguage("en");
assert.equal(parseCsv(usage.dailyCsv(days, "UTC"))[0][0], "Date (UTC)");
await setLanguage("zh-CN");

// --- Request export ----------------------------------------------------------
const record = (index) => ({
  timestamp: new Date(Date.UTC(2026, 0, 1, 20, 0, index)).toISOString(), source: "claude", projectId: "p",
  sessionId: "s", filePath: "/s.jsonl", model: "m", inputTokens: index, outputTokens: 0, cacheReadTokens: 0,
  cacheCreationTokens: 0, totalTokens: index, costUsd: 0, isPriced: index % 2 === 0, durationMs: null, messageUuid: `u${index}`,
});
function backend(count) {
  const state = { count, calls: [], growPerCall: 0 };
  state.fetchPage = async (page, pageSize) => {
    state.calls.push([page, pageSize]);
    state.count += state.growPerCall;
    const records = Array.from({ length: Math.max(0, Math.min(pageSize, state.count - page * pageSize)) }, (_, i) => record(page * pageSize + i));
    return { records, total: state.count, page, pageSize, hasMore: (page + 1) * pageSize < state.count };
  };
  return state;
}
const options = (server, extra = {}) => ({
  format: "csv", source: "claude", timeZone: "Asia/Shanghai", filter: { model: "m" }, projectName: () => "项目, 一",
  fetchPage: server.fetchPage, onProgress: () => {}, signal: new AbortController().signal, ...extra,
});

let server = backend(12_001);
const progress = [];
const rows = parseCsv(await usage.buildRequestExport(options(server, { onProgress: (...args) => progress.push(args) })));
assert.equal(rows.length, 12_002, "Every page is exported, not only the visible one");
assert.deepEqual(progress, [[5000, 12_001], [10_000, 12_001], [12_001, 12_001]]);
assert.match(rows[0][0], /Asia\/Shanghai/);
assert.equal(rows[1][0], "2026-01-02 04:00:00", "Times use the selected zone");
assert.equal(rows[1][1], "项目, 一");
assert.deepEqual([rows[1][9], rows[1][10]], ["0", "已定价"]);
assert.deepEqual([rows[2][9], rows[2][10]], ["", "未定价"]);
assert.equal(new Set(rows.slice(1).map((row) => row[14])).size, 12_001);

const json = JSON.parse(await usage.buildRequestExport(options(backend(5001), { format: "json" })));
assert.equal(json.records.length, 5001);
assert.equal(json.records[1].costUsd, null);
assert.deepEqual([json.timeZone, json.filter, json.total], ["Asia/Shanghai", { model: "m" }, 5001]);
assert.deepEqual(JSON.parse(await usage.buildRequestExport(options(backend(0), { format: "json" }))).records, []);
assert.equal(parseCsv(await usage.buildRequestExport(options(backend(0)))).length, 1);

// --- Sessions whose files are gone -------------------------------------------
assert.equal(deletedUsageOf(days), null, "Nothing to show, also for nodes that don't report it");
const partlyGone = [days[0], day("2026-01-05", { deletedMessageCount: 2, deletedTotalTokens: 30, deletedCostUsd: 0.5 }),
  day("2026-01-06", { deletedMessageCount: 1, deletedTotalTokens: 3, deletedCostUsd: 0.25 })];
assert.deepEqual(deletedUsageOf(partlyGone), { requestCount: 3, totalTokens: 33, costUsd: 0.75 });
assert.deepEqual(parseCsv(usage.dailyCsv(partlyGone, "UTC")).map((row) => row.slice(9)),
  [["源文件已删除：请求数", "源文件已删除：总 Token", "源文件已删除：已定价部分花费 (USD)"], ["0", "0", "0"], ["2", "30", "0.5"], ["1", "3", "0.25"]]);
const unpricedGone = day("2026-01-07", { deletedMessageCount: 1, deletedTotalTokens: 3, deletedCostUsd: 0, unpricedModels: ["new-model"] });
assert.deepEqual(parseCsv(usage.dailyCsv([unpricedGone], "UTC"))[1].slice(9), ["1", "3", ""], "An unknown cost is not exported as free");
assert.equal(canOpenRequest(record(1)), true);
assert.equal(canOpenRequest({ ...record(1), sourceDeleted: true }), false);
assert.equal(canOpenRequest({ ...record(1), filePath: "" }), false);
assert.deepEqual(["", "existing", "deleted", "x", null].map((value) => sourceDeletedOf(parseSourceFileFilter(value))),
  [null, false, true, null, null]);
const mixed = {
  fetchPage: async (page, pageSize) => ({
    records: [record(0), { ...record(1), sourceDeleted: true }], total: 2, page, pageSize, hasMore: false,
  }),
};
assert.deepEqual(parseCsv(await usage.buildRequestExport(options(mixed))).map((row) => row[15]), ["源文件", "仍存在", "已删除"]);
const mixedJson = JSON.parse(await usage.buildRequestExport(options(mixed, { format: "json", filter: { sourceDeleted: null } })));
assert.deepEqual(mixedJson.records.map((item) => item.sourceDeleted), [false, true]);

// Records added while reading shift later pages: start over, never duplicate.
server = backend(5001);
const readPage = server.fetchPage;
server.fetchPage = async (...args) => {
  if (server.calls.length === 1) server.count += 1;
  return readPage(...args);
};
assert.equal(parseCsv(await usage.buildRequestExport(options(server))).length, 5003);
assert.deepEqual(server.calls.map(([page]) => page), [0, 1, 0, 1]);
server = backend(9000);
server.growPerCall = 1;
assert.equal(parseCsv(await usage.buildRequestExport(options(server))).length - 1, server.count, "A busy log is read in one request");
assert.equal(server.calls.length, 7);

const controller = new AbortController();
server = backend(20_000);
assert.equal(await usage.buildRequestExport(options(server, {
  signal: controller.signal, onProgress: () => controller.abort(),
})), null);
assert.equal(server.calls.length, 2, "Cancelling stops at the page in flight");
await assert.rejects(usage.buildRequestExport(options({ fetchPage: async () => { throw new Error("offline"); } })), /offline/);

// --- Activity ----------------------------------------------------------------
assert.equal(weekdayOf("2026-01-05"), 0, "Monday");
assert.equal(weekdayOf("2026-01-04"), 6, "Sunday");
assert.equal(weekdayOf("1969-12-29"), 0, "Before the epoch");
const active = (date, messageCount = 1) => day(date, { messageCount });
const map = buildActivity([
  active("2024-02-28"), active("2024-02-29"), active("2024-03-01"), active("2024-03-02"), // leap day, outside the map
  active("2026-01-03", 1), active("2026-01-05", 2), active("2026-01-06", 3), active("2026-01-07", 40),
  active("2026-02-01"), day("2026-01-02", { messageCount: 0 }),
], "2026-01-07");
assert.equal(map.weeks.length, ACTIVITY_WEEKS);
assert.ok(map.weeks.slice(0, -1).every((week) => week.length === 7 && weekdayOf(week[0].date) === 0));
assert.deepEqual(map.weeks.at(-1).map((cell) => cell.date), ["2026-01-05", "2026-01-06", "2026-01-07"], "No future days");
assert.deepEqual(map.weeks.at(-1).map((cell) => cell.level), [2, 3, 4], "Quartiles, so one busy day doesn't flatten the rest");
assert.equal(map.weeks.at(-2)[5].level, 1);
assert.equal(map.weeks.at(-2)[4].level, 0, "A day without requests is blank");
assert.equal(map.longestStreak, 4, "Streaks cross a leap day and the start of the map");
assert.equal(map.currentStreak, 3);
assert.equal(map.busiestWeekday, 2);
assert.equal(buildActivity([active("2026-01-05"), active("2026-01-06")], "2026-01-07").currentStreak, 2, "Today may still be empty");
assert.equal(buildActivity([active("2026-01-05")], "2026-01-07").currentStreak, 0);
const equal = buildActivity([active("2026-01-05", 5), active("2026-01-06", 5)], "2026-01-07");
assert.deepEqual(equal.weeks.at(-1).map((cell) => cell.level), [1, 1, 0]);
const empty = buildActivity([], "2026-01-07");
assert.deepEqual([empty.currentStreak, empty.longestStreak, empty.busiestWeekday], [0, 0, null]);

// --- Quick switcher ------------------------------------------------------------
const items = [
  { label: "会话迁移", keywords: "/transfer" },
  { label: "使用统计", keywords: "/stats" },
  { label: "AI-Session-Viewer", detail: "E:\\code\\AI-Session-Viewer" },
  { label: "blog", detail: "/home/me/session-notes" },
];
const find = (query, limit = 10) => rankMatches(items, query, limit).map((item) => item.label);
assert.deepEqual(find("迁移"), ["会话迁移"]);
assert.deepEqual(find("会移"), ["会话迁移"], "Chinese characters may be apart");
assert.deepEqual(find("移会"), []);
assert.deepEqual(find("asv"), ["AI-Session-Viewer"]);
assert.deepEqual(find("session"), ["AI-Session-Viewer", "blog"], "Label matches come before path matches");
assert.deepEqual(find("viewer\u3000ai"), ["AI-Session-Viewer"], "Words match in any order; full-width space separates");
assert.deepEqual(find("ＳＴＡＴＳ"), ["使用统计"], "Full-width letters");
assert.deepEqual(find("session missing"), []);
assert.deepEqual(find("", 2), ["会话迁移", "使用统计"]);
assert.deepEqual(find("(["), [], "Special characters are plain text");
assert.deepEqual(queryWords("  A\u3000b "), ["a", "b"]);

// --- Keyboard and errors ---------------------------------------------------------
const key = (extra) => ({ ctrlKey: false, metaKey: false, altKey: false, ...extra });
assert.equal(isImeKey({ isComposing: true, keyCode: 13 }), true);
assert.equal(isImeKey({ isComposing: false, keyCode: 229 }), true, "WebKit's commit key");
assert.equal(isImeKey({ isComposing: false, keyCode: 13 }), false);
assert.equal(isApplePlatform("MacIntel"), true);
assert.equal(isApplePlatform("Win32"), false);
assert.equal(hasShortcutModifier(key({ ctrlKey: true }), false), true);
assert.equal(hasShortcutModifier(key({ ctrlKey: true }), true), false, "Ctrl+P moves the caret up on macOS");
assert.equal(hasShortcutModifier(key({ metaKey: true }), true), true);
assert.equal(hasShortcutModifier(key({ ctrlKey: true, altKey: true }), false), false, "AltGr");
assert.deepEqual([shortcutLabel("P", true), shortcutLabel("P", false)], ["⌘P", "Ctrl+P"]);
for (const message of [
  "Failed to fetch dynamically imported module: http://x/a.js", // Chromium
  "error loading dynamically imported module: http://x/a.js", // Firefox
  "Importing a module script failed.", // WebKit
  "Unable to preload CSS for /assets/a.css", // Vite
]) assert.equal(isChunkLoadError(new Error(message)), true, message);
assert.equal(isChunkLoadError(new Error("Cannot read properties of undefined")), false);

console.log("Usage export, activity, quick switcher, and keyboard checks passed");
