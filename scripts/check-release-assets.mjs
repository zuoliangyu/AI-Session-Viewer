import assert from "node:assert/strict";
import { validateReleaseTag } from "../.github/scripts/validate-release-tag.mjs";
import { buildManifest, expectedAssets, findAssetProblems } from "../.github/scripts/prepare-release.mjs";

const version = "3.8.1";
const repository = "zuoliangyu/AI-Session-Viewer";

// Exactly what the published v3.8.1 release contains, except latest.json.
const published = [
  "ai-session-viewer-v3.8.1-windows-portable.zip",
  "AI.Session.Viewer-3.8.1-1.x86_64.rpm",
  "AI.Session.Viewer-3.8.1-1.x86_64.rpm.sig",
  "AI.Session.Viewer_3.8.1_amd64.AppImage",
  "AI.Session.Viewer_3.8.1_amd64.AppImage.sig",
  "AI.Session.Viewer_3.8.1_amd64.deb",
  "AI.Session.Viewer_3.8.1_amd64.deb.sig",
  "AI.Session.Viewer_3.8.1_universal.dmg",
  "AI.Session.Viewer_3.8.1_x64-setup.exe",
  "AI.Session.Viewer_3.8.1_x64-setup.exe.sig",
  "AI.Session.Viewer_3.8.1_x64_en-US.msi",
  "AI.Session.Viewer_3.8.1_x64_en-US.msi.sig",
  "AI.Session.Viewer_universal.app.tar.gz",
  "AI.Session.Viewer_universal.app.tar.gz.sig",
  "session-web-v3.8.1-linux-x86_64.tar.gz",
];
assert.deepEqual(expectedAssets(version).sort(), [...published].sort());

const assets = published.map((name) => ({ name, size: 1, state: "uploaded" }));
assert.deepEqual(findAssetProblems(version, assets), []);
assert.deepEqual(findAssetProblems(version, assets.slice(1)), [`Missing asset: ${published[0]}`]);
for (const broken of [{ state: "starter" }, { size: 0 }]) {
  const changed = assets.map((asset, index) => (index === 1 ? { ...asset, ...broken } : asset));
  assert.deepEqual(findAssetProblems(version, changed), [`Incomplete asset: ${published[1]}`]);
}
// Packages left over from another version do not count.
assert.equal(findAssetProblems("3.8.2", assets).length, published.length - 2);

const input = {
  version,
  repository,
  notes: "### Fixed",
  date: "2026-12-21T09:39:52.578Z",
  readSignature: (name) => `signature of ${name}`,
};
const manifest = buildManifest(input);
assert.equal(manifest.version, version);
assert.equal(manifest.notes, input.notes);
assert.equal(manifest.pub_date, input.date);
// Platform keys of the published v3.8.1 latest.json.
assert.deepEqual(Object.keys(manifest.platforms).sort(), [
  "darwin-aarch64", "darwin-aarch64-app", "darwin-x86_64", "darwin-x86_64-app",
  "linux-x86_64", "linux-x86_64-appimage", "linux-x86_64-deb", "linux-x86_64-rpm",
  "windows-x86_64", "windows-x86_64-msi", "windows-x86_64-nsis",
]);
for (const { url, signature } of Object.values(manifest.platforms)) {
  const name = url.slice(url.lastIndexOf("/") + 1);
  assert.equal(url, `https://github.com/${repository}/releases/download/v${version}/${name}`);
  assert.equal(signature, `signature of ${name}.sig`);
  assert.ok(published.includes(name), name);
}
assert.match(manifest.platforms["windows-x86_64-nsis"].url, /-setup\.exe$/);
assert.match(manifest.platforms["windows-x86_64-msi"].url, /\.msi$/);
assert.throws(() => buildManifest({ ...input, notes: " " }), /no notes/);
assert.throws(() => buildManifest({ ...input, readSignature: () => undefined }), /missing signature/);

validateReleaseTag("v3.8.1", version);
for (const tag of ["v3.8.2", "3.8.1", "v3.8.1-beta.1", "v3.8", " v3.8.1", undefined]) {
  assert.throws(() => validateReleaseTag(tag, version), /Release tag/);
}

console.log("Release asset, updater manifest and tag checks passed");
