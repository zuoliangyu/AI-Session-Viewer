import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const root = mkdtempSync(join(tmpdir(), "asv-sync-version-"));
const script = join(root, "scripts/sync-version.mjs");
const packages = [
  ["src-tauri", "ai-session-viewer"],
  ["crates/session-core", "session-core"],
  ["crates/session-web", "session-web"],
];
const read = (file) => readFileSync(join(root, file), "utf8");
const write = (file, text) => writeFileSync(join(root, file), text);
const run = (mode, expected = 0) => {
  const result = spawnSync(process.execPath, [script, mode], { encoding: "utf8", windowsHide: true });
  assert.equal(result.status, expected, result.stderr || result.stdout);
  return result;
};

try {
  mkdirSync(dirname(script));
  copyFileSync(new URL("./sync-version.mjs", import.meta.url), script);
  write("package.json", JSON.stringify({ version: "1.2.4" }));
  write("package-lock.json", JSON.stringify({ version: "1.2.3", packages: { "": { version: "1.2.3" } } }));
  for (const [dir, name] of packages) {
    mkdirSync(join(root, dir), { recursive: true });
    write(dir + "/Cargo.toml", '[package]\nname = "' + name + '"\nversion = "1.2.3"\n');
  }
  const conf = "src-tauri/tauri.conf.json";
  write(conf, JSON.stringify({ version: "1.2.3" }));
  const thirdParty = '[[package]]\r\nname = "session-core"\r\nversion = "1.2.3"\r\nsource = "registry+example"\r\n';
  const local = (name, version) => '[[package]]\r\nname = "' + name + '"\r\nversion = "' + version + '"\r\n';
  const lock = (version) => "version = 4\r\n" + thirdParty + packages.map(([, name]) => local(name, version)).join("");

  for (const invalid of [thirdParty, lock("1.2.3") + local("session-web", "1.2.3")]) {
    write("Cargo.lock", invalid);
    for (const mode of ["check", "sync"]) {
      assert.match(run(mode, 1).stderr, /Cargo\.lock/);
      assert.equal(read("Cargo.lock"), invalid);
      assert.equal(JSON.parse(read(conf)).version, "1.2.3");
    }
  }
  write("Cargo.lock", lock("1.2.3"));
  run("sync");
  assert.equal(read("Cargo.lock"), lock("1.2.4"));
  run("check");
  assert.match(run("sync").stdout, /Already in sync/);
  write("Cargo.lock", lock("1.2.3"));
  const mismatch = run("check", 1);
  for (const [, name] of packages) assert.ok(mismatch.stderr.includes("Cargo.lock (" + name + ")"));
  assert.equal(read("Cargo.lock"), lock("1.2.3"));
  run("sync");
  assert.equal(read("Cargo.lock"), lock("1.2.4"));
  run("check");
  console.log("Version sync checks passed.");
} finally {
  rmSync(root, { recursive: true, force: true });
}
