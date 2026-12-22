import { createContext, useContext, useMemo, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { ChevronRight, AlertCircle } from "lucide-react";
import type { DisplayContentBlock } from "../../types";
import { summarize, type ReadingMode } from "../../services/reading";
import { summarizeActivity } from "../../services/toolCalls";
import { useExpandAllControl } from "../common/ExpandAllContext";
import { FindRow } from "./FindHighlight";

export const ReadingModeContext = createContext<ReadingMode>("full");

const MAX_FILE_NAMES = 2;

/** What the calls did, e.g. "Read a.ts, b.ts and more · 3 searches". */
function useActivityLabels(blocks: DisplayContentBlock[]): string[] {
  const { t } = useTranslation();
  return useMemo(() => {
    const { read, edited, commands, searches, web, other } = summarizeActivity(blocks);
    const names = (files: string[]) => files.slice(0, MAX_FILE_NAMES).join(t("、"));
    const labels: string[] = [];
    if (read.length > MAX_FILE_NAMES) labels.push(t("读取 {{files}} 等 {{n}} 个文件", { files: names(read), n: read.length }));
    else if (read.length) labels.push(t("读取 {{files}}", { files: names(read) }));
    if (edited.length > MAX_FILE_NAMES) labels.push(t("修改 {{files}} 等 {{n}} 个文件", { files: names(edited), n: edited.length }));
    else if (edited.length) labels.push(t("修改 {{files}}", { files: names(edited) }));
    if (commands) labels.push(t("执行命令 {{n}} 次", { n: commands }));
    if (searches) labels.push(t("搜索 {{n}} 次", { n: searches }));
    if (web) labels.push(t("访问网页 {{n}} 次", { n: web }));
    if (other) labels.push(labels.length ? t("其他工具 {{n}} 次", { n: other }) : t("{{n}} 次工具调用", { n: other }));
    return labels;
  }, [blocks, t]);
}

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
  const activity = useActivityLabels(blocks);
  if (mode === "simple" && !errors && !reveal) return null;
  const open = expanded || reveal;
  const labels = [
    ...activity,
    ...(thoughts > 0 ? [t("{{n}} 段思考", { n: thoughts })] : []),
    // Outputs belong to the calls named above; only orphaned ones need a count.
    ...(outputs > 0 && !calls ? [t("{{n}} 条输出", { n: outputs })] : []),
  ];
  return (
    <section data-reading-start={start} data-reading-end={end} className="reading-activity">
      <button type="button" aria-expanded={open} disabled={reveal}
        className="flex max-w-full flex-wrap items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs text-muted-foreground hover:bg-muted"
        onClick={() => setExpanded(!expanded)}>
        <ChevronRight className={`h-3.5 w-3.5 shrink-0 ${open ? "rotate-90" : ""}`} />
        <span className="min-w-0 break-words [overflow-wrap:anywhere]">{labels.join(" · ")}</span>
        {errors > 0 && <span className="inline-flex items-center gap-1 text-destructive">
          <AlertCircle className="h-3.5 w-3.5" />{t("{{n}} 个错误", { n: errors })}
        </span>}
      </button>
      {open && <div className="my-2 space-y-3 border-l border-border pl-3">{children(expanded)}</div>}
    </section>
  );
}

// Text and images are the reply itself; everything between them is activity.
const isContent = (block: DisplayContentBlock) => block.type === "text" || block.type === "image";

// A provider may interleave prose and tool blocks in the same reply.
export function useReadingBlocks(blocks: DisplayContentBlock[]) {
  const mode = useContext(ReadingModeContext);
  const row = useContext(FindRow);
  return (render: (block: DisplayContentBlock, index: number) => ReactNode) => {
    if (mode === "full" || !blocks.some(isContent) || blocks.every(isContent)) return blocks.map(render);
    const parts: ReactNode[] = [];
    for (let i = 0; i < blocks.length;) {
      if (isContent(blocks[i])) {
        parts.push(render(blocks[i], i));
        i++;
        continue;
      }
      const start = i;
      while (i < blocks.length && !isContent(blocks[i])) i++;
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
