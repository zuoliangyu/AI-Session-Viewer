import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { useEffect, useLayoutEffect, useMemo, useRef, useCallback, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { locateSession, sessionPagePath } from "../../services/sessionLocator";
import { useVirtualizer } from "@tanstack/react-virtual";
import { DEFAULT_CHAT_PANE_ID, useChatStore } from "../../stores/chatStore";
import { useAppStore } from "../../stores/appStore";
import { ChatHeader } from "./ChatHeader";
import { ChatInput } from "./ChatInput";
import { StreamingMessage, getLinkedToolUseIds } from "./StreamingMessage";
import { BackToBottomButton, ChatError, StoppedNotice, StreamingIndicator } from "./LiveMessages";
import { FolderSelector } from "./FolderSelector";
import { PromptCards } from "./PromptCards";
import { MessageSquarePlus } from "lucide-react";
import type { ChatMessage } from "../../types/chat";
import { SourceAssistantIcon } from "../common/SourceAvatar";
import { getAssistantName, sourceHasCliConfig, sourceHasModelList, sourceSupportsInlineChat } from "../../utils/sources";
import { ExpandAllProvider } from "../common/ExpandAllContext";
import { useReplyNotification } from "../../hooks/useReplyNotification";
import { normalizeToolName } from "./tool-viewers/ToolViewers";
import { ScrollArea } from "../ScrollArea";
import { ErrorBoundary } from "../ui/ErrorBoundary";
import { MessageFallback } from "../message/MessageFallback";
import { historyHasCompletedTurn, latestReply } from "../../services/chatLifecycle";
import { useChatPageLifecycle } from "../../hooks/useChatPageLifecycle";
import { useFollowBottom } from "../../hooks/useFollowBottom";
import { usePaneChatStream } from "../../hooks/usePaneChatStream";
import { api } from "../../services/api";

/** Enable virtual scrolling when there are more turns than this */
const VIRTUAL_THRESHOLD = 30;

interface Turn {
  turnIndex: number;
  displayMessages: ChatMessage[];
  tokens: number;
}

interface ToolResultSummary {
  content: string;
  isError: boolean;
}

interface ChatDerivedState {
  toolResultMap: Map<string, ToolResultSummary>;
  turns: Turn[];
  linkedToolUseIds: Set<string>;
}

function getNormalizedCommandInput(input: string): string {
  try {
    const parsed = JSON.parse(input) as { command?: unknown };
    if (typeof parsed?.command === "string") {
      return parsed.command.trim();
    }
  } catch {
    // Some command events already provide plain text input.
  }

  return input.trim();
}

function getDedupableAssistantSignature(
  message: ChatMessage,
  toolResultMap: Map<string, { content: string; isError: boolean }>
): string | null {
  if (message.role !== "assistant" || message.content.length === 0) {
    return null;
  }

  const parts: string[] = [];
  for (const block of message.content) {
    if (block.type === "tool_use") {
      if (normalizeToolName(block.name) !== "Bash") {
        return null;
      }

      const linkedResult = toolResultMap.get(block.id);
      parts.push([
        "tool",
        "bash",
        getNormalizedCommandInput(block.input),
        linkedResult?.isError ? "1" : "0",
        linkedResult?.content ?? "",
      ].join(":"));
      continue;
    }

    if (block.type === "tool_result") {
      parts.push([
        "result",
        block.toolUseId,
        block.isError ? "1" : "0",
        block.content,
      ].join(":"));
      continue;
    }

    return null;
  }

  return parts.length > 0 ? parts.join("\n") : null;
}

function dedupeTurnMessages(
  messages: ChatMessage[],
  toolResultMap: Map<string, { content: string; isError: boolean }>
): ChatMessage[] {
  const deduped: ChatMessage[] = [];
  let previousSignature: string | null = null;

  for (const message of messages) {
    const signature = getDedupableAssistantSignature(message, toolResultMap);
    if (signature && signature === previousSignature) {
      continue;
    }

    deduped.push(message);
    previousSignature = signature;
  }

  return deduped;
}

function buildChatDerivedState(messages: ChatMessage[]): ChatDerivedState {
  const toolResultMap = new Map<string, ToolResultSummary>();
  const rawTurns: Array<{ turnIndex: number; messages: ChatMessage[]; tokens: number }> = [];
  const linkedToolUseIds = new Set<string>();
  let currentMessages: ChatMessage[] = [];
  let turnIndex = 0;
  let tokens = 0;

  for (const message of messages) {
    for (const block of message.content) {
      if (block.type === "tool_result") {
        toolResultMap.set(block.toolUseId, {
          content: block.content,
          isError: block.isError,
        });
      }
    }

    const isUserText = message.role === "user" && message.content.some((block) => block.type === "text");
    if (isUserText && currentMessages.length > 0) {
      rawTurns.push({ turnIndex, messages: currentMessages, tokens });
      turnIndex += 1;
      currentMessages = [];
      tokens = 0;
    }

    currentMessages.push(message);
    if (message.usage) {
      tokens += message.usage.inputTokens + message.usage.outputTokens;
    }
  }

  if (currentMessages.length > 0) {
    rawTurns.push({ turnIndex, messages: currentMessages, tokens });
  }

  const turns = rawTurns.map((turn) => {
    const displayMessages = dedupeTurnMessages(turn.messages, toolResultMap);
    for (const message of displayMessages) {
      for (const toolUseId of getLinkedToolUseIds(message, toolResultMap)) {
        linkedToolUseIds.add(toolUseId);
      }
    }
    return {
      turnIndex: turn.turnIndex,
      displayMessages,
      tokens: turn.tokens,
    };
  });

  return {
    toolResultMap,
    turns,
    linkedToolUseIds,
  };
}

interface ChatPageProps {
  paneId?: string;
}

export function ChatPage({ paneId = DEFAULT_CHAT_PANE_ID }: ChatPageProps) {
  const { t } = useTranslation();
  const { sessionId: urlSessionId } = useParams<{ sessionId?: string }>();
  const scrollContainerRef = useRef<HTMLDivElement>(null);
  const pane = useChatStore((state) => state.getPaneState(paneId));
  const availableClis = useChatStore((state) => state.availableClis);
  const detectCli = useChatStore((state) => state.detectCli);
  const fetchCliConfig = useChatStore((state) => state.fetchCliConfig);
  const fetchCodexCliConfig = useChatStore((state) => state.fetchCodexCliConfig);
  const fetchModelList = useChatStore((state) => state.fetchModelList);
  const setActivePane = useChatStore((state) => state.setActivePane);
  const startNewChatInPane = useChatStore((state) => state.startNewChatInPane);
  const continueExistingChatInPane = useChatStore((state) => state.continueExistingChatInPane);
  const cancelPane = useChatStore((state) => state.cancelPane);
  const clearPane = useChatStore((state) => state.clearPane);
  const setPaneProjectPath = useChatStore((state) => state.setPaneProjectPath);
  const setPaneSessionId = useChatStore((state) => state.setPaneSessionId);
  const setPaneSource = useChatStore((state) => state.setPaneSource);
  const [expandVersion, setExpandVersion] = useState(0);
  const [allExpanded, setAllExpanded] = useState(true);
  const expansion = useMemo(() => ({ expanded: allExpanded, version: expandVersion }), [allExpanded, expandVersion]);
  const { isActive, sessionId, streamId, projectPath, model, messages, isStreaming, error, retryNotice, source } = pane;
  const navigate = useNavigate();
  const [handoffPending, setHandoffPending] = useState(false);

  const appSource = useAppStore((s) => s.source);
  const sendAfterCancel = useChatPageLifecycle(paneId, `${appSource}:${urlSessionId ?? ""}`);
  const cliLabel = getAssistantName(source);
  const activeSessionId = urlSessionId ?? sessionId ?? null;

  useEffect(() => {
    setActivePane(paneId);
  }, [paneId, setActivePane]);

  // Sync source from appStore into the target pane
  useEffect(() => {
    if (!sourceSupportsInlineChat(appSource)) {
      return;
    }
    setPaneSource(paneId, appSource);
  }, [appSource, paneId, setPaneSource]);

  // Detect CLI on mount + fetch config & model list
  useEffect(() => { detectCli(); }, [detectCli]);
  useLayoutEffect(() => {
    if (urlSessionId) {
      clearPane(paneId);
      setPaneSessionId(paneId, urlSessionId);
      return;
    }
    clearPane(paneId);
  }, [clearPane, paneId, setPaneSessionId, urlSessionId]);
  useEffect(() => {
    // Only Claude and Codex have a CLI config to load here.
    if (!sourceHasCliConfig(appSource)) return;
    if (appSource === "codex") {
      fetchCodexCliConfig();
      return;
    }
    fetchCliConfig();
  }, [appSource, fetchCliConfig, fetchCodexCliConfig]);

  // Re-fetch model list whenever source changes (setSource clears modelList first)
  useEffect(() => {
    if (sourceHasModelList(appSource)) fetchModelList();
  }, [appSource, fetchModelList]);

  // /chat is only for starting a conversation. Once the first turn has
  // finished and the CLI has written its session file, continue in the
  // unified session page (history + docked composer) instead of this
  // history-less view. Stays here if the session can't be located.
  useEffect(() => {
    if (pane.completion !== "success" || urlSessionId || error || !sessionId || sessionId === streamId) {
      setHandoffPending(false);
      return;
    }
    let cancelled = false;
    const isCurrent = () => !cancelled && useChatStore.getState().getPaneState(paneId).turnId === pane.turnId;
    setHandoffPending(true);
    void locateSession(source, sessionId, projectPath).then(async (location) => {
      if (!isCurrent() || !location) return;
      const history = await api.getMessages(source, location.filePath, 0, 30, true);
      if (!isCurrent()) return;
      if (historyHasCompletedTurn(pane, {
        source, filePath: location.filePath, messages: history.messages, total: history.total,
        loadedStart: Math.max(0, history.total - history.messages.length), loading: false,
      }, 0)) navigate(sessionPagePath(location), { replace: true });
    }).catch(() => {}).finally(() => {
      if (isCurrent()) setHandoffPending(false);
    });
    return () => { cancelled = true; };
  }, [error, navigate, pane, paneId, projectPath, sessionId, source, streamId, urlSessionId]);

  // Legacy /chat/:sessionId links open the unified session page when the
  // session exists on disk; otherwise this view keeps working as before.
  useEffect(() => {
    if (!urlSessionId || !sourceSupportsInlineChat(appSource)) return;
    let cancelled = false;
    void locateSession(appSource, urlSessionId).then((location) => {
      if (!cancelled && location) navigate(sessionPagePath(location), { replace: true });
    });
    return () => { cancelled = true; };
  }, [appSource, navigate, urlSessionId]);

  // Listen for stream events in the target pane. The hook falls back to the
  // URL session id only until a live turn sets the pane's own streamId.
  usePaneChatStream(paneId, urlSessionId ?? null);

  const handleSend = useCallback((prompt: string) => {
    if (!projectPath) return;
    if (activeSessionId) {
      continueExistingChatInPane(paneId, activeSessionId, projectPath, prompt, model);
    } else {
      startNewChatInPane(paneId, projectPath, prompt, model);
    }
  }, [activeSessionId, continueExistingChatInPane, model, paneId, projectPath, startNewChatInPane]);
  const handleExpandAll = useCallback(() => {
    setAllExpanded(true);
    setExpandVersion((v) => v + 1);
  }, []);
  const handleCollapseAll = useCallback(() => {
    setAllExpanded(false);
    setExpandVersion((v) => v + 1);
  }, []);
  const handleProjectPathChange = useCallback((path: string) => {
    setPaneProjectPath(paneId, path);
  }, [paneId, setPaneProjectPath]);
  const handleCancel = useCallback(() => {
    void cancelPane(paneId);
  }, [cancelPane, paneId]);

  const cliAvailable = availableClis.some((c) => c.cliType === source);

  const { toolResultMap, turns, linkedToolUseIds } = useMemo(
    () => buildChatDerivedState(messages),
    [messages]
  );
  const latestAssistantMessage = useMemo(() => latestReply(messages), [messages]);

  const useVirtual = turns.length > VIRTUAL_THRESHOLD;

  const waiting = pane.prompts.some((entry) => !entry.sending);
  const interactiveQuestions = !pane.questionPrompted;

  const { detached, jumpToBottom } = useFollowBottom(scrollContainerRef, {
    active: messages.length > 0 || isStreaming,
    turnId: pane.turnId,
    viewKey: `${paneId}:${urlSessionId ?? ""}`,
  });

  useReplyNotification(
    latestAssistantMessage?.id ?? null,
    t("{{v0}} 有新回复", { v0: cliLabel }),
    latestAssistantMessage?.preview || t("点击查看最新对话"),
    pane.prompts[pane.prompts.length - 1]?.prompt ?? null
  );

  const handleSubmitAnswers = useCallback(async (answers: string) => {
    const trimmedAnswers = answers.trim();
    if (!trimmedAnswers || !projectPath || !activeSessionId) return;

    await sendAfterCancel(() => {
      void continueExistingChatInPane(paneId, activeSessionId, projectPath, trimmedAnswers, model);
    });
  }, [activeSessionId, sendAfterCancel, continueExistingChatInPane, model, paneId, projectPath]);

  return (
    <div className="flex flex-col h-full">
      <ChatHeader
        paneId={paneId}
        onExpandAll={handleExpandAll}
        onCollapseAll={handleCollapseAll}
      />

      <div className="relative flex min-h-0 flex-1 flex-col">
      <ScrollArea
        className="flex-1 min-h-0"
        viewportRef={scrollContainerRef}
        viewportClassName="h-full"
      >
        <ExpandAllProvider value={expansion}>
          {!isActive && messages.length === 0 ? (
          <EmptyState
            projectPath={projectPath}
            onProjectPathChange={handleProjectPathChange}
            cliAvailable={cliAvailable}
            source={source}
          />
        ) : useVirtual ? (
          <VirtualizedTurns
            turns={turns}
            source={source}
            toolResultMap={toolResultMap}
            linkedToolUseIds={linkedToolUseIds}
            isStreaming={isStreaming}
            error={error}
            retryNotice={retryNotice}
            waiting={waiting}
            scrollContainer={scrollContainerRef}
            onSubmitAnswers={handleSubmitAnswers}
            interactiveQuestions={interactiveQuestions}
          />
        ) : (
          <div className="max-w-4xl mx-auto px-4 py-4">
            {turns.map((turn) => (
              <TurnBlock
                key={turn.turnIndex}
                turn={turn}
                source={source}
                toolResultMap={toolResultMap}
                linkedToolUseIds={linkedToolUseIds}
                onSubmitAnswers={handleSubmitAnswers}
                interactiveQuestions={interactiveQuestions}
              />
            ))}
            <StreamingAndError isStreaming={isStreaming} error={error} retryNotice={retryNotice} waiting={waiting} />
            {handoffPending && (
              <p role="status" className="py-3 text-center text-xs text-muted-foreground">
                {t("正在打开会话页…")}
              </p>
            )}
          </div>
        )}
          {/* Outside the virtual rows, which drop what was typed when they scroll away. */}
          <div className="mx-auto max-w-4xl px-4"><PromptCards paneId={paneId} /></div>
        </ExpandAllProvider>
      </ScrollArea>
      {detached && <BackToBottomButton onClick={jumpToBottom} />}
      </div>

      <div className="max-w-4xl mx-auto w-full">
        <div className="px-4"><StoppedNotice completion={pane.completion} /></div>
        <ChatInput
          paneId={paneId}
          onSend={handleSend}
          onCancel={handleCancel}
          isStreaming={isStreaming}
          disabled={!projectPath || !cliAvailable}
        />
      </div>
    </div>
  );
}

/* ── Virtualized turn list ─────────────────────────── */
function VirtualizedTurns({
  turns,
  source,
  toolResultMap,
  linkedToolUseIds,
  isStreaming,
  error,
  retryNotice,
  waiting,
  scrollContainer,
  onSubmitAnswers,
  interactiveQuestions,
}: {
  turns: Turn[];
  source: string;
  toolResultMap: Map<string, { content: string; isError: boolean }>;
  linkedToolUseIds: Set<string>;
  isStreaming: boolean;
  error: string | null;
  retryNotice: string | null;
  waiting: boolean;
  scrollContainer: React.RefObject<HTMLDivElement | null>;
  onSubmitAnswers: (answers: string) => void;
  interactiveQuestions: boolean;
}) {
  useTranslation();
  // +1 for the streaming/error footer row
  const count = turns.length + 1;

  const virtualizer = useVirtualizer({
    count,
    getScrollElement: () => scrollContainer.current,
    estimateSize: () => 120,
    overscan: 5,
  });

  return (
    <div className="max-w-4xl mx-auto px-4 py-4">
      <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
        {virtualizer.getVirtualItems().map((item) => {
          if (item.index === turns.length) {
            // Footer: streaming indicator + error
            return (
              <div
                key="footer"
                ref={virtualizer.measureElement}
                data-index={item.index}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  transform: `translateY(${item.start}px)`,
                }}
              >
                <StreamingAndError isStreaming={isStreaming} error={error} retryNotice={retryNotice} waiting={waiting} />
              </div>
            );
          }

          const turn = turns[item.index];
          return (
            <div
              key={turn.turnIndex}
              ref={virtualizer.measureElement}
              data-index={item.index}
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                width: "100%",
                transform: `translateY(${item.start}px)`,
              }}
            >
              <TurnBlock
                turn={turn}
                source={source}
                toolResultMap={toolResultMap}
                linkedToolUseIds={linkedToolUseIds}
                onSubmitAnswers={onSubmitAnswers}
                interactiveQuestions={interactiveQuestions}
              />
            </div>
          );
        })}
      </div>
    </div>
  );
}

/* ── Single turn ───────────────────────────────────── */
function TurnBlock({
  turn,
  source,
  toolResultMap,
  linkedToolUseIds,
  onSubmitAnswers,
  interactiveQuestions,
}: {
  turn: Turn;
  source: string;
  toolResultMap: Map<string, { content: string; isError: boolean }>;
  linkedToolUseIds: Set<string>;
  onSubmitAnswers: (answers: string) => void;
  interactiveQuestions: boolean;
}) {
  useTranslation();
  return (
    <div>
      {turn.turnIndex > 0 && (
        <div className="flex items-center gap-3 my-4">
          <div className="flex-1 border-t border-border/50" />
          <span className="text-[10px] text-muted-foreground/60 tabular-nums">
            Turn {turn.turnIndex + 1}
            {turn.tokens > 0 && ` · ${turn.tokens.toLocaleString()} tokens`}
          </span>
          <div className="flex-1 border-t border-border/50" />
        </div>
      )}
      <div className="space-y-1">
        {turn.displayMessages.map((msg) => (
          <ErrorBoundary key={msg.id} resetKey={msg}
            fallback={(reason, retry) => <MessageFallback content={msg.content} error={reason} retry={retry} />}>
            <StreamingMessage
              source={source}
              message={msg}
              toolResultMap={toolResultMap}
              linkedToolUseIds={linkedToolUseIds}
              onSubmitAnswers={onSubmitAnswers}
              interactiveQuestions={interactiveQuestions}
            />
          </ErrorBoundary>
        ))}
      </div>
    </div>
  );
}

/* ── Streaming / error footer ──────────────────────── */

function StreamingAndError({
  isStreaming,
  error,
  retryNotice,
  waiting,
}: {
  isStreaming: boolean;
  error: string | null;
  retryNotice: string | null;
  waiting: boolean;
}) {
  return (
    <>
      {isStreaming && <StreamingIndicator retryNotice={retryNotice} waiting={waiting} />}
      {error && <ChatError error={error} />}
    </>
  );
}

/* ── Empty state ───────────────────────────────────── */

function EmptyState({
  projectPath,
  onProjectPathChange,
  cliAvailable,
  source,
}: {
  projectPath: string;
  onProjectPathChange: (p: string) => void;
  cliAvailable: boolean;
  source: string;
}) {
  const { t } = useTranslation();
  const cliLabel = getAssistantName(source);
  return (
    <div className="flex items-center justify-center h-full">
      <div className="max-w-md w-full px-6 space-y-6">
        <div className="text-center space-y-2">
          <MessageSquarePlus className="w-10 h-10 mx-auto text-muted-foreground" />
          <h2 className="text-lg font-semibold">{t("新建对话")}</h2>
          <p className="text-sm text-muted-foreground">
            {t("选择工作目录，开始与 {{agent}} 对话", { agent: cliLabel })}</p>
        </div>

        <div>
          <label className="block text-xs font-medium text-muted-foreground mb-1.5">
            {cliLabel} CLI
          </label>
          <div className="flex items-center gap-2 px-3 py-2 rounded-lg bg-muted border border-border">
            <SourceAssistantIcon source={source} className="w-4 h-4" />
            <span className="text-sm font-medium">{cliLabel}</span>
            <span className={`ml-auto text-xs ${cliAvailable ? "text-success" : "text-destructive"}`}>
              {cliAvailable ? t("已安装") : t("未检测到")}
            </span>
          </div>
          {!cliAvailable && (
            <p className="mt-1.5 text-xs text-destructive">
              {t("未检测到 {{agent}} CLI。请先安装后再试。", { agent: cliLabel })}{" "}
              <Link to="/settings?section=chat" className="underline hover:text-foreground">
                {t("打开对话设置")}
              </Link>
            </p>
          )}
        </div>

        <div>
          <label className="block text-xs font-medium text-muted-foreground mb-1.5">
            {t("工作目录")}</label>
          <FolderSelector value={projectPath} onChange={onProjectPathChange} />
        </div>

        <p className="text-xs text-center text-muted-foreground">
          {t("选择工作目录后，在下方输入框输入提示词开始对话")}</p>
      </div>
    </div>
  );
}
