import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";
import ReactDOM from "react-dom";
import { Copy, Check, Pencil, Trash2 } from "lucide-react";
import type { ProjectEntry } from "../../types";
import { sourceSupportsDelete } from "../layout/sourceOptions";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";

interface ProjectActionsMenuProps {
  project: ProjectEntry;
  source: string;
  anchorRect: DOMRect;
  onClose: () => void;
  onRename: (project: ProjectEntry) => void;
  onDelete: (project: ProjectEntry) => void;
}

export function ProjectActionsMenu({
  project,
  source,
  anchorRect,
  onClose,
  onRename,
  onDelete,
}: ProjectActionsMenuProps) {
  const { t } = useTranslation();
  const menuRef = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const { copied, copy } = useCopyFeedback(300);
  const [copyFailed, setCopyFailed] = useState(false);
  const [opener] = useState(() => document.activeElement);

  // The menu sits at the end of the page, so the keyboard has to be moved into
  // it, and back to the button that opened it on Escape.
  useEffect(() => {
    menuRef.current?.querySelector<HTMLButtonElement>("[role='menuitem']")?.focus();
    const handleMouseDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        onCloseRef.current();
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape" && e.key !== "Tab") return;
      // Tab then continues from the button that opened the menu.
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus();
      onCloseRef.current();
    };
    document.addEventListener("mousedown", handleMouseDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handleMouseDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [opener]);

  const moveFocus = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("[role='menuitem']"));
    const current = items.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
      : (current + (event.key === "ArrowUp" ? -1 : 1) + items.length) % items.length;
    items[next]?.focus();
  };

  // 定位：基于 anchorRect，自动翻转防止溢出视口
  const menuWidth = 220;
  const menuHeight = 120;
  let left = anchorRect.right - menuWidth;
  let top = anchorRect.bottom + 4;
  if (left < 8) left = 8;
  if (top + menuHeight > window.innerHeight - 8) {
    top = anchorRect.top - menuHeight - 4;
  }

  const handleCopy = async () => setCopyFailed(!await copy(project.displayPath));

  return ReactDOM.createPortal(
    <div
      ref={menuRef}
      role="menu"
      aria-label={t("操作")}
      onKeyDown={moveFocus}
      className="fixed z-50 bg-card border border-border rounded-lg shadow-lg py-1"
      style={{ left, top, width: menuWidth }}
    >
      {/* 路径行 */}
      <div className="px-3 py-2 border-b border-border flex items-start gap-2">
        <div className="text-xs text-muted-foreground break-all max-h-20 overflow-y-auto flex-1">
          {project.displayPath}
          {copyFailed && <p role="alert" className="mt-1 text-destructive">{t("复制失败，请手动选择文本复制")}</p>}
        </div>
        <button
          role="menuitem"
          onClick={() => void handleCopy()}
          className="shrink-0 p-0.5 rounded text-muted-foreground hover:text-foreground transition-colors"
          title={t("复制路径")}
          aria-label={t("复制路径")}
        >
          {copied
            ? <Check className="w-3.5 h-3.5 text-success" />
            : <Copy className="w-3.5 h-3.5" />}
        </button>
      </div>

      {/* 重命名（仅 claude） */}
      {source === "claude" && (
        <button
          role="menuitem"
          onClick={() => { onRename(project); onClose(); }}
          className="w-full text-left px-3 py-2 text-sm text-foreground hover:bg-accent/50 transition-colors flex items-center gap-2"
        >
          <Pencil className="w-3.5 h-3.5" />
          {t("设置别名")}</button>
      )}

      {/* 只读数据源（Antigravity）不支持删除，其余本地会话源均支持删除会话数据 */}
      {sourceSupportsDelete(source) && (
      <button
        role="menuitem"
        onClick={() => { onDelete(project); onClose(); }}
        className="w-full text-left px-3 py-2 text-sm text-destructive hover:bg-destructive/10 transition-colors flex items-center gap-2"
      >
        <Trash2 className="w-3.5 h-3.5" />
        {t("删除会话数据")}</button>
      )}

    </div>,
    document.body
  );
}
