import assert from "node:assert/strict";
import { readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const dir = process.argv[2] ?? "dist";
const manifest = JSON.parse(readFileSync(join(dir, ".vite/manifest.json"), "utf8"));
const chunks = Object.values(manifest);
const markdown = chunks.find((chunk) => chunk.name === "markdown-vendor");
const prism = chunks.find((chunk) => chunk.name === "PrismCode");
assert.ok(markdown && prism, "Missing separate Markdown and Prism bundles");

const initial = new Set();
function visit(key) {
  const chunk = manifest[key];
  if (initial.has(chunk)) return;
  initial.add(chunk);
  for (const dep of chunk.imports ?? []) visit(dep);
}
visit("index.html");
for (const chunk of [markdown, prism]) {
  assert.ok(!initial.has(chunk), chunk.file + " must load on demand");
  assert.ok(statSync(join(dir, chunk.file)).size < 300_000, chunk.file + " exceeds 300 kB");
}
const languages = new Set(prism.dynamicImports.map((key) => manifest[key].name));
for (const name of ["typescript", "python", "rust", "markup"]) {
  assert.ok(languages.has(name), name + " grammar must be lazy");
}
console.log("Markdown and Prism are deferred. Lazy grammar count:", languages.size);
