import assert from "node:assert/strict";
import { registerHooks } from "node:module";

// Real export helpers in web mode, with the browser download captured in memory.
const stubs = {
  "../i18n/index.js": "export const t = (key) => key;",
  "./api": "export const api = {};",
};
const hooks = registerHooks({
  resolve(specifier, context, nextResolve) {
    if (Object.hasOwn(stubs, specifier)) return { url: "asv-export:" + specifier, shortCircuit: true };
    return nextResolve(specifier, context);
  },
  load(url, context, nextLoad) {
    if (url.startsWith("asv-export:")) {
      return { format: "module", source: stubs[url.slice("asv-export:".length)], shortCircuit: true };
    }
    return nextLoad(url, context);
  },
});

const downloads = [];
globalThis.__IS_TAURI__ = false;
globalThis.document = {
  createElement: () => ({ click() { downloads.push(this.download); }, remove() {} }),
  body: { appendChild() {} },
};
URL.createObjectURL = () => "blob:test";
URL.revokeObjectURL = () => {};

try {
  const { sanitizeFilename, saveExport, saveExportMany } = await import("../src/services/exportHelpers.ts");
  const long = "x".repeat(80);

  assert.equal(sanitizeFilename("a/b: c"), "a_b_ c");
  assert.equal(sanitizeFilename("", "_handoff"), "session_handoff");
  assert.equal(sanitizeFilename(long).length, 60);

  await saveExport("body", long, "markdown", "_handoff");
  assert.equal(downloads.pop(), `${"x".repeat(52)}_handoff.md`, "a long title keeps the suffix");

  // The suffix used to be cut off with the title, so this never finished.
  const items = [long, long, long, "short", "short"].map((filenameBase) => ({ content: "", filenameBase }));
  assert.equal(await saveExportMany(items, "json"), 5);
  assert.deepEqual(downloads, [
    `${long.slice(0, 60)}.json`,
    `${long.slice(0, 58)}_2.json`,
    `${long.slice(0, 58)}_3.json`,
    "short.json",
    "short_2.json",
  ]);
  console.log("Export filename checks passed (suffix kept, long duplicate titles).");
} finally {
  hooks.deregister();
}
