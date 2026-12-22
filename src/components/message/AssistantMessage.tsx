import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { memo, useMemo } from "react";
import type { DisplayMessage } from "../../types";
import { ChevronDown, ChevronRight, Brain, Copy, Check } from "lucide-react";
import { formatTime, cleanMessageText } from "./utils";
import type { ToolCallBlock as ToolCallContent } from "../../services/toolCalls";
import { ToolCallBlock } from "./ToolCallBlock";
import { ImageBlock } from "./ImageBlock";
import { MarkdownContent } from "./MarkdownContent";
import { useFindRow } from "./FindHighlight";
import { useReadingBlocks } from "./ReadingGroups";
import { useExpandAllControl } from "../common/ExpandAllContext";
import { useAppStore } from "../../stores/appStore";
import { SourceAvatar } from "../common/SourceAvatar";
import { getAssistantName } from "../../utils/sources";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";

export type ToolResultLookup = Map<string, { content: string; isError: boolean }>;

interface Props {
  message: DisplayMessage;
  continuation?: boolean;
  source: string;
  /** tool_use id → result from the following tool message, so viewers like
   *  Read can show the file they read instead of "无内容". */
  toolResults?: ToolResultLookup;
  showTimestamp: boolean;
  showModel: boolean;
}

const MARKDOWN_CLASS_NAME = "prose prose-sm max-w-none p-0 text-sm leading-relaxed [&>*:first-child]:mt-0 [&>*:last-child]:mb-0";

export const AssistantMessage = memo(function AssistantMessage({
  message,
  continuation = false,
  source,
  toolResults,
  showTimestamp,
  showModel,
}: Props) {
  const { t } = useTranslation();
  const timeZone = useAppStore((state) => state.timeZone);
  const highlight = useFindRow();
  const renderBlocks = useReadingBlocks(message.content);
  const assistantName = getAssistantName(source);
  const { copied, copy } = useCopyFeedback();
  const { expanded: messageExpanded, setExpanded: setMessageExpanded } = useExpandAllControl(true, { followGlobal: true });
  const textContent = useMemo(
    () => message.content
      .filter((block): block is { type: "text"; text: string } => block.type === "text")
      .map((block) => cleanMessageText(block.text))
      .filter(Boolean),
    [message.content]
  );
  const hasTextContent = textContent.length > 0;
  const copyText = useMemo(
    () => textContent.join("\n\n").trim(),
    [textContent]
  );
  const previewText = useMemo(() => {
    const raw = copyText.replace(/\s+/g, " ").trim();
    if (raw) {
      return raw.length > 140 ? `${raw.slice(0, 140)}…` : raw;
    }
    if (message.content.some((b) => b.type === "image")) return t("（图片）");
    const hasTool = message.content.some((b) => b.type === "tool_use" || b.type === "function_call");
    if (hasTool) return t("（工具调用）");
    const hasThinking = message.content.some((b) => b.type === "thinking" || b.type === "reasoning");
    if (hasThinking) return t("（思考过程）");
    return t("（回复内容）");
  }, [copyText, message.content, t]);

  const handleCopy = async (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    if (!copyText) return;
    await copy(copyText);
  };

  const joined = continuation && (messageExpanded || !!highlight);
  const metaContent = (
    <>
      <button
        onClick={() => setMessageExpanded(!messageExpanded)}
        className="inline-flex items-center gap-1 rounded-md px-1 py-0.5 text-muted-foreground hover:bg-accent hover:text-foreground transition-colors"
        title={messageExpanded ? t("折叠此回复") : t("展开此回复")}
      >
        {messageExpanded ? <ChevronDown className="w-3.5 h-3.5" /> : <ChevronRight className="w-3.5 h-3.5" />}
      </button>
      {!joined && <span className="text-sm font-semibold">{assistantName}</span>}
      {!joined && showModel && message.model && (
        <span className="rounded bg-muted/50 px-1.5 py-0.5 text-xs text-muted-foreground">
          {message.model}
        </span>
      )}
      {!joined && showTimestamp && message.timestamp && (
        <span className="text-[11px] text-muted-foreground">
          {formatTime(message.timestamp, timeZone)}
        </span>
      )}
    </>
  );
  const copyButton = hasTextContent ? (
    <button
      onClick={handleCopy}
      className="reply-copy ml-auto inline-flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground"
      aria-label={copied ? t("已复制") : t("复制消息")}
      title={copied ? t("已复制") : t("复制消息")}
    >
      {copied ? <Check className="h-3.5 w-3.5 text-success" /> : <Copy className="h-3.5 w-3.5" />}
    </button>
  ) : null;

  return (
    <div className={`reply-body group/assistant ${joined ? "reply-continuation" : "flex gap-3"}`}>
      {!joined && <SourceAvatar source={source} />}
      <div className="min-w-0 flex-1">
        <div className={joined ? "reply-inline-actions" : "mb-1 flex flex-wrap items-center gap-2"}
          title={joined && showTimestamp && message.timestamp ? formatTime(message.timestamp, timeZone) : undefined}>
          {metaContent}
          {copyButton}
        </div>
        {!messageExpanded && !highlight ? (
          <button
            onClick={() => setMessageExpanded(true)}
            className="block w-full rounded-md bg-muted/30 px-3 py-2 text-left text-sm text-foreground/85 hover:bg-muted/60 transition-colors"
            title={t("展开此回复")}
          >
            <span className="line-clamp-2">{previewText}</span>
          </button>
        ) : renderBlocks((block, i) => {
          const match = highlight?.(block, i);
          if (match) return match;
          if (block.type === "text") {
            const cleaned = cleanMessageText(block.text);
            if (!cleaned) return null;
            return (
              <MarkdownContent
                key={i}
                content={cleaned}
                className={MARKDOWN_CLASS_NAME}
              />
            );
          }
          if (block.type === "thinking") {
            return <ThinkingBlock key={i} thinking={block.thinking} />;
          }
          if (block.type === "reasoning") {
            return <ReasoningBlock key={i} text={block.text} />;
          }
          if (block.type === "tool_use" || block.type === "function_call") {
            return (
              <ToolCallBlock
                key={i}
                block={block}
                result={toolResults?.get(callIdOf(block)) ?? null}
              />
            );
          }
          if (block.type === "image") {
            return <ImageBlock key={`${i}-${block.image_ref}`} block={block} />;
          }
          return null;
        })}
      </div>
    </div>
  );
}, (prevProps, nextProps) => (
  prevProps.message === nextProps.message &&
  prevProps.continuation === nextProps.continuation &&
  prevProps.source === nextProps.source &&
  sameToolResults(nextProps.message, prevProps.toolResults, nextProps.toolResults) &&
  prevProps.showTimestamp === nextProps.showTimestamp &&
  prevProps.showModel === nextProps.showModel
));

function callIdOf(block: ToolCallContent): string {
  return block.type === "tool_use" ? block.id : block.call_id;
}

// The lookup is rebuilt with every loaded page; only results of this
// message's own calls matter.
function sameToolResults(message: DisplayMessage, previous?: ToolResultLookup, next?: ToolResultLookup): boolean {
  return previous === next || message.content.every((block) => {
    if (block.type !== "tool_use" && block.type !== "function_call") return true;
    const before = previous?.get(callIdOf(block));
    const after = next?.get(callIdOf(block));
    return before?.content === after?.content && before?.isError === after?.isError;
  });
}

function ThinkingBlock({ thinking }: { thinking: string }) {
  const { t } = useTranslation();
  const { expanded, setExpanded } = useExpandAllControl(false);

  return (
    <div className="mt-2 mb-2">
      <button
        onClick={() => setExpanded(!expanded)}
        className="flex items-center gap-1.5 text-xs text-muted-foreground hover:text-foreground transition-colors"
      >
        <Brain className="w-3.5 h-3.5 shrink-0" />
        {t("思考过程")}{expanded ? (
          <ChevronDown className="w-3 h-3" />
        ) : (
          <ChevronRight className="w-3 h-3" />
        )}
      </button>
      {expanded && (
        <div className="mt-1 whitespace-pre-wrap border-l-2 border-muted pl-5 text-xs text-muted-foreground">
          {thinking}
        </div>
      )}
    </div>
  );
}

function ReasoningBlock({ text }: { text: string }) {
  const { t } = useTranslation();
  const { expanded, setExpanded } = useExpandAllControl(true);

  return (
    <div className="mt-2 mb-2">
      <button
        onClick={() => setExpanded(!expanded)}
        className="flex items-center gap-1.5 text-xs text-muted-foreground hover:text-foreground transition-colors"
      >
        <Brain className="w-3.5 h-3.5 shrink-0" />
        {t("推理过程")}{expanded ? (
          <ChevronDown className="w-3 h-3" />
        ) : (
          <ChevronRight className="w-3 h-3" />
        )}
      </button>
      {expanded && (
        <div className="mt-1 whitespace-pre-wrap border-l-2 border-muted pl-5 text-xs text-muted-foreground">
          {text}
        </div>
      )}
    </div>
  );
}
