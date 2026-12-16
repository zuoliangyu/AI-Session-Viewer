import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { memo, useMemo, useState } from "react";
import type { DisplayMessage } from "../../types";
import { Terminal, ChevronDown, ChevronRight, Code, FileText, Copy, Check } from "lucide-react";
import { formatTime, stripAnsi } from "./utils";
import { MarkdownContent } from "./MarkdownContent";
import { useFindRow } from "./FindHighlight";
import { useExpandAllControl } from "../common/ExpandAllContext";
import { useAppStore } from "../../stores/appStore";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";

interface Props {
  message: DisplayMessage;
  showTimestamp: boolean;
  layout?: "default" | "thread";
}

const COLLAPSE_THRESHOLD = 400;

/* ── 单个输出块 ──────────────────────────────────────── */

function OutputBlock({
  content,
  isError = false,
  compact = false,
}: {
  content: string;
  isError?: boolean;
  compact?: boolean;
}) {
  const { t } = useTranslation();
  const isLong = content.length > COLLAPSE_THRESHOLD;
  const { expanded, setExpanded } = useExpandAllControl(!isLong);
  const [viewMode, setViewMode] = useState<"source" | "md">("source");
  const { copied, copy } = useCopyFeedback();
  const displayContent = useMemo(
    () => (content.length > 10000 ? content.slice(0, 10000) + "\n... (truncated)" : content),
    [content]
  );
  const markdownContent = useMemo(
    () => (content.length > 10000 ? content.slice(0, 10000) + "\n\n... (truncated)" : content),
    [content]
  );

  const handleCopy = async (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    if (!content) return;
    // Copy the full unstripped content to avoid silently dropping lines.
    await copy(content);
  };

  return (
    <div className={`mt-1 border rounded-md overflow-hidden ${
      isError ? "border-destructive/30" : "border-border"
    }`}>
      {/* 标题栏 */}
      <div className={`flex items-center gap-1 ${compact ? "px-1.5" : "px-2"} py-1 text-xs ${
        isError ? "bg-destructive/5" : "bg-muted/30"
      }`}>
        {/* 折叠/展开主区域 */}
        <button
          onClick={() => setExpanded(!expanded)}
          className="flex items-center gap-1.5 flex-1 min-w-0 text-left"
        >
          {expanded ? (
            <ChevronDown className="w-3 h-3 shrink-0 text-muted-foreground" />
          ) : (
            <ChevronRight className="w-3 h-3 shrink-0 text-muted-foreground" />
          )}
          {!expanded && (
            <span className="text-muted-foreground truncate">
              {content.length} {t("字符")}</span>
          )}
        </button>

        {/* </> / MD 切换 */}
        <div className="flex shrink-0 rounded overflow-hidden border border-border/50">
          <button
            onClick={() => setViewMode("source")}
            className={`flex items-center gap-1 px-1.5 py-0.5 transition-colors ${
              viewMode === "source"
                ? "bg-muted text-foreground"
                : "text-muted-foreground hover:text-foreground"
            }`}
            title={t("源码")}
          >
            <Code className="w-3 h-3" />
            <span className="text-[10px]">&lt;/&gt;</span>
          </button>
          <button
            onClick={() => setViewMode("md")}
            className={`flex items-center gap-1 px-1.5 py-0.5 transition-colors ${
              viewMode === "md"
                ? "bg-muted text-foreground"
                : "text-muted-foreground hover:text-foreground"
            }`}
            title={t("Markdown 渲染")}
          >
            <FileText className="w-3 h-3" />
            <span className="text-[10px]">MD</span>
          </button>
        </div>

        {/* 复制按钮 */}
        <button
          onClick={handleCopy}
          className="ml-1 inline-flex shrink-0 items-center gap-1 rounded border border-border/50 px-1.5 py-0.5 text-[10px] text-muted-foreground hover:text-foreground hover:bg-accent transition-colors"
          title={t("复制全部内容")}
        >
          {copied ? (
            <>
              <Check className="w-3 h-3 text-success" />
              {t("已复制")}</>
          ) : (
            <>
              <Copy className="w-3 h-3" />
              {t("复制")}</>
          )}
        </button>
      </div>

      {/* 内容区 */}
      {expanded && (
        <div className="border-t border-border">
          {viewMode === "md" ? (
            <div className={`max-h-80 overflow-y-auto ${compact ? "px-2 py-2" : ""}`}>
              <MarkdownContent content={markdownContent} />
            </div>
          ) : (
            <pre
              className={`${compact ? "px-2" : "px-3"} py-2 text-xs font-mono whitespace-pre-wrap break-all
                max-h-80 overflow-y-auto ${
                isError
                  ? "text-destructive bg-destructive/5"
                  : "text-muted-foreground"
              }`}
            >
              {displayContent}
            </pre>
          )}
        </div>
      )}
    </div>
  );
}

/* ── ToolOutputMessage ───────────────────────────────── */

const MemoizedOutputBlock = memo(OutputBlock, (prevProps, nextProps) => (
  prevProps.content === nextProps.content &&
  prevProps.isError === nextProps.isError &&
  prevProps.compact === nextProps.compact
));

export const ToolOutputMessage = memo(function ToolOutputMessage({
  message,
  showTimestamp,
  layout = "default",
}: Props) {
  useTranslation();
  const timeZone = useAppStore((state) => state.timeZone);
  const highlight = useFindRow();
  const isThreadLayout = layout === "thread";

  return (
    <div className={isThreadLayout ? "w-full" : "flex ml-10 gap-3"}>
      <div className="flex-1 min-w-0">
        {/* 标题行 */}
        <div className={`mb-1 flex items-center ${isThreadLayout ? "gap-1.5" : "gap-2"}`}>
          {!isThreadLayout && <Terminal className="w-3 h-3 text-muted-foreground" />}
          <span className="text-xs font-medium text-muted-foreground">{t("工具输出")}</span>
          {showTimestamp && message.timestamp && (
            <span className="text-xs text-muted-foreground">
              {formatTime(message.timestamp, timeZone)}
            </span>
          )}
        </div>

        {/* 输出块 */}
        {message.content.map((block, i) => {
          const match = highlight?.(block, i);
          if (match) return match;
          if (block.type === "function_call_output") {
            const output = stripAnsi(block.output);
            return <MemoizedOutputBlock key={i} content={output} compact={isThreadLayout} />;
          }
          if (block.type === "tool_result") {
            const cleaned = stripAnsi(block.content);
            return <MemoizedOutputBlock key={i} content={cleaned} isError={block.is_error} compact={isThreadLayout} />;
          }
          return null;
        })}
      </div>
    </div>
  );
}, (prevProps, nextProps) => (
  prevProps.message === nextProps.message &&
  prevProps.showTimestamp === nextProps.showTimestamp &&
  prevProps.layout === nextProps.layout
));
