import { t } from "../i18n/index.js";
import { api } from "./api";
import type { ExportFormat } from "../types";

declare const __IS_TAURI__: boolean;

/** Session export formats plus CSV, which only usage data can be saved as. */
type SaveFormat = ExportFormat | "csv";

const EXT: Record<SaveFormat, string> = {
  json: "json",
  markdown: "md",
  html: "html",
  csv: "csv",
};

const MIME: Record<SaveFormat, string> = {
  json: "application/json",
  markdown: "text/markdown",
  html: "text/html",
  csv: "text/csv;charset=utf-8",
};

export const FORMAT_LABEL: Record<SaveFormat, string> = {
  json: "JSON",
  markdown: "Markdown",
  html: "HTML",
  csv: "CSV",
};

/** 把会话标题清洗成可作为文件名的安全字符串；标题过长时只截标题，保留 `suffix`。 */
export function sanitizeFilename(base: string, suffix = ""): string {
  const cleaned = base
    // eslint-disable-next-line no-control-regex
    .replace(/[\\/:*?"<>|\u0000-\u001f]+/g, "_")
    .replace(/\s+/g, " ")
    .trim();
  return (cleaned || "session").slice(0, 60 - suffix.length) + suffix;
}

function filenameFor(base: string, format: SaveFormat, suffix = ""): string {
  return `${sanitizeFilename(base, suffix)}.${EXT[format]}`;
}

/** 同名去重：collision 时追加 _2 / _3 … */
function dedupName(base: string, format: ExportFormat, used: Set<string>): string {
  let name = filenameFor(base, format);
  let n = 1;
  while (used.has(name)) {
    n += 1;
    name = filenameFor(base, format, `_${n}`);
  }
  used.add(name);
  return name;
}

function browserDownload(content: string, filename: string, format: SaveFormat) {
  const blob = new Blob([content], { type: MIME[format] });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/**
 * 保存单个导出内容。
 * - Tauri：弹保存对话框选路径 → 后端写文件。
 * - Web：构造 Blob 触发浏览器下载。
 * `suffix` 接在文件名末尾，标题过长时也会保留。
 * 返回是否真正保存（Tauri 下用户取消对话框时返回 false）。
 */
export async function saveExport(
  content: string,
  filenameBase: string,
  format: SaveFormat,
  suffix = "",
): Promise<boolean> {
  const filename = filenameFor(filenameBase, format, suffix);

  if (__IS_TAURI__) {
    const { save } = await import("@tauri-apps/plugin-dialog");
    const path = await save({
      defaultPath: filename,
      filters: [{ name: FORMAT_LABEL[format], extensions: [EXT[format]] }],
    });
    if (!path) return false;
    await api.writeExportFile(path, content);
    return true;
  }

  browserDownload(content, filename, format);
  return true;
}

export interface ExportItem {
  content: string;
  filenameBase: string;
}

/**
 * 批量保存多个导出内容（每条一个文件）。
 * - Tauri：弹选目录对话框 → 逐个写入该目录。
 * - Web：逐个触发浏览器下载（带轻微间隔，避免浏览器丢弃连续下载）。
 * 返回实际写出的文件数（Tauri 下取消选目录返回 0）。
 */
export async function saveExportMany(
  items: ExportItem[],
  format: ExportFormat,
): Promise<number> {
  if (items.length === 0) return 0;
  const used = new Set<string>();

  if (__IS_TAURI__) {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const dir = await open({ directory: true, multiple: false, title: t("选择导出目录") });
    if (!dir || typeof dir !== "string") return 0;
    const { join } = await import("@tauri-apps/api/path");

    let count = 0;
    for (const it of items) {
      const name = dedupName(it.filenameBase, format, used);
      const full = await join(dir, name);
      await api.writeExportFile(full, it.content);
      count += 1;
    }
    return count;
  }

  for (const it of items) {
    const name = dedupName(it.filenameBase, format, used);
    browserDownload(it.content, name, format);
    await new Promise((r) => setTimeout(r, 150));
  }
  return items.length;
}
