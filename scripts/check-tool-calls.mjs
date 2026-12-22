import assert from "node:assert/strict";
import { describeToolCall, parsePatch, summarizeActivity } from "../src/services/toolCalls.ts";
import { parseSearchTerms, splitMatches } from "../src/services/searchQuery.ts";
import { readingRows } from "../src/services/reading.ts";

const describe = (name, input) => describeToolCall(name, typeof input === "string" ? input : JSON.stringify(input));
const mapped = (name, input) => {
  const call = describe(name, input);
  return [call.name, JSON.parse(call.input)];
};

// The same action of every agent ends up in the same viewer.
for (const [name, input] of [
  ["Bash", { command: "ls" }],
  ["shell", { command: ["bash", "-lc", "ls"] }],
  ["exec_command", { cmd: "ls", workdir: "/x" }],
  ["run_shell_command", { command: "ls" }],
  ["run_command", { CommandLine: "ls", Cwd: "/x" }],
]) {
  const [viewer, fields] = mapped(name, input);
  assert.equal(viewer, "Bash", name);
  assert.equal(fields.command, "ls", name);
}
for (const [name, input] of [
  ["Read", { file_path: "src/a.ts" }],
  ["read_file", { absolute_path: "src/a.ts" }],
  ["view_file", { AbsolutePath: "src/a.ts", StartLine: 5, EndLine: 9 }],
]) {
  const call = describe(name, input);
  assert.equal(call.name, "Read", name);
  assert.deepEqual(call.files, ["src/a.ts"], name);
}
assert.deepEqual((({ offset, limit }) => [offset, limit])(mapped("view_file", { AbsolutePath: "a", StartLine: 5, EndLine: 9 })[1]), [5, 4]);
for (const [name, input] of [
  ["replace", { file_path: "a", old_string: "x", new_string: "y" }],
  ["replace_file_content", { TargetFile: "a", TargetContent: "x", ReplacementContent: "y" }],
]) {
  const [viewer, fields] = mapped(name, input);
  assert.equal(viewer, "Edit", name);
  assert.deepEqual([fields.file_path, fields.old_string, fields.new_string], ["a", "x", "y"], name);
}
assert.equal(mapped("write_to_file", { TargetFile: "a", CodeContent: "body" })[1].content, "body");
assert.equal(mapped("grep_search", { Query: "needle", SearchPath: "src" })[1].pattern, "needle");
assert.equal(describe("shell", { command: ["git", "log", "-1"] }).input.includes("git log -1"), true);

const patch = `*** Begin Patch
*** Update File: src/old.ts
*** Move to: src/new.ts
@@ class A
 same
-gone
+here

@@
-x
+y
*** End of File
*** Add File: b.txt
+one
+two
*** Delete File: c.txt
*** End Patch`;
const edits = [
  { path: "src/old.ts", action: "update", movedTo: "src/new.ts", hunks: [
    { before: "same\ngone\n", after: "same\nhere\n" }, { before: "x", after: "y" },
  ] },
  { path: "b.txt", action: "add", hunks: [{ before: "", after: "one\ntwo" }] },
  { path: "c.txt", action: "delete", hunks: [] },
];
assert.deepEqual(parsePatch(patch), edits);
assert.deepEqual(parsePatch(patch.replaceAll("\n", "\r\n")), edits);
for (const [name, input] of [
  ["apply_patch", patch],
  ["apply_patch", { input: patch }],
  ["shell", { command: ["apply_patch", patch] }],
  ["shell", { command: ["bash", "-lc", `apply_patch <<'EOF'\n${patch}\nEOF\n`] }],
  ["exec_command", { cmd: `cd /x && apply_patch <<'EOF'\n${patch}\nEOF` }],
]) {
  const call = describe(name, input);
  assert.equal(call.kind, "edit", JSON.stringify(input).slice(0, 40));
  assert.deepEqual(call.edits, edits);
  assert.deepEqual(call.files, ["src/new.ts", "b.txt", "c.txt"]);
}
// Mentioning a patch is not applying one.
assert.equal(describe("shell", { command: `echo '${patch}'` }).edits, undefined);
assert.equal(parsePatch("no patch here"), null);
assert.deepEqual(parsePatch("*** Begin Patch\n*** Update File: a\n@@\n-x\n+y..."), [
  { path: "a", action: "update", hunks: [{ before: "x", after: "y..." }] },
]);

const multi = [{ path: "a", action: "update", hunks: [{ before: "x", after: "y" }, { before: "", after: "z" }] }];
assert.deepEqual(describe("MultiEdit", {
  file_path: "a", edits: [{ old_string: "x", new_string: "y" }, { old_string: "", new_string: "z" }],
}).edits, multi);
assert.deepEqual(describe("multi_replace_file_content", {
  TargetFile: "a", ReplacementChunks: [{ TargetContent: "x", ReplacementContent: "y" }, { ReplacementContent: "z" }],
}).edits, multi);

// Whatever can't be read keeps its original name and text.
for (const [name, input] of [
  ["exec_command", '{"cmd": "cut off...'],
  ["read_file", "{}"],
  ["replace", '{"other":1}'],
  ["MultiEdit", '{"file_path":"a","edits":"broken"}'],
  ["apply_patch", "not a patch"],
  ["mcp__files__read", '{"path":"a"}'],
  ["constructor", "{}"],
]) {
  const call = describe(name, input);
  assert.deepEqual([call.name, call.input, call.edits], [name, input, undefined], name);
}

const call = (name, input) => ({ type: "function_call", name, arguments: JSON.stringify(input), call_id: "" });
assert.deepEqual(summarizeActivity([
  call("read_file", { file_path: "/x/a.ts" }), call("read_file", { file_path: "/x/a.ts" }),
  { type: "tool_use", id: "1", name: "Read", input: JSON.stringify({ file_path: "C:\\x\\b.ts" }) },
  { type: "thinking", thinking: "" }, call("apply_patch", { input: patch }),
  call("shell", { command: "ls" }), call("grep_search", { pattern: "x" }), call("web_search", { query: "x" }),
  call("update_plan", {}), call("read_file", {}),
]), {
  read: ["a.ts", "b.ts"], edited: ["new.ts", "b.txt", "c.txt"], commands: 1, searches: 1, web: 1, other: 2,
});

// An image the assistant sent is content; one inside a tool result is a detail.
const image = { type: "image", media_type: null, byte_size: null, image_ref: null };
assert.deepEqual(readingRows([
  { role: "assistant", content: [image] },
  { role: "tool", content: [{ type: "tool_result", content: "", is_error: false }, image] },
], "smart").map((row) => row.details), [false, true]);

// Keep in step with `queries_split_into_words_and_quoted_phrases` in search.rs.
assert.deepEqual(parseSearchTerms("  Foo\tbar  foo "), ["foo", "bar"]);
assert.deepEqual(parseSearchTerms('"Hello World" x'), ["hello world", "x"]);
assert.deepEqual(parseSearchTerms('"never closed'), ["never closed"]);
assert.deepEqual(parseSearchTerms('name="a b"'), ['name="a', 'b"']);
assert.deepEqual(parseSearchTerms("查找　全角空格"), ["查找", "全角空格"]);
assert.deepEqual(parseSearchTerms(' "" "  " '), []);

const marked = (text, query) => splitMatches(text, parseSearchTerms(query))
  .map((part) => part.match ? `[${part.text}]` : part.text).join("");
assert.equal(marked("Alpha beta alpha", "alpha BETA"), "[Alpha] [beta] [alpha]");
assert.equal(marked("abcd", "abc bcd"), "[abcd]");
assert.equal(marked("aaaa", "aa"), "[aaaa]");
assert.equal(marked('{"p": "C:\\\\a"}', "C:\\a"), '{"p": "[C:\\\\a]"}');
assert.equal(marked("nothing", "x"), "nothing");
assert.equal(marked("İx", "x"), "İx");
console.log("Tool call mapping, activity summaries and search terms checks passed.");
