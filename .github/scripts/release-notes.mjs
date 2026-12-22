// Writes the release body: this version's CHANGELOG section plus a download
// table. It is also what the in-app update dialog shows (latest.json notes).
import { readFileSync, writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const DOWNLOADS = `## Downloads

| Platform | Installer | Portable |
|----------|-----------|----------|
| Windows | \`.msi\` / \`.exe\` (NSIS) | \`*-portable.zip\` |
| macOS (Universal) | \`.dmg\` | — |
| Linux | \`.deb\` / \`.rpm\` / \`.AppImage\` | — |

> Windows 便携版解压即用，无需安装。需要系统已安装 WebView2（Win10/11 默认内置）。
`;

export function changelogSection(changelog, version) {
  const lines = changelog.split(/\r?\n/);
  const start = lines.findIndex((line) => line.startsWith(`## [${version}]`));
  const rest = start < 0 ? [] : lines.slice(start + 1);
  const end = rest.findIndex((line) => line.startsWith("## [") || line === "---");
  const section = (end < 0 ? rest : rest.slice(0, end)).join("\n").trim();
  if (!section) throw new Error(`CHANGELOG.md has no entries for ${version}`);
  return section;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const version = process.env.RELEASE_TAG.replace(/^v/, "");
  const changelog = readFileSync(new URL("../../CHANGELOG.md", import.meta.url), "utf8");
  writeFileSync(process.argv[2], `${changelogSection(changelog, version)}\n\n${DOWNLOADS}`);
  console.log(`Release notes for ${version} written to ${process.argv[2]}`);
}
