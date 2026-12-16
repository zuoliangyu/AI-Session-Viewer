import assert from "node:assert/strict";
import {
  defaults, preferenceKey, questionAt, readPosition, readSettings, readingRows, savePosition, summarize,
} from "../src/services/reading.ts";
import { alignPosition, visiblePosition } from "../src/components/message/readingPosition.ts";
import { decorateMatches } from "../src/services/markdownFind.ts";

const question = { role: "user", content: [{ type: "text", text: "查找" }] };
const tool = { role: "assistant", content: [{ type: "function_call" }] };
const result = { role: "tool", content: [{ type: "function_call_output", output: "Exit code: 1" }] };
const reply = { role: "assistant", content: [{ type: "text", text: "答复" }, { type: "thinking" }] };
const messages = [question, tool, result, reply, tool, question, reply];
assert.deepEqual(readingRows(messages, "smart").map((r) => [r.start, r.end, r.details]), [
  [0, 1, false], [1, 3, true], [3, 4, false], [4, 5, true], [5, 6, false], [6, 7, false],
]);
assert.equal(readingRows(messages, "full").length, messages.length);
const turn = [question, reply, tool, result, reply, reply, question, reply];
for (const mode of ["smart", "simple"]) {
  const rows = readingRows(turn, mode);
  assert.deepEqual(rows.filter((row) => row.continuation).map((row) => row.start), [4, 5]);
  assert.deepEqual(rows.flatMap(({ start, end }) => turn.slice(start, end)), turn);
  const changed = readingRows([{ ...reply, model: "A" }, result, { ...reply, model: "B" }], mode);
  assert.equal(changed[2].continuation, false);
  assert.equal(readingRows(turn.slice(4), mode)[0].continuation, false);
}
assert.equal(readingRows(turn, "full").some((row) => row.continuation), false);
assert.equal(readingRows(Array(10000).fill(result), "smart").length, 1);
assert.deepEqual(summarize(messages.flatMap((m) => m.content)), { calls: 2, thoughts: 2, errors: 1, outputs: 1 });
assert.equal(summarize([{ type: "tool_result", is_error: true }]).errors, 1);
const questions = [{ messageIndex: 2 }, { messageIndex: 55 }];
assert.deepEqual([0, 2, 51, 55, 600].map((i) => questionAt(questions, i)), [-1, 0, 0, 1, 1]);

const storage = new Map();
Object.defineProperty(globalThis, "localStorage", { configurable: true, value: {
  getItem: (key) => storage.get(key), setItem: (key, value) => storage.set(key, value),
} });
assert.deepEqual(readSettings(), defaults);
storage.set(preferenceKey, JSON.stringify({ size: 100, mode: "other", code: 14 }));
assert.deepEqual(readSettings(), { ...defaults, size: 22 });
const viewport = {
  clientHeight: 200, scrollHeight: 1000, scrollTop: 125,
  getBoundingClientRect: () => ({ top: 0 }),
  querySelector: () => ({ children: [
    { messageIndex: "51" }, { readingStart: "52", readingEnd: "80" }, { messageIndex: "80" },
  ].map((dataset, i) => ({
    dataset, offsetHeight: 100,
    getBoundingClientRect: () => ({ top: i * 100 - viewport.scrollTop, bottom: (i + 1) * 100 - viewport.scrollTop }),
  })) }),
};
const position = visiblePosition(viewport, false);
assert.deepEqual(position, { index: 52, offset: -25, bottom: false });
savePosition("A", position);
assert.equal(readPosition("B"), null);
viewport.scrollTop = 0;
alignPosition(viewport, readPosition("A"));
assert.equal(viewport.scrollTop, 125);
alignPosition(viewport, { ...position, index: 70, offset: 0 });
assert.equal(viewport.scrollTop, 100);
alignPosition(viewport, { ...position, bottom: true });
assert.equal(viewport.scrollTop, 1000);

const tree = { type: "root", children: [{ type: "element", tagName: "strong", children: [
  { type: "text", value: "中文", position: { start: { offset: 2 } } },
] }] };
decorateMatches("**中文**", [2], 2, 2)()(tree);
assert.equal(tree.children[0].tagName, "strong");
assert.equal(tree.children[0].children[1].properties["data-find-active"], "true");
const fallback = { type: "root", children: [] };
decorateMatches("[a](url)", [4], 3, 4)()(fallback);
assert.equal(fallback.children[0].children[1].children[0].value, "url");
console.log("Reading groups, positions, preferences and Markdown highlight checks passed.");
