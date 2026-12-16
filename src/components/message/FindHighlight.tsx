import { createContext, memo, useContext, useMemo, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import type { DisplayContentBlock } from "../../types";
import { MarkdownContent } from "./MarkdownContent";
import { blockSource, createExcerpt, type BlockHit } from "../../services/sessionFind";

interface RowHighlights {
  hits: Map<number, BlockHit>;
  occurrence: number;
}

export const FindRow = createContext<RowHighlights | null>(null);

export function useFindRow() {
  const row = useContext(FindRow);
  if (!row) return null;
  return (block: DisplayContentBlock, index: number) => {
    const hit = row.hits.get(index);
    if (!hit) return null;
    const relative = row.occurrence - hit.first;
    return <Highlight key={index} block={block} hit={hit}
      selected={relative >= 0 && relative < hit.count ? relative : -1} />;
  };
}

// Use the exact source for hits, including hidden Markdown, collapsed tools
// and output beyond the normal truncation limit.
const Highlight = memo(function Highlight({ block, hit, selected }: {
  block: DisplayContentBlock;
  hit: BlockHit;
  selected: number;
}) {
  const { t } = useTranslation();
  const source = useMemo(() => blockSource(block), [block]);
  const excerpt = useMemo(() => createExcerpt(source, hit.query), [source, hit.query]);
  const { start, end, offsets, active } = excerpt(selected);
  if (block.type === "text" && start === 0 && end === source.length) {
    return <MarkdownContent content={source} className="prose prose-sm max-w-none"
      marks={{ offsets, active, length: hit.query.length }} />;
  }
  const parts: ReactNode[] = [];
  let cursor = start;
  for (const at of offsets) {
    parts.push(source.slice(cursor, at));
    cursor = at + hit.query.length;
    parts.push(
      <mark key={at} data-find-active={at === active ? "true" : undefined}
        className={at === active
          ? "rounded-sm bg-orange-400 text-black ring-2 ring-orange-600"
          : "rounded-sm bg-yellow-200 text-black"}>
        {source.slice(at, cursor)}
      </mark>,
    );
  }
  const label = block.type === "text" ? null
    : block.type === "thinking" || block.type === "reasoning" ? t("思考过程")
    : block.type === "function_call" || block.type === "tool_use" ? t("（工具调用）")
    : t("工具输出");
  return (
    <div className={label ? "my-1 rounded-md border border-border bg-muted/30 p-2 text-xs" : "find-source"}>
      {label && <div className="mb-1 text-muted-foreground">{label}</div>}
      <div className="whitespace-pre-wrap break-words [overflow-wrap:anywhere]">
        {start > 0 && "…"}{parts}{source.slice(cursor, end)}{end < source.length && "…"}
      </div>
    </div>
  );
});
