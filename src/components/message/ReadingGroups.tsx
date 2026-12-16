import { createContext, useContext, useMemo, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { ChevronRight, AlertCircle } from "lucide-react";
import type { DisplayContentBlock } from "../../types";
import { summarize, type ReadingMode } from "../../services/reading";
import { useExpandAllControl } from "../common/ExpandAllContext";
import { FindRow } from "./FindHighlight";

export const ReadingModeContext = createContext<ReadingMode>("full");

export function ActivityGroup({ blocks, reveal, start, end, children }: {
  blocks: DisplayContentBlock[];
  reveal: boolean;
  start?: number;
  end?: number;
  children: (manual: boolean) => ReactNode;
}) {
  const { t } = useTranslation();
  const mode = useContext(ReadingModeContext);
  const { expanded, setExpanded } = useExpandAllControl(false);
  const { calls, thoughts, outputs, errors } = useMemo(() => summarize(blocks), [blocks]);
  if (mode === "simple" && !errors && !reveal) return null;
  const open = expanded || reveal;
  return (
    <section data-reading-start={start} data-reading-end={end} className="reading-activity">
      <button type="button" aria-expanded={open} disabled={reveal}
        className="flex max-w-full flex-wrap items-center gap-2 rounded-md px-2 py-1.5 text-xs text-muted-foreground hover:bg-muted"
        onClick={() => setExpanded(!expanded)}>
        <ChevronRight className={`h-3.5 w-3.5 ${open ? "rotate-90" : ""}`} />
        {calls > 0 && <span>{t("{{n}} 次工具调用", { n: calls })}</span>}
        {thoughts > 0 && <span>{t("{{n}} 段思考", { n: thoughts })}</span>}
        {outputs > 0 && <span>{t("{{n}} 条输出", { n: outputs })}</span>}
        {errors > 0 && <span className="inline-flex items-center gap-1 text-destructive">
          <AlertCircle className="h-3.5 w-3.5" />{t("{{n}} 个错误", { n: errors })}
        </span>}
      </button>
      {open && <div className="my-2 space-y-3 border-l border-border pl-3">{children(expanded)}</div>}
    </section>
  );
}

// A provider may interleave prose and tool blocks in the same reply.
export function useReadingBlocks(blocks: DisplayContentBlock[]) {
  const mode = useContext(ReadingModeContext);
  const row = useContext(FindRow);
  return (render: (block: DisplayContentBlock, index: number) => ReactNode) => {
    if (mode === "full" || !blocks.some((b) => b.type === "text") || blocks.every((b) => b.type === "text")) return blocks.map(render);
    const parts: ReactNode[] = [];
    for (let i = 0; i < blocks.length;) {
      if (blocks[i].type === "text") {
        parts.push(render(blocks[i], i));
        i++;
        continue;
      }
      const start = i;
      while (i < blocks.length && blocks[i].type !== "text") i++;
      const run = blocks.slice(start, i);
      const reveal = run.some((_, j) => {
        const hit = row?.hits.get(start + j);
        return row && hit && row.occurrence >= hit.first && row.occurrence < hit.first + hit.count;
      });
      parts.push(<ActivityGroup key={start} blocks={run} reveal={reveal}>
        {() => run.map((block, j) => render(block, start + j))}
      </ActivityGroup>);
    }
    return parts;
  };
}
