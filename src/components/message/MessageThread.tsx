import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { memo, useEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import type { DisplayMessage } from "../../types";
import { UserMessage } from "./UserMessage";
import { FindRow } from "./FindHighlight";
import { ActivityGroup, ReadingModeContext } from "./ReadingGroups";
import { readingRows, type ReadingMode } from "../../services/reading";
import type { FindSelection } from "../../services/sessionFind";
import { AssistantMessage, type ToolResultLookup } from "./AssistantMessage";
import { ToolOutputMessage } from "./ToolOutputMessage";
import { SystemNotice } from "./SystemNotice";
import { MessageFallback } from "./MessageFallback";
import { ErrorBoundary } from "../ui/ErrorBoundary";
import { useAppStore } from "../../stores/appStore";
import { Star, GitFork, Play, Loader2 } from "lucide-react";
import { api } from "../../services/api";
import { useSessionFork } from "./useSessionFork";
import { isRemoteNodeActive } from "../../services/nodeConfig";
import { getDisplayMessageId } from "../../services/messageNavigation";
import { sessionSupportsResume, sourceSupportsFork } from "../layout/sourceOptions";

declare const __IS_TAURI__: boolean;

interface MessageThreadProps {
  mode?: ReadingMode;
  readingIndex?: number;
  questionNumbers?: Map<number, number>;
  messages: DisplayMessage[];
  source: string;
  showTimestamp: boolean;
  showModel: boolean;
  sessionId?: string;
  projectId?: string;
  filePath?: string;
  sessionTitle?: string;
  projectName?: string;
  projectPath?: string;
  viewportRef?: RefObject<HTMLDivElement | null>;
  priorityMessageId?: string | null;
  find?: FindSelection | null;
  /** Why this session can't be forked; the buttons are disabled with it. */
  forkBlocked?: string | null;
  /** Absolute index of the first message in this rendered window. */
  messageOffset?: number;
}

const DEFER_RENDER_THRESHOLD = 24;
const INITIAL_RECENT_RENDER_COUNT = 18;
const DEFER_RENDER_ROOT_MARGIN = "480px 0px 480px 0px";
const PLACEHOLDER_MIN_HEIGHT = 76;
const PLACEHOLDER_MAX_HEIGHT = 320;

interface MessageNode {
  id: string;
  /** Absolute index in the session. */
  index: number;
  message: DisplayMessage;
}

function estimatePlaceholderHeight(message: DisplayMessage): number {
  const textLength = message.content.reduce((total, block) => {
    switch (block.type) {
      case "text":
        return total + block.text.length;
      case "thinking":
        return total + block.thinking.length;
      case "reasoning":
        return total + block.text.length;
      case "tool_result":
        return total + block.content.length;
      case "function_call_output":
        return total + block.output.length;
      case "tool_use":
        return total + block.input.length;
      case "function_call":
        return total + block.arguments.length;
      default:
        return total;
    }
  }, 0);

  const blockWeight = message.content.length * 18;
  const baseHeight = message.role === "assistant" ? 88 : message.role === "tool" ? 96 : 80;
  return Math.max(
    PLACEHOLDER_MIN_HEIGHT,
    Math.min(PLACEHOLDER_MAX_HEIGHT, baseHeight + Math.ceil(textLength / 140) * 24 + blockWeight)
  );
}

function getPlaceholderLabel(role: string) {
  switch (role) {
    case "user":
      return t("用户消息");
    case "assistant":
      return t("助手回复");
    case "tool":
      return t("工具输出");
    case "system":
      return t("系统提示");
    default:
      return t("消息");
  }
}

function DeferredMessagePlaceholder({ message }: { message: DisplayMessage }) {
  const { t } = useTranslation();
  const estimatedHeight = useMemo(() => estimatePlaceholderHeight(message), [message]);
  const isUser = message.role === "user";

  return (
    <div
      className={`flex ${isUser ? "justify-end" : "justify-start"}`}
      style={{ minHeight: `${estimatedHeight}px` }}
    >
      <div
        className={`w-full max-w-[85%] rounded-2xl border border-dashed border-border/70 bg-muted/25 px-4 py-3 ${
          isUser ? "bg-primary/5" : ""
        }`}
      >
        <div className="mb-2 flex items-center gap-2 text-[11px] text-muted-foreground">
          <span>{getPlaceholderLabel(message.role)}</span>
          <span className="truncate">{t("正在准备内容...")}</span>
        </div>
        <div className="space-y-2">
          <div className="h-3 rounded bg-muted/70" />
          <div className="h-3 w-11/12 rounded bg-muted/60" />
          <div className="h-3 w-8/12 rounded bg-muted/50" />
        </div>
      </div>
    </div>
  );
}

function DeferredThreadMessage({
  node,
  continuation,
  find,
  eager,
  viewportRef,
  children,
}: {
  node: MessageNode;
  continuation: boolean;
  find?: FindSelection | null;
  eager: boolean;
  viewportRef?: RefObject<HTMLDivElement | null>;
  children: () => ReactNode;
}) {
  useTranslation();
  const containerRef = useRef<HTMLDivElement>(null);
  const { index, message } = node;
  const [activated, setActivated] = useState(eager);
  const hits = find?.byMessage.get(index);
  const occurrence = find?.active.messageIndex === index ? find.occurrence : -1;
  const row = useMemo(() => hits ? { hits, occurrence } : null, [hits, occurrence]);

  useEffect(() => {
    if (eager) setActivated(true);
  }, [node.id, eager]);

  useEffect(() => {
    if (activated) {
      return;
    }

    const element = containerRef.current;
    if (!element || typeof IntersectionObserver === "undefined") {
      setActivated(true);
      return;
    }

    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting || entry.intersectionRatio > 0)) {
          setActivated(true);
          observer.disconnect();
        }
      },
      {
        root: viewportRef?.current ?? null,
        rootMargin: DEFER_RENDER_ROOT_MARGIN,
      }
    );

    observer.observe(element);
    return () => observer.disconnect();
  }, [activated, viewportRef]);

  // The boundary sits inside the row, so a broken message keeps its anchor.
  return (
    <div
      ref={containerRef}
      data-user-msg-id={message.role === "user" ? node.id : undefined}
      data-message-index={index}
      data-continuation={continuation || undefined}
    >
      <ErrorBoundary resetKey={message}
        fallback={(error, retry) => <MessageFallback content={message.content} error={error} retry={retry} />}>
        {activated || eager
          ? <FindRow.Provider value={row}>{children()}</FindRow.Provider>
          : <DeferredMessagePlaceholder message={message} />}
      </ErrorBoundary>
    </div>
  );
}

export const MessageThread = memo(function MessageThread({
  mode = "full",
  questionNumbers,
  readingIndex,
  messages,
  source,
  showTimestamp,
  showModel,
  sessionId,
  projectId,
  filePath,
  sessionTitle,
  projectName,
  projectPath,
  viewportRef,
  priorityMessageId,
  find,
  forkBlocked = null,
  messageOffset = 0,
}: MessageThreadProps) {
  const { t } = useTranslation();
  const addBookmark = useAppStore((state) => state.addBookmark);
  const removeBookmark = useAppStore((state) => state.removeBookmark);
  const isBookmarked = useAppStore((state) => state.isBookmarked);
  const bookmarks = useAppStore((state) => state.bookmarks);
  const terminalShell = useAppStore((state) => state.terminalShell);
  const { fork: handleFork, pendingMessageId: forkingMsgId, error: forkError } = useSessionFork(source, filePath);

  const handleToggleBookmark = (msg: DisplayMessage, msgId: string) => {
    if (!sessionId || !projectId || !filePath) return;
    const bookmarked = isBookmarked(sessionId, msgId);
    if (bookmarked) {
      const bm = bookmarks.find(
        (b) => b.sessionId === sessionId && b.messageId === msgId
      );
      if (bm) removeBookmark(bm.id);
    } else {
      const textContent = msg.content
        .filter((b): b is { type: "text"; text: string } => b.type === "text")
        .map((b) => b.text)
        .join(" ")
        .trim();
      const preview = textContent.slice(0, 100) + (textContent.length > 100 ? "..." : "");
      addBookmark({
        source,
        projectId,
        sessionId,
        filePath,
        messageId: msgId,
        preview,
        sessionTitle: sessionTitle || "",
        projectName: projectName || "",
      });
    }
  };

  const handleResumeFromMessage = async () => {
    if (!sessionId || !projectPath) return;
    try {
      await api.resumeSession(source, sessionId, projectPath, filePath, terminalShell);
    } catch (err) {
      console.error("Failed to resume session:", err);
    }
  };
  // View-only sources (Gemini / Antigravity) can't be forked.
  const showActionButtons = Boolean(filePath) && sourceSupportsFork(source);

  const nodes = useMemo<MessageNode[]>(
    () => messages.map((message, position) => {
      const index = messageOffset + position;
      return { id: getDisplayMessageId(message, index), index, message };
    }),
    [messages, messageOffset],
  );
  const rows = useMemo(() => readingRows(messages, mode).map(({ start, end, details, continuation }) => ({
    start, end, details, continuation,
    blocks: details ? messages.slice(start, end).flatMap((message) => message.content) : [],
  })), [messages, mode]);
  // Map each user-message id (uuid or fallback) to its 0-based ordinal so
  // UserMessage can paint a question-specific hue. Index is computed from the
  // raw `messages` order, which matches what the TOC sidebar shows, keeping
  // colors in sync across surfaces.
  const userQuestionIndexMap = useMemo(() => {
    const map = new Map<string, number>();
    let count = 0;
    for (const { id, message } of nodes) {
      if (message.role === "user") map.set(id, count++);
    }
    return map;
  }, [nodes]);
  const toolResults = useMemo<ToolResultLookup>(() => {
    const map: ToolResultLookup = new Map();
    for (const message of messages) {
      for (const block of message.content) {
        if (block.type === "tool_result" && block.tool_use_id) {
          map.set(block.tool_use_id, { content: block.content, isError: block.is_error });
        } else if (block.type === "function_call_output" && block.call_id) {
          map.set(block.call_id, { content: block.output, isError: false });
        }
      }
    }
    return map;
  }, [messages]);
  const shouldDefer = nodes.length > DEFER_RENDER_THRESHOLD;
  const eagerNodeIds = useMemo(() => {
    if (!shouldDefer) {
      return null;
    }

    const ids = new Set(
      nodes
        .slice(Math.max(0, nodes.length - INITIAL_RECENT_RENDER_COUNT))
        .map((node) => node.id),
    );
    if (priorityMessageId) {
      ids.add(priorityMessageId);
    }
    return ids;
  }, [nodes, priorityMessageId, shouldDefer]);

  const renderMessageContent = ({ id, index, message }: MessageNode, continuation: boolean) => {
    if (message.role === "user") {
      const bookmarked = sessionId ? isBookmarked(sessionId, id) : false;
      const canFork = !!message.uuid;
      const canResume = __IS_TAURI__ && !isRemoteNodeActive() && sessionSupportsResume(source, filePath) && !!sessionId && !!projectPath;
      const isForking = forkingMsgId === id;

      return (
        <div data-user-msg-id={id} className="group/bookmark flex flex-col items-stretch justify-end gap-1.5">
          <div className="min-w-0">
            <UserMessage
              message={message}
              showTimestamp={showTimestamp}
              questionIndex={questionNumbers?.get(index) ?? userQuestionIndexMap.get(id)}
            />
          </div>
          <div className="flex shrink-0 items-center justify-end gap-1">
            {showActionButtons && (
              <button
                type="button"
                onClick={() => handleFork(id)}
                disabled={forkBlocked !== null || !canFork || forkingMsgId !== null}
                className="inline-flex items-center gap-1 whitespace-nowrap rounded-md border border-border/60 bg-background/70 px-2 py-1 text-xs text-muted-foreground transition-colors hover:bg-accent hover:text-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-primary disabled:cursor-not-allowed disabled:opacity-60"
                title={forkBlocked ?? (canFork
                  ? t("保留此轮完整回复，分叉为新会话")
                  : t("当前消息缺少分叉定位信息，请刷新会话或更新应用后重试"))}
              >
                {isForking ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <GitFork className="h-3.5 w-3.5" />
                )}
                {isForking ? t("分叉中…") : t("Fork 分叉")}
              </button>
            )}
            {canResume && (
              <button
                onClick={handleResumeFromMessage}
                className="mt-1 rounded p-1 text-muted-foreground opacity-0 transition-all group-hover/bookmark:opacity-100 hover:text-primary"
                title={t("在终端中恢复此会话")}
              >
                <Play className="h-3.5 w-3.5" />
              </button>
            )}
            {sessionId && (
              <button
                onClick={() => handleToggleBookmark(message, id)}
                className={`rounded p-1 transition-all ${
                  bookmarked
                    ? "text-warning opacity-100"
                    : "text-muted-foreground opacity-0 group-hover/bookmark:opacity-100 hover:text-warning"
                }`}
                title={bookmarked ? t("取消收藏") : t("收藏此消息")}
              >
                <Star className={`h-3.5 w-3.5 ${bookmarked ? "fill-current" : ""}`} />
              </button>
            )}
          </div>
        </div>
      );
    }

    if (message.role === "tool") {
      return <ToolOutputMessage message={message} showTimestamp={showTimestamp} />;
    }

    if (message.role === "system") {
      return <SystemNotice message={message} showTimestamp={showTimestamp} />;
    }

    return (
      <AssistantMessage
        message={message}
        continuation={continuation}
        source={source}
        toolResults={toolResults}
        showTimestamp={showTimestamp}
        showModel={showModel}
      />
    );
  };

  const renderMessage = (node: MessageNode, continuation = false) => (
    <DeferredThreadMessage
      key={node.id}
      node={node}
      continuation={continuation}
      find={find}
      eager={!shouldDefer || eagerNodeIds?.has(node.id) === true || find?.active.messageIndex === node.index || readingIndex === node.index}
      viewportRef={viewportRef}
    >
      {() => renderMessageContent(node, continuation)}
    </DeferredThreadMessage>
  );

  return (
    <ReadingModeContext.Provider value={mode}>
      <div className="reading-thread mx-auto max-w-4xl space-y-4 px-4 py-4">
        {forkError && <div role="alert" className="rounded-md border border-destructive/30 bg-destructive/10 p-3 text-sm text-destructive">{t("分叉失败：")}{forkError}</div>}
        {rows.map(({ start, end, details, blocks, continuation }) => {
          if (!details) return renderMessage(nodes[start], continuation);
          const group = nodes.slice(start, end);
          const target = group.find((node) => node.index === find?.active.messageIndex);
          const reveal = target !== undefined || Boolean(priorityMessageId && group.some((node) => node.id === priorityMessageId));
          return (
            <ErrorBoundary key={`activity-${group[0].id}`} resetKey={blocks} fallback={(error, retry) => (
              <section data-reading-start={start + messageOffset} data-reading-end={end + messageOffset} className="reading-activity">
                <MessageFallback content={blocks} error={error} retry={retry} />
              </section>
            )}>
              <ActivityGroup blocks={blocks} reveal={reveal} start={start + messageOffset} end={end + messageOffset}>
                {(manual) => target && !manual ? renderMessage(target) : group.map((node) => renderMessage(node))}
              </ActivityGroup>
            </ErrorBoundary>
          );
        })}
      </div>
    </ReadingModeContext.Provider>
  );
}, (prevProps, nextProps) => (
  prevProps.messages === nextProps.messages &&
  prevProps.source === nextProps.source &&
  prevProps.showTimestamp === nextProps.showTimestamp &&
  prevProps.showModel === nextProps.showModel &&
  prevProps.sessionId === nextProps.sessionId &&
  prevProps.projectId === nextProps.projectId &&
  prevProps.filePath === nextProps.filePath &&
  prevProps.sessionTitle === nextProps.sessionTitle &&
  prevProps.projectName === nextProps.projectName &&
  prevProps.projectPath === nextProps.projectPath &&
  prevProps.priorityMessageId === nextProps.priorityMessageId &&
  prevProps.find === nextProps.find &&
  prevProps.forkBlocked === nextProps.forkBlocked &&
  prevProps.mode === nextProps.mode &&
  prevProps.readingIndex === nextProps.readingIndex &&
  prevProps.questionNumbers === nextProps.questionNumbers &&
  prevProps.messageOffset === nextProps.messageOffset
));
