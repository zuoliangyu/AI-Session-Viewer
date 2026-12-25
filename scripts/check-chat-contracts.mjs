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

const [chatCli, webChat, desktopChat, cli, ompProvider, messagesPage] = await Promise.all([
  readSource("crates/session-core/src/chat_cli.rs"),
  readSource("crates/session-web/src/chat_ws.rs"),
  readSource("src-tauri/src/commands/chat.rs"),
  readSource("crates/session-core/src/cli.rs"),
  readSource("crates/session-core/src/provider/omp.rs"),
  readSource("src/components/message/MessagesPage.tsx"),
]);

// Claude print-mode arguments live in one place and end option parsing
// before the prompt, so a prompt starting with `-` is never read as a flag.
assert.match(
  chatCli,
  /args\.push\("--"\.to_string\(\)\);\s*args\.push\(prompt\.to_string\(\)\);/,
  "Claude chat must pass `--` before the prompt",
);
for (const [name, source] of [["Web", webChat], ["Desktop", desktopChat]]) {
  assert.match(source, /chat_cli::run_claude_turn\(/, `${name} chat must run Claude turns via chat_cli`);
  assert.match(source, /chat_cli::run_codex_turn\(/, `${name} chat must run Codex turns via chat_cli`);
  assert.doesNotMatch(source, /Command::new\(/, `${name} chat must not spawn CLI processes itself`);
}
// The shared turn runner builds the Claude process from the shared args and
// the whitelisted environment.
const claudeTurn = chatCli.match(/pub async fn run_claude_turn[\s\S]*?\n}\n/)?.[0] ?? "";
assert.match(claudeTurn, /claude_print_args\(/, "Claude turns must build args via claude_print_args");
assert.match(claudeTurn, /apply_cli_env\(/, "Claude turns must use the shared CLI environment");
assert.match(claudeTurn, /CREATE_NO_WINDOW/, "Claude turns must not open a console window on Windows");
assert.match(chatCli, /cmd\.env_clear\(\);/, "Chat CLIs must start from a cleared, whitelisted environment");

// In-app chat only drives the local Claude / Codex CLIs.
assert.match(
  cli,
  /pub fn normalize_chat_source[\s\S]*?"claude" \| "codex"/,
  "In-app chat must be limited to Claude and Codex",
);
for (const [name, source] of [["Web", webChat], ["Desktop", desktopChat]]) {
  assert.match(source, /normalize_chat_source\(/, `${name} chat must reject non Claude/Codex sources`);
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
