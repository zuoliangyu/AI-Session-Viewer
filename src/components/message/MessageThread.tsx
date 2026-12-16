import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { memo, useEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from "react";
import type { DisplayMessage } from "../../types";
import { UserMessage } from "./UserMessage";
import { FindRow } from "./FindHighlight";
import { ActivityGroup, ReadingModeContext } from "./ReadingGroups";
import { readingRows, type ReadingMode } from "../../services/reading";
import type { FindSelection } from "../../services/sessionFind";
import { AssistantMessage, type ToolResultLookup } from "./AssistantMessage";
import { ToolOutputMessage } from "./ToolOutputMessage";
import { useAppStore } from "../../stores/appStore";
import { Star, GitFork, Play, Loader2, ChevronDown, ChevronRight } from "lucide-react";
import { api } from "../../services/api";
import { useExpandAllControl } from "../common/ExpandAllContext";
import { getUserMessageId, type ThreadDisplayNode } from "./threading";
import { useSessionFork } from "./useSessionFork";
import { isRemoteNodeActive } from "../../services/nodeConfig";
import { getDisplayMessageId } from "../../services/messageNavigation";
import { sessionSupportsResume, sourceSupportsFork } from "../layout/sourceOptions";
import { getAssistantName } from "../../utils/sources";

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
  /** Absolute index of the first message in this rendered window. */
  messageOffset?: number;
}

const DEFER_RENDER_THRESHOLD = 24;
const INITIAL_RECENT_RENDER_COUNT = 18;
const DEFER_RENDER_ROOT_MARGIN = "480px 0px 480px 0px";
const PLACEHOLDER_MIN_HEIGHT = 76;
const PLACEHOLDER_MAX_HEIGHT = 320;

interface ThreadFoldControl {
  hasChildren: boolean;
  expanded: boolean;
  setExpanded: (next: boolean) => void;
  childrenCount: number;
}

function flattenThreadNodes(nodes: ThreadDisplayNode[]): ThreadDisplayNode[] {
  const flat: ThreadDisplayNode[] = [];

  const visit = (list: ThreadDisplayNode[]) => {
    list.forEach((node) => {
      flat.push(node);
      if (node.children.length > 0) {
        visit(node.children);
      }
    });
  };

  visit(nodes);
  return flat;
}

function estimatePlaceholderHeight(node: ThreadDisplayNode): number {
  const textLength = node.message.content.reduce((total, block) => {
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

  const blockWeight = node.message.content.length * 18;
  const baseHeight = node.message.role === "assistant" ? 88 : node.message.role === "tool" ? 96 : 80;
  return Math.max(
    PLACEHOLDER_MIN_HEIGHT,
    Math.min(PLACEHOLDER_MAX_HEIGHT, baseHeight + Math.ceil(textLength / 140) * 24 + blockWeight)
  );
}

function getPlaceholderLabel(node: ThreadDisplayNode) {
  switch (node.message.role) {
    case "user":
      return t("用户消息");
    case "assistant":
      return t("助手回复");
    case "tool":
      return t("工具输出");
    default:
      return t("消息");
  }
}

function DeferredMessagePlaceholder({
  node,
  estimatedHeight,
  isThreaded,
}: {
  node: ThreadDisplayNode;
  estimatedHeight: number;
  isThreaded: boolean;
}) {
  const { t } = useTranslation();
  const isUser = node.message.role === "user" && !isThreaded;

  return (
    <div
      className={`flex ${isUser ? "justify-end" : "justify-start"}`}
      style={{ minHeight: `${estimatedHeight}px` }}
    >
      <div
        className={`w-full rounded-2xl border border-dashed border-border/70 bg-muted/25 px-4 py-3 ${
          !isThreaded ? "max-w-[85%]" : ""
        } ${
          isUser ? "bg-primary/5" : ""
        }`}
      >
        <div className="mb-2 flex items-center gap-2 text-[11px] text-muted-foreground">
          <span>{getPlaceholderLabel(node)}</span>
          <span className="truncate">{node.threadTitle || t("正在准备内容...")}</span>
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
  renderContent,
  isThreaded,
  messageOffset,
}: {
  node: ThreadDisplayNode;
  continuation: boolean;
  find?: FindSelection | null;
  eager: boolean;
  viewportRef?: RefObject<HTMLDivElement | null>;
  renderContent: () => ReactNode;
  isThreaded: boolean;
  messageOffset: number;
}) {
  useTranslation();
  const containerRef = useRef<HTMLDivElement>(null);
  const userMessageId =
    node.message.role === "user"
      ? getUserMessageId(node.message, messageOffset + node.originalIndex)
      : undefined;
  const estimatedHeight = useMemo(() => estimatePlaceholderHeight(node), [node]);
  const [activated, setActivated] = useState(eager);
  const index = messageOffset + node.originalIndex;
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

  return (
    <div
      ref={containerRef}
      data-user-msg-id={userMessageId}
      data-message-index={messageOffset + node.originalIndex}
      data-continuation={continuation || undefined}
    >
      {activated || eager
        ? <FindRow.Provider value={row}>{renderContent()}</FindRow.Provider>
        : <DeferredMessagePlaceholder node={node} estimatedHeight={estimatedHeight} isThreaded={isThreaded} />}
    </div>
  );
}

function getThreadLineText(node: ThreadDisplayNode, source: string): string {
  const title = node.threadTitle.trim();

  if (node.message.role === "assistant") {
    const assistantName = getAssistantName(source);
    return title ? `${assistantName} · ${title}` : assistantName;
  }

  if (node.message.role === "user") {
    return title || t("（用户问题）");
  }

  return title || t("工具输出");
}

function getThreadLineTone(node: ThreadDisplayNode) {
  switch (node.message.role) {
    case "assistant":
      return {
        label: "text-foreground",
        meta: "text-info",
      };
    case "user":
      return {
        label: "text-foreground",
        meta: "text-success",
      };
    default:
      return {
        label: "text-muted-foreground",
        meta: "text-muted-foreground",
      };
  }
}

function ThreadBranch({
  node,
  renderMessage,
  source,
}: {
  node: ThreadDisplayNode;
  renderMessage: (node: ThreadDisplayNode, threadFold?: ThreadFoldControl) => ReactNode;
  source: string;
}) {
  const { t } = useTranslation();
  const hasChildren = node.children.length > 0;
  const { expanded, setExpanded } = useExpandAllControl(true);
  const lineText = getThreadLineText(node, source);
  const tone = getThreadLineTone(node);
  const collapsedText = lineText.trim() || t("当前分支");

  // For user nodes the bubble itself owns the unified fold control
  // (collapsing the bubble + all of its replies together), so we hide
  // the duplicate fold button that ThreadBranch would otherwise render.
  const isUserNode = node.message.role === "user";
  const showOwnFoldButton = hasChildren && !isUserNode;
  const threadFold: ThreadFoldControl | undefined = hasChildren
    ? { hasChildren, expanded, setExpanded, childrenCount: node.children.length }
    : undefined;

  return (
    <div className="min-w-0">
      <div className="relative min-w-0 rounded-md text-left">
        {showOwnFoldButton && (
          <button
            onClick={() => setExpanded(!expanded)}
            className={`absolute right-full top-0 mr-1 rounded-full border p-0.5 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground ${
              expanded ? "border-border/80 bg-background" : "border-border/60 bg-muted/40"
            }`}
            title={expanded ? t("折叠 {{v0}}", { v0: collapsedText }) : t("展开 {{v0}}", { v0: collapsedText })}
          >
            {expanded ? (
              <ChevronDown className="h-3.5 w-3.5" />
            ) : (
              <ChevronRight className="h-3.5 w-3.5" />
            )}
          </button>
        )}

        <div className="min-w-0">
          {!isUserNode && (
            <div className="flex min-w-0 items-center gap-2 py-0.5 text-left">
              <span
                className={`min-w-0 truncate text-[13px] leading-5 ${tone.label}`}
                title={lineText}
              >
                {lineText}
              </span>
              {hasChildren && (
                <span className={`shrink-0 text-[11px] ${tone.meta}`}>
                  {node.children.length} {t("条回复")}</span>
              )}
            </div>
          )}

          <div className={isUserNode ? "min-w-0" : "mt-2 min-w-0"}>{renderMessage(node, threadFold)}</div>

          {hasChildren && expanded && (
            <div className="mt-4 space-y-4">
              {node.children.map((child) => (
                <ThreadBranch
                  key={child.id}
                  node={child}
                  renderMessage={renderMessage}
                  source={source}
                />
              ))}
            </div>
          )}

          {hasChildren && !expanded && !isUserNode && (
            <div className="mt-2 text-xs text-muted-foreground">
              {t("已折叠")}{collapsedText}（{node.children.length} {t("条后续消息）")}</div>
          )}
        </div>
      </div>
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
  messageOffset = 0,
}: MessageThreadProps) {
  const { t } = useTranslation();
  const addBookmark = useAppStore((state) => state.addBookmark);
  const removeBookmark = useAppStore((state) => state.removeBookmark);
  const isBookmarked = useAppStore((state) => state.isBookmarked);
  const bookmarks = useAppStore((state) => state.bookmarks);
  const terminalShell = useAppStore((state) => state.terminalShell);
  const { fork: handleFork, pendingMessageId: forkingMsgId, error: forkError } = useSessionFork(source, filePath);
  const [assistantContextMenu, setAssistantContextMenu] = useState<{
    x: number;
    y: number;
    userMsgId: string;
  } | null>(null);

  useEffect(() => {
    if (!assistantContextMenu) return;

    const closeMenu = () => setAssistantContextMenu(null);
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setAssistantContextMenu(null);
      }
    };

    window.addEventListener("click", closeMenu);
    window.addEventListener("resize", closeMenu);
    window.addEventListener("scroll", closeMenu, true);
    window.addEventListener("keydown", closeOnEscape);

    return () => {
      window.removeEventListener("click", closeMenu);
      window.removeEventListener("resize", closeMenu);
      window.removeEventListener("scroll", closeMenu, true);
      window.removeEventListener("keydown", closeOnEscape);
    };
  }, [assistantContextMenu]);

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

  const handleAssistantContextMenu = (
    event: MouseEvent<HTMLDivElement>,
    node: ThreadDisplayNode
  ) => {
    if (!showActionButtons || !node.forkUserMessageId) {
      return;
    }

    event.preventDefault();
    setAssistantContextMenu({
      x: event.clientX,
      y: event.clientY,
      userMsgId: node.forkUserMessageId,
    });
  };

  const handleAssistantFork = async () => {
    if (!assistantContextMenu) {
      return;
    }

    setAssistantContextMenu(null);
    await handleFork(assistantContextMenu.userMsgId);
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

  const roots = useMemo<ThreadDisplayNode[]>(
    () =>
      messages.map((message, originalIndex) => ({
        id: getDisplayMessageId(message, messageOffset + originalIndex),
        originalIndex,
        message,
        children: [],
        sectionPath: [],
        sectionLabel: "",
        threadTitle: "",
        threadAnchor: null,
        mentionAnchors: [],
        parentSource: null,
        forkUserMessageId: null,
      })),
    [messages, messageOffset],
  );
  const isThreaded = false;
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
    let i = 0;
    messages.forEach((msg, idx) => {
      if (msg.role !== "user") return;
      map.set(getUserMessageId(msg, messageOffset + idx), i);
      i += 1;
    });
    return map;
  }, [messages, messageOffset]);
  const flatNodes = useMemo(() => flattenThreadNodes(roots), [roots]);
  const toolResults = useMemo<ToolResultLookup>(() => {
    const map: ToolResultLookup = new Map();
    for (const message of messages) {
      for (const block of message.content) {
        if (block.type === "tool_result" && block.tool_use_id) {
          map.set(block.tool_use_id, { content: block.content, isError: block.is_error });
        }
      }
    }
    return map;
  }, [messages]);
  const shouldDefer = flatNodes.length > DEFER_RENDER_THRESHOLD;
  const eagerNodeIds = useMemo(() => {
    if (!shouldDefer) {
      return null;
    }

    const ids = new Set(
      flatNodes
        .slice(Math.max(0, flatNodes.length - INITIAL_RECENT_RENDER_COUNT))
        .map((node) => node.id),
    );
    if (priorityMessageId) {
      ids.add(priorityMessageId);
    }
    return ids;
  }, [flatNodes, priorityMessageId, shouldDefer]);

  const renderMessageContent = (node: ThreadDisplayNode, threadFold?: ThreadFoldControl, continuation = false) => {
    const msg = node.message;
    const messageLayout = isThreaded ? "thread" : "default";

    if (msg.role === "user") {
      const msgId = getUserMessageId(msg, messageOffset + node.originalIndex);
      const bookmarked = sessionId ? isBookmarked(sessionId, msgId) : false;
      const canFork = !!msg.uuid;
      const canResume = __IS_TAURI__ && !isRemoteNodeActive() && sessionSupportsResume(source, filePath) && !!sessionId && !!projectPath;
      const isForking = forkingMsgId === msgId;

      return (
        <div
          key={msgId}
          data-user-msg-id={msgId}
          className={`group/bookmark flex flex-col items-stretch gap-1.5 ${isThreaded ? "w-full justify-start" : "justify-end"}`}
        >
          <div className={`min-w-0 ${isThreaded ? "flex-1" : ""}`}>
            <UserMessage
              message={msg}
              showTimestamp={showTimestamp}
              layout={messageLayout}
              questionIndex={questionNumbers?.get(messageOffset + node.originalIndex) ?? userQuestionIndexMap.get(msgId)}
              threadHint={
                node.parentSource === "mention" && node.mentionAnchors[0]
                  ? t("通过 {{v0}} 挂到该回复", { v0: node.mentionAnchors[0] })
                  : null
              }
              replyCount={threadFold?.childrenCount ?? 0}
              repliesExpanded={threadFold?.expanded}
              onToggleReplies={threadFold?.setExpanded}
            />
          </div>
          <div className="flex shrink-0 items-center justify-end gap-1">
            {showActionButtons && (
              <button
                type="button"
                onClick={() => handleFork(msgId)}
                disabled={!canFork || forkingMsgId !== null}
                className="inline-flex items-center gap-1 whitespace-nowrap rounded-md border border-border/60 bg-background/70 px-2 py-1 text-xs text-muted-foreground transition-colors hover:bg-accent hover:text-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-primary disabled:cursor-not-allowed disabled:opacity-60"
                title={canFork
                  ? t("保留此轮完整回复，分叉为新会话")
                  : t("当前消息缺少分叉定位信息，请刷新会话或更新应用后重试")}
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
                onClick={() => handleToggleBookmark(msg, msgId)}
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

    if (msg.role === "tool") {
      return (
        <div key={node.id}>
          <ToolOutputMessage message={msg} showTimestamp={showTimestamp} layout={messageLayout} />
        </div>
      );
    }

    return (
      <div key={node.id}>
        <div onContextMenu={(event) => handleAssistantContextMenu(event, node)}>
          <AssistantMessage
            message={msg}
            continuation={continuation}
            source={source}
            toolResults={toolResults}
            showTimestamp={showTimestamp}
            showModel={showModel}
            layout={messageLayout}
            threadAnchor={node.threadAnchor}
            threadHint={showActionButtons && node.forkUserMessageId ? t("右击可从此回复分叉") : null}
          />
        </div>
      </div>
    );
  };

  const renderMessage = (node: ThreadDisplayNode, threadFold?: ThreadFoldControl, continuation = false) => (
    <DeferredThreadMessage
      key={node.id}
      node={node}
      continuation={continuation}
      find={find}
      eager={!shouldDefer || eagerNodeIds?.has(node.id) === true || find?.active.messageIndex === messageOffset + node.originalIndex || readingIndex === messageOffset + node.originalIndex}
      viewportRef={viewportRef}
      isThreaded={isThreaded}
      messageOffset={messageOffset}
      renderContent={() => renderMessageContent(node, threadFold, continuation)}
    />
  );

  const renderAssistantContextMenu = () => {
    if (!assistantContextMenu) {
      return null;
    }

    return (
      <div
        className="fixed z-50 min-w-[11rem] rounded-lg border border-border bg-popover p-1 shadow-lg"
        style={{
          left: Math.min(assistantContextMenu.x, window.innerWidth - 220),
          top: Math.min(assistantContextMenu.y, window.innerHeight - 80),
        }}
        onClick={(event) => event.stopPropagation()}
      >
        <button
          onClick={handleAssistantFork}
          className="flex w-full items-center gap-2 rounded-md px-3 py-2 text-left text-sm text-foreground transition-colors hover:bg-accent"
        >
          <GitFork className="h-4 w-4 text-primary" />
          {t("从此回复继续分叉")}</button>
      </div>
    );
  };

  if (!isThreaded) {
    return (
      <ReadingModeContext.Provider value={mode}>
      <div className="reading-thread mx-auto max-w-4xl space-y-4 px-4 py-4">
        {forkError && <div role="alert" className="rounded-md border border-destructive/30 bg-destructive/10 p-3 text-sm text-destructive">{t("分叉失败：")}{forkError}</div>}
        {rows.map(({ start, end, details, blocks, continuation }) => {
          if (!details) return renderMessage(roots[start], undefined, continuation);
          const active = find?.active.messageIndex;
          const target = active !== undefined && active >= start + messageOffset && active < end + messageOffset
            ? active - messageOffset : undefined;
          const reveal = target !== undefined || Boolean(priorityMessageId && roots.slice(start, end).some((node) => node.id === priorityMessageId));
          return <ActivityGroup key={`activity-${roots[start].id}`} blocks={blocks} reveal={reveal}
            start={start + messageOffset} end={end + messageOffset}>
            {(manual) => target !== undefined && !manual ? renderMessage(roots[target])
              : roots.slice(start, end).map((node) => renderMessage(node))}
          </ActivityGroup>;
        })}
        {renderAssistantContextMenu()}
      </div>
      </ReadingModeContext.Provider>
    );
  }

  return (
    <div className="mx-auto max-w-4xl space-y-4 px-4 py-4 sm:px-6">
      {roots.map((node) => (
        <ThreadBranch key={node.id} node={node} renderMessage={renderMessage} source={source} />
      ))}
      {renderAssistantContextMenu()}
    </div>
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
  prevProps.mode === nextProps.mode &&
  prevProps.readingIndex === nextProps.readingIndex &&
  prevProps.questionNumbers === nextProps.questionNumbers &&
  prevProps.messageOffset === nextProps.messageOffset
));
