import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDirectory = dirname(fileURLToPath(import.meta.url));
const repositoryRoot = resolve(scriptDirectory, "..");

async function readSource(relativePath) {
  // Git may check files out with CRLF on Windows; the patterns below are
  // written with LF.
  const text = await readFile(resolve(repositoryRoot, relativePath), "utf8");
  return text.replace(/\r\n/g, "\n");
}

const [chatCli, claudeChat, webChat, desktopChat, cli, ompProvider, messagesPage] = await Promise.all([
  readSource("crates/session-core/src/chat_cli.rs"),
  readSource("crates/session-core/src/claude_chat.rs"),
  readSource("crates/session-web/src/chat_ws.rs"),
  readSource("src-tauri/src/commands/chat.rs"),
  readSource("crates/session-core/src/cli.rs"),
  readSource("crates/session-core/src/provider/omp.rs"),
  readSource("src/components/message/MessagesPage.tsx"),
]);

for (const [name, source] of [["Web", webChat], ["Desktop", desktopChat]]) {
  assert.match(source, /chat_cli::run_turn\(/, `${name} chat must run every source via chat_cli::run_turn`);
  assert.match(source, /normalize_chat_source\(/, `${name} chat must reject sources without in-app chat`);
  assert.doesNotMatch(source, /Command::new\(/, `${name} chat must not spawn CLI processes itself`);
}
const body = (source, name) => source.match(new RegExp(`fn ${name}\\b[\\s\\S]*?\\n}\\n`))?.[0] ?? "";
for (const source of ["claude", "codex", "antigravity"]) {
  assert.match(body(chatCli, "run_turn"), new RegExp(`"${source}" =>`), `run_turn must handle ${source}`);
  assert.match(body(cli, "normalize_chat_source"), new RegExp(`"${source}"`), `In-app chat must accept ${source}`);
}
// The prompt goes over stdin, so one starting with `-` is never read as a flag.
const claudeArgs = body(claudeChat, "claude_args");
assert.match(claudeArgs, /"--input-format"/, "Claude chat must read the prompt from stdin");
assert.doesNotMatch(claudeArgs, /\bprompt\b(?!-tool)/, "Claude arguments must not contain the prompt");
// The Claude process uses the whitelisted environment.
const claudeTurn = body(claudeChat, "run_claude_turn");
assert.match(claudeTurn, /claude_args\(/, "Claude turns must build args via claude_args");
assert.match(claudeTurn, /apply_cli_env\(/, "Claude turns must use the shared CLI environment");
assert.match(claudeTurn, /CREATE_NO_WINDOW/, "Claude turns must not open a console window on Windows");
assert.match(chatCli, /cmd\.env_clear\(\);/, "Chat CLIs must start from a cleared, whitelisted environment");
// The pages show the composer only for detected CLIs.
for (const source of ["claude", "codex", "antigravity"]) {
  assert.match(body(cli, "discover_installations"), new RegExp(`cli_type: "${source}"`), `${source} must be detected`);
}

assert.match(
  ompProvider,
  /XDG_DATA_HOME/,
  "OMP session discovery must support XDG data migration",
);

assert.doesNotMatch(
  messagesPage,
  /const cliAvailable = source === "omp" \|\|/,
  "CLI availability must come from CLI detection",
);

// Antigravity FTS-recovered sessions are read-only: never resumable, deletable, or mislabelled as IDE.
const sourcesModule = await import(new URL("../src/utils/sources.ts", import.meta.url));
const ftsPath = "C:\\Users\\demo\\.gemini\\antigravity\\conversation_summaries.db#conv-123";
const cliPath = "C:\\Users\\demo\\.gemini\\antigravity-cli\\brain\\conv-123\\.system_generated\\logs\\transcript_full.jsonl";
const idePath = "C:\\Users\\demo\\.gemini\\antigravity\\brain\\conv-123\\.system_generated\\logs\\transcript_full.jsonl";
assert.equal(sourcesModule.isAntigravityFtsSession("antigravity", ftsPath), true);
assert.equal(sourcesModule.isAntigravityIdeSession("antigravity", ftsPath), false);
assert.equal(sourcesModule.sessionSupportsResume("antigravity", ftsPath), false);
assert.equal(sourcesModule.sessionSupportsDelete("antigravity", ftsPath), false);
assert.equal(sourcesModule.isAntigravityFtsSession("antigravity", cliPath), false);
assert.equal(sourcesModule.sessionSupportsResume("antigravity", cliPath), true);
assert.equal(sourcesModule.isAntigravityIdeSession("antigravity", idePath), true);
// Of Antigravity, only CLI sessions can be continued inside the app.
assert.equal(sourcesModule.sessionSupportsInlineChat("antigravity", cliPath), true);
assert.equal(sourcesModule.sessionSupportsInlineChat("antigravity", idePath), false);
assert.equal(sourcesModule.sessionSupportsInlineChat("antigravity", ftsPath), false);
assert.equal(sourcesModule.sessionSupportsInlineChat("codex", "/any"), true);
assert.equal(sourcesModule.sessionSupportsInlineChat("gemini", "/any"), false);
