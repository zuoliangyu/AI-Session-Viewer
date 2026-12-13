import assert from "node:assert/strict";
import { computeDiff } from "../src/components/chat/tool-viewers/lineDiff.ts";

assert.deepEqual(computeDiff("a\nb\n", "a\nc\n"), [
  { type: "context", text: "a", oldNum: 1, newNum: 1 },
  { type: "removed", text: "b", oldNum: 2 },
  { type: "added", text: "c", newNum: 2 },
  { type: "context", text: "", oldNum: 3, newNum: 3 },
]);
assert.deepEqual(computeDiff("", "x"), [{ type: "added", text: "x", newNum: 1 }]);
assert.equal(computeDiff("a\n".repeat(10000), "b\n".repeat(10000)), null);
assert.equal(computeDiff("a\n".repeat(250), "b\n".repeat(250)), null);
assert.equal(computeDiff("a".repeat(256001), ""), null);
console.log("Diff checks passed.");
