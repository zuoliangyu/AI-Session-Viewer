import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { useEffect, useRef, useState } from "react";
import ReactDOM from "react-dom";
import { FileJson, FileText, FileCode } from "lucide-react";
import type { ExportContent, ExportFormat } from "../../types";
import { FORMAT_LABEL } from "../../services/exportHelpers";

interface ExportFormatMenuProps {
  anchorRect: DOMRect;
  /** 标题，默认「导出为」。 */
  title?: string;
  onPick: (format: ExportFormat, content: ExportContent) => void;
  onClose: () => void;
}

const CONTENTS: { content: ExportContent; label: string; hint: string }[] = [
  { content: "full", get label() { return t("完整"); }, get hint() { return t("包含思考过程、工具参数和全部输出"); } },
  { content: "summary", get label() { return t("含工具摘要"); }, get hint() { return t("对话正文，加上每次工具调用的一行摘要"); } },
  { content: "conversation", get label() { return t("仅对话"); }, get hint() { return t("只保留用户与助手的对话正文"); } },
];

const FORMATS: { format: ExportFormat; icon: typeof FileJson }[] = [
  { format: "json", icon: FileJson },
  { format: "markdown", icon: FileText },
  { format: "html", icon: FileCode },
];

/** 选择导出内容和格式的小浮层（portal 定位，自动翻转防溢出）。 */
export function ExportFormatMenu({
  anchorRect,
  title = t("导出为"),
  onPick,
  onClose,
}: ExportFormatMenuProps) {
  useTranslation();
  const [content, setContent] = useState<ExportContent>("full");
  const menuRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const handleMouseDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        onClose();
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    document.addEventListener("mousedown", handleMouseDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handleMouseDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [onClose]);

  const menuWidth = 208;
  const menuHeight = 285;
  let left = anchorRect.right - menuWidth;
  let top = anchorRect.bottom + 4;
  if (left < 8) left = 8;
  if (top + menuHeight > window.innerHeight - 8) {
    top = Math.max(8, anchorRect.top - menuHeight - 4);
  }

  return ReactDOM.createPortal(
    <div
      ref={menuRef}
      className="fixed z-50 bg-card border border-border rounded-lg shadow-lg py-1"
      style={{ left, top, width: menuWidth }}
    >
      <fieldset className="border-b border-border px-3 pb-2 pt-1.5">
        <legend className="float-left mb-1 w-full text-xs text-muted-foreground">{t("导出内容")}</legend>
        {CONTENTS.map((option) => (
          <label key={option.content} title={option.hint} className="flex w-full cursor-pointer items-center gap-2 py-1 text-sm text-foreground">
            <input
              type="radio"
              name="export-content"
              checked={content === option.content}
              onChange={() => setContent(option.content)}
            />
            {option.label}
          </label>
        ))}
      </fieldset>
      <div className="px-3 py-1.5 text-xs text-muted-foreground border-b border-border">
        {title}
      </div>
      {FORMATS.map(({ format, icon: Icon }) => (
        <button
          key={format}
          onClick={() => {
            onPick(format, content);
            onClose();
          }}
          className="w-full text-left px-3 py-2 text-sm text-foreground hover:bg-accent/50 transition-colors flex items-center gap-2"
        >
          <Icon className="w-3.5 h-3.5" />
          {FORMAT_LABEL[format]}
        </button>
      ))}
    </div>,
    document.body,
  );
}
