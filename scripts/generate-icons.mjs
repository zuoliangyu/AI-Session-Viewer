import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
// Kept outside public/ so the 1.4 MB original is not shipped with the app.
const logo = resolve(root, "src-tauri/app-icon.png");
const marker = resolve(root, "src-tauri/icons/icon.png");

if (!existsSync(logo)) {
  console.log("[generate-icons] src-tauri/app-icon.png not found, skipping");
  process.exit(0);
}

let needsRegen = true;
if (existsSync(marker)) {
  needsRegen = statSync(logo).mtimeMs > statSync(marker).mtimeMs;
}

if (needsRegen) {
  console.log("[generate-icons] Logo changed, regenerating icons...");
  const tauriCli = createRequire(import.meta.url).resolve("@tauri-apps/cli/tauri.js");
  execFileSync(process.execPath, [tauriCli, "icon", logo], {
    cwd: root,
    stdio: "inherit",
    windowsHide: true,
  });
  copyFileSync(resolve(root, "src-tauri/icons/64x64.png"), resolve(root, "public/favicon.png"));
  console.log("[generate-icons] Done");
} else {
  console.log("[generate-icons] Icons up to date, skipping");
}
