import { spawn } from "node:child_process";
import { availableParallelism } from "node:os";
import { fileURLToPath } from "node:url";

// Each regression installs its own in-memory API / browser mocks. Isolate
// processes so module hooks and globals cannot change another check's result.
if (Number(process.versions.node.split(".")[0]) < 24) {
  console.error("check:regressions requires Node.js 24 or newer; check:scripts still supports Node.js 22.");
  process.exit(1);
}

const checks = [
  "check-sync-preview.mjs",
  "check-cross-project-tags.mjs",
  "check-question-depths.mjs",
  "check-request-isolation.mjs",
  "check-request-log-pagination.mjs",
  "check-chat-lifecycle.mjs",
  "check-message-navigation.mjs",
  "check-markdown-links.mjs",
  "check-chat-page-lifecycle.mjs",
  "check-chat-stream.mjs",
  "check-chat-history.mjs",
  "check-chat-render.mjs",
  "check-updates.mjs",
  "check-reading.mjs",
  "check-node-isolation.mjs",
  "check-line-diff.mjs",
  "check-store-refresh.mjs",
  "check-tool-calls.mjs",
  "check-workspace-tools.mjs",
  "check-project-groups.mjs",
  "check-export-filenames.mjs",
  "check-release-assets.mjs",
];

const TIMEOUT_MS = 60_000;
const cwd = fileURLToPath(new URL("../", import.meta.url));

/** Run one check, holding back its output so parallel checks don't interleave. */
function run(check) {
  return new Promise((resolve) => {
    const output = [];
    const child = spawn(process.execPath, [fileURLToPath(new URL(check, import.meta.url))], {
      cwd,
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
      timeout: TIMEOUT_MS,
    });
    child.stdout.on("data", (chunk) => output.push(chunk));
    child.stderr.on("data", (chunk) => output.push(chunk));
    const finish = (failure) => resolve({ failure, output: Buffer.concat(output).toString("utf8").trimEnd() });
    child.on("error", (error) => finish(error.message));
    child.on("close", (code, signal) => {
      if (code === 0) finish(null);
      else finish(signal ? `${signal} (limit ${TIMEOUT_MS / 1000}s)` : `exit code ${code}`);
    });
  });
}

const results = new Array(checks.length);
let next = 0;
let printed = 0;
async function worker() {
  while (next < checks.length) {
    const index = next++;
    results[index] = await run(checks[index]);
    // Report in list order, as soon as everything before it has finished.
    for (; results[printed]; printed++) {
      const { failure, output } = results[printed];
      if (output) console.log(output);
      if (failure) console.error(`[check-regressions] FAIL: ${checks[printed]} (${failure})`);
      else console.log(`[check-regressions] PASS: ${checks[printed]}`);
    }
  }
}
await Promise.all(Array.from({ length: Math.min(checks.length, availableParallelism()) }, worker));

const failed = checks.filter((_, index) => results[index].failure);
if (failed.length) {
  console.error(`[check-regressions] ${failed.length} of ${checks.length} failed: ${failed.join(", ")}`);
  process.exitCode = 1;
} else {
  console.log(`[check-regressions] All ${checks.length} checks passed`);
}
