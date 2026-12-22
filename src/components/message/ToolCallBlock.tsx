import { useState } from "react";
import { useTranslation } from "react-i18next";
import { AlertCircle, ChevronDown, ChevronRight, Code2, Pencil } from "lucide-react";
import { describeBlock, fileName, type FileEdit, type ToolCallBlock as CallBlock } from "../../services/toolCalls";
import { DiffView } from "../chat/tool-viewers/DiffView";
import { ToolViewer } from "../chat/tool-viewers/ToolViewers";
import { useExpandAllControl } from "../common/ExpandAllContext";
import { stripAnsi } from "./utils";

export interface ToolCallResult {
  content: string;
  isError: boolean;
}

/** A tool call of any agent, shown with the viewer of the matching action. */
export function ToolCallBlock({ block, result }: { block: CallBlock; result: ToolCallResult | null }) {
  const call = describeBlock(block);
  if (call.edits) {
    return <FileEditsBlock name={call.name} input={call.input} edits={call.edits} result={result} />;
  }
  return <ToolViewer name={call.name} input={stripAnsi(call.input)} result={result} />;
}

/** Diffs computed at once; a larger patch is still complete in the raw view. */
const MAX_HUNKS = 60;
const MAX_RAW_CHARS = 15_000;

/** Several edits in one call: a Codex patch or a MultiEdit. */
function FileEditsBlock({ name, input, edits, result }: {
  name: string;
  input: string;
  edits: FileEdit[];
  result: ToolCallResult | null;
}) {
  const { t } = useTranslation();
  const { expanded, setExpanded } = useExpandAllControl(true);
  const [showRaw, setShowRaw] = useState(false);
  const total = edits.reduce((count, edit) => count + edit.hunks.length, 0);
  const files = edits.map((edit) => fileName(edit.movedTo ?? edit.path));

  const actionLabel = (edit: FileEdit) => edit.action === "add" ? t("新增文件")
    : edit.action === "delete" ? t("删除文件")
    : edit.movedTo ? t("移动并修改") : t("修改文件");

  let budget = MAX_HUNKS;
  return (
    <div className={`mb-2 mt-2 overflow-hidden rounded-md border ${result?.isError ? "border-destructive/30" : "border-border"}`}>
      <div className="flex items-center bg-muted/50 text-xs">
        <button
          type="button"
          aria-expanded={expanded}
          onClick={() => setExpanded(!expanded)}
          className="flex min-w-0 flex-1 items-center gap-2 px-3 py-2 hover:bg-muted"
        >
          <Pencil className="h-3.5 w-3.5 shrink-0" />
          <span className="font-mono font-medium">{name}</span>
          <span className="truncate text-muted-foreground">{files.slice(0, 3).join(t("、"))}{files.length > 3 ? " …" : ""}</span>
          {result?.isError && <AlertCircle className="h-3 w-3 shrink-0 text-destructive" />}
          {expanded ? <ChevronDown className="ml-auto h-3 w-3 shrink-0" /> : <ChevronRight className="ml-auto h-3 w-3 shrink-0" />}
        </button>
        <button
          type="button"
          aria-pressed={showRaw}
          onClick={() => {
            setShowRaw(!showRaw || !expanded);
            setExpanded(true);
          }}
          title={showRaw ? t("切换到预览模式") : t("查看原文")}
          aria-label={showRaw ? t("切换到预览模式") : t("查看原文")}
          className={`shrink-0 px-2 py-2 ${showRaw && expanded ? "text-info" : "text-muted-foreground hover:text-foreground"}`}
        >
          <Code2 className="h-3.5 w-3.5" />
        </button>
      </div>
      {expanded && (showRaw ? (
        <pre className="max-h-96 overflow-auto whitespace-pre-wrap break-all border-t border-border p-3 font-mono text-xs">
          {input.length > MAX_RAW_CHARS ? `${input.slice(0, MAX_RAW_CHARS)}\n${t("...（已截断）")}` : input}
        </pre>
      ) : (
        <div className="space-y-3 border-t border-border p-2">
          {edits.map((edit, index) => {
            const hunks = edit.hunks.slice(0, Math.max(0, budget));
            budget -= hunks.length;
            return (
              <div key={index} className="space-y-1">
                <div className="break-all text-xs text-muted-foreground">
                  {actionLabel(edit)} <span className="font-mono text-foreground">{edit.path}{edit.movedTo ? ` → ${edit.movedTo}` : ""}</span>
                </div>
                {hunks.map((hunk, i) => <DiffView key={i} oldString={hunk.before} newString={hunk.after} />)}
              </div>
            );
          })}
          {total > MAX_HUNKS && (
            <p className="text-xs text-muted-foreground">{t("还有 {{n}} 处修改未显示，可查看原文", { n: total - MAX_HUNKS })}</p>
          )}
        </div>
      ))}
      {expanded && result?.isError && (
        <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-all border-t border-border bg-destructive/5 p-3 font-mono text-xs text-destructive">
          {result.content.slice(0, 5000)}
        </pre>
      )}
    </div>
  );
}
