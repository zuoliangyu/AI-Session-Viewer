import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const mode = process.argv[2] ?? "sync";
if (mode !== "sync" && mode !== "check") {
  console.error("[sync-version] Unknown mode: " + mode);
  console.error("[sync-version] Expected: sync or check");
  process.exit(2);
}

// 1. Read version from package.json (single source of truth)
const pkg = JSON.parse(readFileSync(resolve(root, "package.json"), "utf-8"));
const version = pkg.version;

// 2. Read other files
const tauriConfPath = resolve(root, "src-tauri/tauri.conf.json");
const cargoTomlPaths = [
  resolve(root, "src-tauri/Cargo.toml"),
  resolve(root, "crates/session-core/Cargo.toml"),
  resolve(root, "crates/session-web/Cargo.toml"),
];
const lockfilePath = resolve(root, "package-lock.json");
const cargoLockPath = resolve(root, "Cargo.lock");

const tauriConf = JSON.parse(readFileSync(tauriConfPath, "utf-8"));

function readLockfileVersion() {
  if (!existsSync(lockfilePath)) return { topLevel: null, rootPkg: null };
  const lock = JSON.parse(readFileSync(lockfilePath, "utf-8"));
  return {
    topLevel: lock.version ?? null,
    rootPkg: lock.packages?.[""]?.version ?? null,
    raw: lock,
  };
}

const versionField = /^(version[ \t]*=[ \t]*")([^"]+)"/m;
const nameField = /^name[ \t]*=[ \t]*"([^"]+)"/m;
const cargoPackages = cargoTomlPaths.map((path) => {
  const content = readFileSync(path, "utf-8");
  const name = content.match(nameField)?.[1];
  const cargoVersion = content.match(versionField)?.[2];
  if (!name || !cargoVersion) throw new Error("[sync-version] Missing package name or version: " + path);
  return { path, content, name, cargoVersion };
});

// Only patch local package versions in Cargo's generated format. Preserve
// registry/git entries, checksums, dependency lists and line endings verbatim.
function prepareCargoLock() {
  const names = new Set(cargoPackages.map(({ name }) => name));
  const versions = new Map();
  const content = readFileSync(cargoLockPath, "utf-8");
  const blocks = content.split(/(?=^\[\[package\]\][ \t]*\r?$)/m);
  const updated = blocks.map((block) => {
    const name = block.match(nameField)?.[1];
    if (!names.has(name) || /^source[ \t]*=/m.test(block)) return block;
    const current = block.match(versionField)?.[2];
    if (!current || versions.has(name)) {
      throw new Error("[sync-version] Invalid or duplicate Cargo.lock entry: " + name);
    }
    versions.set(name, current);
    return block.replace(versionField, (_, prefix) => prefix + version + '"');
  }).join("");
  for (const name of names) {
    if (!versions.has(name)) throw new Error("[sync-version] Missing local Cargo.lock entry: " + name);
  }
  return { versions, updated, changed: updated !== content };
}

const cargoLock = prepareCargoLock();

if (mode === "check") {
  // Verify all versions match
  let mismatch = false;
  if (tauriConf.version !== version) {
    console.error(
      `[sync-version] MISMATCH: tauri.conf.json "${tauriConf.version}" != package.json "${version}"`,
    );
    mismatch = true;
  }
  for (const { path: cargoPath, cargoVersion, name } of cargoPackages) {
    if (cargoVersion !== version) {
      const rel = cargoPath.replace(root + "/", "").replace(root + "\\", "");
      console.error(
        `[sync-version] MISMATCH: ${rel} "${cargoVersion}" != package.json "${version}"`,
      );
      mismatch = true;
    }
    const locked = cargoLock.versions.get(name);
    if (locked !== version) {
      console.error('[sync-version] MISMATCH: Cargo.lock (' + name + ') "' + locked + '" != package.json "' + version + '"');
      mismatch = true;
    }
  }
  const lock = readLockfileVersion();
  if (lock.topLevel && lock.topLevel !== version) {
    console.error(
      `[sync-version] MISMATCH: package-lock.json (root) "${lock.topLevel}" != package.json "${version}"`,
    );
    mismatch = true;
  }
  if (lock.rootPkg && lock.rootPkg !== version) {
    console.error(
      `[sync-version] MISMATCH: package-lock.json (packages."") "${lock.rootPkg}" != package.json "${version}"`,
    );
    mismatch = true;
  }
  if (mismatch) {
    console.error(
      '[sync-version] Run "npm run sync-version" to fix, then rebuild.',
    );
    process.exit(1);
  }
  console.log(`[sync-version] All versions consistent: ${version}`);
} else {
  // Sync mode (default): write package.json version to other files
  let changed = false;

  if (tauriConf.version !== version) {
    tauriConf.version = version;
    writeFileSync(tauriConfPath, JSON.stringify(tauriConf, null, 2) + "\n");
    console.log(`[sync-version] tauri.conf.json -> ${version}`);
    changed = true;
  }

  for (const { path: cargoPath, cargoVersion, content } of cargoPackages) {
    if (cargoVersion !== version) {
      const updated = content.replace(versionField, (_, prefix) => prefix + version + '"');
      writeFileSync(cargoPath, updated);
      const rel = cargoPath.replace(root + "/", "").replace(root + "\\", "");
      console.log(`[sync-version] ${rel} -> ${version}`);
      changed = true;
    }
  }

  if (cargoLock.changed) {
    writeFileSync(cargoLockPath, cargoLock.updated);
    console.log("[sync-version] Cargo.lock -> " + version);
    changed = true;
  }

  // Sync the two version slots in package-lock.json (top-level and the
  // root package entry under packages[""]). Avoids running `npm install`
  // here so we don't perturb dependency resolution as a side effect.
  const lock = readLockfileVersion();
  if (lock.raw) {
    let lockChanged = false;
    if (lock.topLevel && lock.topLevel !== version) {
      lock.raw.version = version;
      lockChanged = true;
    }
    if (lock.rootPkg && lock.rootPkg !== version) {
      lock.raw.packages[""].version = version;
      lockChanged = true;
    }
    if (lockChanged) {
      writeFileSync(lockfilePath, JSON.stringify(lock.raw, null, 2) + "\n");
      console.log(`[sync-version] package-lock.json -> ${version}`);
      changed = true;
    }
  }

  if (!changed) {
    console.log(`[sync-version] Already in sync: ${version}`);
  }
}
