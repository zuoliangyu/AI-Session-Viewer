// Last step before a draft release becomes public. Checks that every expected
// package is uploaded, then writes latest.json from the uploaded signatures.
//
// latest.json is not left to tauri-action: its three platform jobs each
// download, edit and re-upload the same file, so they can drop each other's
// entries, and re-running the macOS job keeps the previous signature.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

/** Updater platform key -> the package installed on that platform. */
export function updaterPackages(version) {
  const macos = "AI.Session.Viewer_universal.app.tar.gz";
  const appImage = `AI.Session.Viewer_${version}_amd64.AppImage`;
  const msi = `AI.Session.Viewer_${version}_x64_en-US.msi`;
  return {
    "linux-x86_64": appImage,
    "linux-x86_64-appimage": appImage,
    "linux-x86_64-deb": `AI.Session.Viewer_${version}_amd64.deb`,
    "linux-x86_64-rpm": `AI.Session.Viewer-${version}-1.x86_64.rpm`,
    "windows-x86_64": msi,
    "windows-x86_64-msi": msi,
    "windows-x86_64-nsis": `AI.Session.Viewer_${version}_x64-setup.exe`,
    "darwin-aarch64": macos,
    "darwin-x86_64": macos,
    "darwin-aarch64-app": macos,
    "darwin-x86_64-app": macos,
  };
}

/** Everything the build jobs must have uploaded (latest.json is added here). */
export function expectedAssets(version) {
  const signed = [...new Set(Object.values(updaterPackages(version)))];
  return [
    ...signed.flatMap((name) => [name, `${name}.sig`]),
    `AI.Session.Viewer_${version}_universal.dmg`,
    `ai-session-viewer-v${version}-windows-portable.zip`,
    `session-web-v${version}-linux-x86_64.tar.gz`,
  ];
}

export function findAssetProblems(version, assets) {
  const uploaded = new Map(assets.map((asset) => [asset.name, asset]));
  return expectedAssets(version).flatMap((name) => {
    const asset = uploaded.get(name);
    if (!asset) return [`Missing asset: ${name}`];
    return asset.state === "uploaded" && asset.size > 0 ? [] : [`Incomplete asset: ${name}`];
  });
}

/** `readSignature` returns the content of an uploaded `.sig` file. */
export function buildManifest({ version, repository, notes, date, readSignature }) {
  if (!notes?.trim()) throw new Error("The release has no notes; the update dialog would be empty");
  const platforms = {};
  for (const [platform, name] of Object.entries(updaterPackages(version))) {
    const signature = readSignature(`${name}.sig`);
    if (!signature?.trim()) throw new Error(`Empty or missing signature: ${name}.sig`);
    // The public URL. The asset's own URL still says "untagged-…" in a draft.
    platforms[platform] = { signature, url: `https://github.com/${repository}/releases/download/v${version}/${name}` };
  }
  return { version, notes, pub_date: date, platforms };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  // release.json: { assets: [{ name, size, state }], body }
  const [releaseFile, signatureDir, output] = process.argv.slice(2);
  const version = process.env.RELEASE_TAG.replace(/^v/, "");
  const release = JSON.parse(readFileSync(releaseFile, "utf8"));
  const problems = findAssetProblems(version, release.assets);
  if (problems.length) {
    for (const problem of problems) console.error(`::error::${problem}`);
    console.error("The release stays a draft. Re-run the job that builds the missing package, then this one.");
    process.exit(1);
  }
  const manifest = buildManifest({
    version,
    repository: process.env.GITHUB_REPOSITORY,
    notes: release.body,
    date: new Date().toISOString(),
    readSignature: (name) => {
      const path = join(signatureDir, name);
      return existsSync(path) ? readFileSync(path, "utf8") : undefined;
    },
  });
  writeFileSync(output, JSON.stringify(manifest, null, 2));
  console.log(`Verified ${expectedAssets(version).length} assets; latest.json covers ${Object.keys(manifest.platforms).join(", ")}`);
}
