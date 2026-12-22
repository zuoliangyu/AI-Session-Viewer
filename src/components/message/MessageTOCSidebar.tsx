import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { useEffect, useMemo, useRef, useState } from "react";
import { PanelLeftClose, PanelLeftOpen, Search } from "lucide-react";
import { filterByTerms } from "../../services/questionFilter";

interface TOCItem {
  id: string;
  preview: string;
  timestamp: string | null;
}

interface Props {
  items: TOCItem[];
  activeId: string | null;
  onSelect: (id: string) => void;
  disabled?: boolean;
  collapsed: boolean;
  onToggleCollapsed: (collapsed: boolean) => void;
  /** The list could not be refreshed and may be missing recent questions. */
  error?: string | null;
  onRetry?: () => void;
}

export function MessageTOCSidebar({
  items,
  activeId,
  onSelect,
  disabled = false,
  collapsed,
  onToggleCollapsed,
  error,
  onRetry,
}: Props) {
  const { t } = useTranslation();
  const listRef = useRef<HTMLDivElement>(null);
  const [filter, setFilter] = useState("");
  const visible = useMemo(
    () => filterByTerms(items.map((item, index) => ({ item, index })), filter, ({ item }) => item.preview),
    [items, filter],
  );
  const filtering = filter.trim() !== "";

  // Auto-scroll the active question into view within the TOC viewport when it changes.
  useEffect(() => {
    if (collapsed || !activeId || !listRef.current) return;
    const target = listRef.current.querySelector(`[data-toc-id="${activeId}"]`);
    if (target instanceof HTMLElement) {
      target.scrollIntoView({ block: "nearest", behavior: "smooth" });
    }
  }, [activeId, collapsed]);

  if (items.length === 0) return null;

  if (collapsed) {
    return (
      <div className="flex w-10 shrink-0 flex-col items-center rounded-lg border border-border bg-card py-2">
        <button
          type="button"
          onClick={() => onToggleCollapsed(false)}
          className="rounded-md p-1.5 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          title={t("展开提问目录（共 {{v0}} 条）", { v0: items.length })}
          aria-label={t("展开提问目录")}
        >
          <PanelLeftOpen className="h-4 w-4" />
        </button>
        <span className="mt-2 rounded-full bg-muted px-1.5 py-0.5 text-[10px] font-mono text-muted-foreground">
          {items.length}
        </span>
      </div>
    );
  }

  return (
    <div className="flex h-full w-full min-w-0 flex-col bg-card">
      <div className="flex items-center justify-between gap-2 border-b border-border px-3 py-2">
        <div className="min-w-0">
          <p className="truncate text-sm font-medium text-foreground">{t("提问目录")}</p>
          <p className="text-[11px] text-muted-foreground">{filtering
            ? t("匹配 {{n}} / {{total}} 条提问", { n: visible.length, total: items.length })
            : t("共{{v0}} 条提问", { v0: items.length })}</p>
        </div>
        <button
          type="button"
          onClick={() => onToggleCollapsed(true)}
          className="shrink-0 rounded-md p-1 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          title={t("折叠提问目录")}
          aria-label={t("折叠提问目录")}
        >
          <PanelLeftClose className="h-4 w-4" />
        </button>
      </div>
      {error && (
        <div role="alert" className="flex items-center gap-2 border-b border-border px-3 py-1.5 text-[11px] text-destructive" title={error}>
          <span className="min-w-0 flex-1">{t("提问目录刷新失败，可能缺少最新提问")}</span>
          {onRetry && <button type="button" onClick={onRetry} className="shrink-0 underline">{t("重试")}</button>}
        </div>
      )}
      <div className="border-b border-border px-2 py-1.5">
        <div className="flex items-center gap-1.5 rounded-md border border-border bg-background px-2 focus-within:border-primary">
          <Search className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
          <input
            type="search"
            value={filter}
            onChange={(event) => setFilter(event.target.value)}
            onKeyDown={(event) => {
              // Clear the filter first; the page closes the directory on the next Escape.
              if (event.key !== "Escape" || !filter) return;
              event.preventDefault();
              event.stopPropagation();
              setFilter("");
            }}
            placeholder={t("筛选提问")}
            aria-label={t("筛选提问")}
            title={t("多个词用空格分隔，全部命中才显示；只匹配提问预览，不含全文")}
            className="min-w-0 flex-1 bg-transparent py-1 text-xs outline-none"
          />
        </div>
        {filtering && <p className="px-1 pt-1 text-[10px] text-muted-foreground">{t("只匹配提问预览，搜索全文请用 Ctrl+F")}</p>}
      </div>
      <div ref={listRef} className="flex-1 overflow-y-auto px-1.5 py-2">
        {filtering && visible.length === 0 && (
          <p className="px-2 py-4 text-center text-xs text-muted-foreground">{t("没有匹配的提问")}</p>
        )}
        {visible.map(({ item, index }) => {
          const isActive = item.id === activeId;

          return (
            <button
              key={item.id}
              type="button"
              data-toc-id={item.id}
              disabled={disabled}
              onClick={() => onSelect(item.id)}
              title={item.preview}
              className={`mb-1 flex w-full items-start gap-2 rounded-md border-l-[3px] px-2 py-1.5 text-left text-sm transition-colors border-transparent ${
                isActive
                  ? "bg-accent/60 text-foreground border-primary"
                  : "text-muted-foreground hover:bg-accent hover:text-foreground"
              }`}
            >
              <span
                className={`mt-0.5 inline-flex h-5 min-w-[1.25rem] shrink-0 items-center justify-center rounded-full px-1 font-mono text-[10px] text-white bg-muted-foreground/60`}
              >
                {index + 1}
              </span>
              <span className="min-w-0 flex-1">
                <span className="line-clamp-2 break-words leading-snug">
                  {item.preview}
                </span>
                {item.timestamp && (
                  <span className="mt-0.5 block text-[10px] text-muted-foreground">
                    {item.timestamp}
                  </span>
                )}
              </span>
            </button>
          );
        })}
      </div>
    </div>
  );
}
