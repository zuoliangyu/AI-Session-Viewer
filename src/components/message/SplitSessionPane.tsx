import { useCallback, useEffect, useLayoutEffect, useMemo, useRef } from "react";
import { useTranslation } from "react-i18next";
import { useShallow } from "zustand/react/shallow";
import { Loader2, X } from "lucide-react";
import type { ProjectEntry, SessionIndexEntry } from "../../types";
import type { ReadingMode } from "../../services/reading";
import { chatDirectoryMissing, sessionSupportsInlineChat, sourceHasModelList, sourceSupportsInlineChat, type SessionSource } from "../../utils/sources";
import { useChatStore } from "../../stores/chatStore";
import { useChatHistoryHandoff } from "../../hooks/useChatHistoryHandoff";
import { useChatPageLifecycle } from "../../hooks/useChatPageLifecycle";
import { useFollowBottom } from "../../hooks/useFollowBottom";
import { usePaneChatStream } from "../../hooks/usePaneChatStream";
import { usePaneStatus } from "../../hooks/usePaneStatus";
import { useSessionWindow } from "../../hooks/useSessionWindow";
import { useVisibleHistory } from "../../hooks/useVisibleHistory";
import { ChatInput } from "../chat/ChatInput";
import { BackToBottomButton, LiveMessages } from "../chat/LiveMessages";
import { ScrollArea } from "../ScrollArea";
import { MessageThread } from "./MessageThread";
import { SessionFileContext } from "./SessionFileContext";

export type SplitDirection = "horizontal" | "vertical";

export function getMessagesPaneId(filePath: string) {
  return `messages:${filePath || "unknown"}`;
}

export function SplitSessionPane({
  mode,
  source,
  filePath,
  showTimestamp,
  showModel,
  session,
  cliAvailable,
  project,
  splitDirection,
  onClose,
}: {
  mode: ReadingMode;
  source: SessionSource;
  filePath: string;
  showTimestamp: boolean;
  showModel: boolean;
  session: SessionIndexEntry | null;
  /** The CLI of `source` is installed; the pane checks its own session. */
  cliAvailable: boolean;
  project: ProjectEntry | null;
  splitDirection: SplitDirection;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const containerRef = useRef<HTMLDivElement>(null);
  const paneId = useMemo(() => getMessagesPaneId(filePath), [filePath]);
  const sendAfterCancel = useChatPageLifecycle(paneId, `${source}:${filePath}`);
  const {
    continueExistingChatInPane,
    cancelPane,
    setPaneProjectPath,
    setPaneModel,
    setPaneSource,
    setActivePane,
  } = useChatStore(
    useShallow((state) => ({ continueExistingChatInPane: state.continueExistingChatInPane, cancelPane: state.cancelPane, setPaneProjectPath: state.setPaneProjectPath, setPaneModel: state.setPaneModel, setPaneSource: state.setPaneSource, setActivePane: state.setActivePane })),
  );
  const pane = usePaneStatus(paneId);
  const isActivePane = useChatStore((state) => state.activePaneId === paneId);
  const { messages, loadedStart, total, loading, error, olderFailed, reload, loadOlder, refresh } =
    useSessionWindow(source, filePath);
  const hasMore = loadedStart > 0;

  const resolvedSessionId = session?.sessionId || null;
  // Codex refuses to resume an archived thread; a compressed one is fine.
  const archived = session?.archived === true;
  const sessionTitle = session?.alias || session?.threadName || session?.firstPrompt || resolvedSessionId || filePath;
  const chatProjectPath = session?.projectPath || session?.cwd || project?.displayPath || "";
  const canChat = cliAvailable && sessionSupportsInlineChat(source, filePath) && !session?.ftsRecovered;
  const chatBlockedReason = archived ? t("已归档的 Codex 会话需先执行 codex unarchive 取消归档")
    : chatDirectoryMissing(source, chatProjectPath, project) ? t("此会话没有可用的项目目录，无法在应用内继续对话") : null;
  const sessionModel = useMemo(() => {
    // A recorded model name is only a valid choice where models can be listed.
    if (!sourceHasModelList(source)) return null;
    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i].role === "assistant" && messages[i].model) return messages[i].model;
    }
    return null;
  }, [messages, source]);
  const chatModel = pane.model ?? sessionModel ?? "";

  usePaneChatStream(paneId, resolvedSessionId, true);
  const liveStart = useChatHistoryHandoff(paneId, pane.finished, {
    source, filePath, messages, total, loadedStart, loading,
  }, refresh);
  const history = useVisibleHistory(messages, loadedStart, liveStart);
  const hasLive = pane.hasMessages || pane.isStreaming;
  const { detached, jumpToBottom } = useFollowBottom(containerRef, {
    active: hasLive, turnId: pane.turnId, viewKey: filePath,
  });

  useEffect(() => {
    if (sourceSupportsInlineChat(source)) setPaneSource(paneId, source);
  }, [paneId, setPaneSource, source]);

  useEffect(() => {
    setPaneProjectPath(paneId, chatProjectPath);
  }, [chatProjectPath, paneId, setPaneProjectPath]);

  const modelInitRef = useRef("");
  useEffect(() => {
    const modelInitKey = `${source}:${filePath}`;
    if (!sessionModel || modelInitRef.current === modelInitKey) return;
    modelInitRef.current = modelInitKey;
    setPaneModel(paneId, sessionModel);
  }, [filePath, paneId, sessionModel, setPaneModel, source]);

  const initialScrollDoneRef = useRef(false);
  useEffect(() => {
    if (initialScrollDoneRef.current || messages.length === 0 || loading) return;
    const frame = requestAnimationFrame(() => {
      initialScrollDoneRef.current = true;
      if (containerRef.current) containerRef.current.scrollTop = containerRef.current.scrollHeight;
    });
    return () => cancelAnimationFrame(frame);
  }, [loading, messages]);

  // Keep the reader's place when earlier messages are inserted above.
  const olderRequestRef = useRef<{ loadedStart: number; scrollHeight: number } | null>(null);
  useLayoutEffect(() => {
    const request = olderRequestRef.current;
    if (!request || loading) return;
    olderRequestRef.current = null;
    const viewport = containerRef.current;
    if (viewport && loadedStart < request.loadedStart) viewport.scrollTop += viewport.scrollHeight - request.scrollHeight;
  }, [loadedStart, loading]);

  const requestOlderMessages = useCallback(() => {
    const viewport = containerRef.current;
    if (!viewport || loading || !hasMore) return;
    olderRequestRef.current = { loadedStart, scrollHeight: viewport.scrollHeight };
    void loadOlder();
  }, [hasMore, loadOlder, loadedStart, loading]);

  const handleScroll = useCallback(() => {
    if (!containerRef.current || !initialScrollDoneRef.current || olderFailed) return;
    const { scrollTop, scrollHeight, clientHeight } = containerRef.current;
    if (scrollHeight > clientHeight + 24 && scrollTop < 200) requestOlderMessages();
  }, [olderFailed, requestOlderMessages]);

  const handleSendChat = useCallback((prompt: string) => {
    if (!resolvedSessionId || !chatProjectPath) return;
    void continueExistingChatInPane(paneId, resolvedSessionId, chatProjectPath, prompt, chatModel);
  }, [chatModel, chatProjectPath, continueExistingChatInPane, paneId, resolvedSessionId]);

  const handleSubmitAnswers = useCallback(async (answers: string) => {
    if (!resolvedSessionId || !chatProjectPath || archived) return;
    await sendAfterCancel(() => {
      void continueExistingChatInPane(paneId, resolvedSessionId, chatProjectPath, answers, chatModel);
    });
  }, [archived, sendAfterCancel, chatModel, chatProjectPath, continueExistingChatInPane, paneId, resolvedSessionId]);

  const sessionFile = useMemo(() => ({ source, filePath }), [source, filePath]);

  return (
    <div
      onMouseDownCapture={() => {
        if (!isActivePane) setActivePane(paneId);
      }}
      className={`flex shrink-0 flex-col rounded-lg border bg-card transition-colors ${
        isActivePane
          ? "border-primary ring-1 ring-primary/40 shadow-[0_0_0_1px_hsl(var(--primary)/0.4)]"
          : "border-border"
      } ${
        splitDirection === "horizontal"
          ? "w-[24rem] min-w-[22rem] max-w-[30rem]"
          : "min-h-[24rem] max-h-[56vh] min-w-0"
      }`}
    >
      <div className="flex items-start justify-between gap-3 border-b border-border px-4 py-3">
        <div className="min-w-0">
          <p className="truncate text-sm font-medium">{sessionTitle}</p>
          <p className="text-xs text-muted-foreground">
            {t("分屏续聊")}{total > 0 && ` · ${messages.length < total ? t("已加载 {{v0}} / {{v1}}", { v0: messages.length, v1: total }) : t("{{v0}} 条消息", { v0: total })}`}
          </p>
        </div>
        <button
          onClick={onClose}
          className="rounded p-1 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          title={t("关闭分屏")}
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      <div className="relative flex min-h-0 flex-1 flex-col">
        <ScrollArea
          className="flex-1 min-h-0"
          viewportRef={containerRef}
          onViewportScroll={handleScroll}
          viewportClassName="h-full"
        >
          {hasMore && (
            <div className="flex flex-col items-center gap-1 px-4 pt-4">
              <button
                onClick={requestOlderMessages}
                disabled={loading}
                className="inline-flex items-center gap-2 rounded-full border border-border bg-background px-4 py-2 text-xs text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:cursor-not-allowed disabled:opacity-70"
              >
                {loading && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                {loading ? t("加载更早的消息...") : t("加载更早的消息")}
              </button>
              {olderFailed && <p role="alert" className="text-xs text-destructive">{t("更早的消息加载失败")}</p>}
            </div>
          )}

          {!hasMore && messages.length > 0 && (
            <div className="py-4 text-center text-xs text-muted-foreground">
              {t("— 会话开始 —")}</div>
          )}

          {loading && messages.length === 0 ? (
            <div className="flex h-32 items-center justify-center text-muted-foreground">
              <Loader2 className="mr-2 h-5 w-5 animate-spin" />
              {t("加载消息中...")}</div>
          ) : error && messages.length === 0 ? (
            <div role="alert" className="flex flex-wrap items-center gap-2 px-4 py-6 text-sm text-destructive">
              <span className="min-w-0 break-words">{error}</span>
              <button onClick={() => void reload()} className="shrink-0 underline">{t("重试")}</button>
            </div>
          ) : (
            <SessionFileContext.Provider value={sessionFile}>
              <MessageThread
                mode={mode}
                messages={history}
                messageOffset={loadedStart}
                source={source}
                showTimestamp={showTimestamp}
                showModel={showModel}
                viewportRef={containerRef}
              />
            </SessionFileContext.Provider>
          )}

          {!loading && !error && messages.length > 0 && !hasLive && (
            <div className="py-4 text-center text-xs text-muted-foreground">
              {t("— 会话结束 —")}</div>
          )}

          <LiveMessages paneId={paneId} source={source} onSubmitAnswers={handleSubmitAnswers} />
        </ScrollArea>
        {detached && <BackToBottomButton onClick={jumpToBottom} />}
      </div>

      {resolvedSessionId && canChat && (
        <div className="reading-composer shrink-0 border-t border-border">
          <ChatInput
            paneId={paneId}
            onSend={handleSendChat}
            onCancel={() => cancelPane(paneId)}
            isStreaming={pane.isStreaming}
            disabled={!chatProjectPath || chatBlockedReason !== null}
            disabledReason={chatBlockedReason ?? undefined}
          />
        </div>
      )}
    </div>
  );
}
