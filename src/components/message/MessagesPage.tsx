import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import {
  Profiler,
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useShallow } from "zustand/react/shallow";
import { useParams, useNavigate, useSearchParams, useLocation } from "react-router-dom";
import { useAppStore } from "../../stores/appStore";
import { useChatStore } from "../../stores/chatStore";
import { Play, Copy, Loader2, ArrowDown, ArrowUp, AlertCircle, Tag, Ellipsis, X, Rows3, ChevronsUpDown, Columns2, ListTree, MessageSquare, Wrench, Search } from "lucide-react";
import { SessionFindBar } from "./SessionFindBar";
import type { FindSelection } from "../../services/sessionFind";
import { ActionMenu } from "../common/ActionMenu";
import { rememberSession } from "../../services/recentSessions";
import { MessageThread } from "./MessageThread";
import { ThreadSummaryView } from "./ThreadSummaryView";
import { SelectionReplyButton } from "./SelectionReplyButton";
import { TimelineDots } from "./TimelineDots";
import { MessageTOCSidebar } from "./MessageTOCSidebar";
import { loadAllMessages } from "../../services/messageLoading";
import { getFocusedMessageWindow, navigateToMessage, readMessageTarget } from "../../services/messageNavigation";
import { chatCompletionSucceeded } from "../../services/chatLifecycle";
import { useChatPageLifecycle } from "../../hooks/useChatPageLifecycle";
import { useChatHistoryHandoff } from "../../hooks/useChatHistoryHandoff";
import { JumpToPercentControl } from "./JumpToPercentControl";
import { SessionPositionRail, type RailMarker } from "./SessionPositionRail";
import { ChatInput, type ChatInputHandle } from "../chat/ChatInput";
import { StreamingMessage, getLinkedToolUseIds } from "../chat/StreamingMessage";
import { preferenceKey, currentQuestionAt, readPosition, readSettings, savePosition, type ReadingPosition, type ReadingMode } from "../../services/reading";
import { alignPosition, visiblePosition } from "./readingPosition";
import { ReadingControls } from "./ReadingControls";
import { formatTime } from "./utils";
import { getResumeCommand } from "../../utils/resumeCommand";
import { api } from "../../services/api";
import { subscribeToChatWebSocketMessages } from "../../services/webApi";
import { isActualChatError } from "../chat/chatError";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";
import { SessionMetaEditor } from "../session/SessionMetaEditor";
import { RepairThinkingDialog } from "../session/RepairThinkingDialog";
import { ScrollArea } from "../ScrollArea";
import type { DisplayMessage, QuestionIndexEntry, SessionIndexEntry } from "../../types";
import type { ChatMessage } from "../../types/chat";
import { ExpandAllProvider } from "../common/ExpandAllContext";
import { useReplyNotification } from "../../hooks/useReplyNotification";
import { SessionCostBadge } from "./SessionCostBadge";
import { antigravityGeminiDir, getAssistantName, isAntigravityIdeSession, sessionSupportsResume, sourceSupportsInlineChat, sourceSupportsStats, type SessionSource } from "../../utils/sources";
import { EmptyState, ErrorState, LoadingState } from "../common/StateViews";
import { Breadcrumbs } from "../common/PageHeader";
import { TrajectoryView } from "./TrajectoryView";
import { getActiveNodeId, isRemoteNodeActive } from "../../services/nodeConfig";
import {
  PERF_DIAGNOSTICS_ENABLED,
  consumePendingMessageCommit,
  getBrowserPerfSnapshot,
  getMessagesPerfFields,
  recordMessagesProfilerRender,
  recordPerfDiagnostic,
  recordPerfProfilerRender,
} from "../../utils/perfDiagnostics";

declare const __IS_TAURI__: boolean;
const USE_TAURI_TRANSPORT = __IS_TAURI__ && !isRemoteNodeActive();
type SplitDirection = "horizontal" | "vertical";

const SPLIT_PANE_MESSAGES_PAGE_SIZE = 50;
// Below this many total messages a single window already covers everything,
// so the percentage-jump controls add nothing — hide them.
const JUMP_CONTROLS_MIN_TOTAL = 60;

function useHorizontalDragScroll(enabled: boolean) {
  const dragStateRef = useRef<{
    pointerId: number | null;
    startX: number;
    startY: number;
    startScrollLeft: number;
    dragging: boolean;
    suppressClick: boolean;
  }>({
    pointerId: null,
    startX: 0,
    startY: 0,
    startScrollLeft: 0,
    dragging: false,
    suppressClick: false,
  });
  const restoreStyleRef = useRef<{ cursor: string; userSelect: string } | null>(null);

  const stopDragging = useCallback((preserveSuppressClick = false) => {
    const state = dragStateRef.current;
    state.pointerId = null;
    state.startX = 0;
    state.startY = 0;
    state.startScrollLeft = 0;
    state.dragging = false;
    if (!preserveSuppressClick) {
      state.suppressClick = false;
    }

    if (restoreStyleRef.current) {
      document.body.style.cursor = restoreStyleRef.current.cursor;
      document.body.style.userSelect = restoreStyleRef.current.userSelect;
      restoreStyleRef.current = null;
    }
  }, []);

  useEffect(() => stopDragging, [stopDragging]);

  const onPointerDown = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (!enabled || e.button !== 0) return;

    const target = e.target as HTMLElement | null;
    if (
      !target ||
      target.closest(
        "button, a, input, textarea, select, label, summary, [role='button'], [role='link'], [contenteditable='true']"
      )
    ) {
      return;
    }

    const selection = window.getSelection();
    if (selection && selection.type === "Range") {
      return;
    }

    dragStateRef.current.pointerId = e.pointerId;
    dragStateRef.current.startX = e.clientX;
    dragStateRef.current.startY = e.clientY;
    dragStateRef.current.startScrollLeft = e.currentTarget.scrollLeft;
    dragStateRef.current.dragging = false;
    dragStateRef.current.suppressClick = false;
    e.currentTarget.setPointerCapture(e.pointerId);
  }, [enabled]);

  const onPointerMove = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    const state = dragStateRef.current;
    if (state.pointerId !== e.pointerId) return;

    const deltaX = e.clientX - state.startX;
    const deltaY = e.clientY - state.startY;

    if (!state.dragging) {
      if (Math.abs(deltaX) < 6) return;
      if (Math.abs(deltaY) > Math.abs(deltaX)) {
        stopDragging();
        return;
      }

      state.dragging = true;
      state.suppressClick = true;
      restoreStyleRef.current = {
        cursor: document.body.style.cursor,
        userSelect: document.body.style.userSelect,
      };
      document.body.style.cursor = "grabbing";
      document.body.style.userSelect = "none";
    }

    e.preventDefault();
    e.currentTarget.scrollLeft = state.startScrollLeft - deltaX;
  }, [stopDragging]);

  const onPointerUp = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    const state = dragStateRef.current;
    if (state.pointerId !== e.pointerId) return;
    stopDragging(state.dragging);
  }, [stopDragging]);

  const onPointerCancel = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (dragStateRef.current.pointerId !== e.pointerId) return;
    stopDragging();
  }, [stopDragging]);

  const onClickCapture = useCallback((e: React.MouseEvent<HTMLDivElement>) => {
    if (!dragStateRef.current.suppressClick) return;
    dragStateRef.current.suppressClick = false;
    e.preventDefault();
    e.stopPropagation();
  }, []);

  return {
    onPointerDown,
    onPointerMove,
    onPointerUp,
    onPointerCancel,
    onClickCapture,
    isEnabled: enabled,
  };
}

function getMessagesPaneId(filePath: string) {
  return `messages:${filePath || "unknown"}`;
}

function handlePaneWebChatMessage(
  paneId: string,
  targetStreamId: string | null | undefined,
  turnId: number,
  rawMessage: string
): void {
  const {
    addStreamLineToPane,
    getPaneState,
    setPaneError,
    setPaneStreaming,
    completePane,
  } = useChatStore.getState();

  try {
    const data = JSON.parse(rawMessage);
    const type = typeof data?.type === "string" ? data.type : "";
    const payload =
      typeof data?.data === "string"
        ? data.data
        : typeof data?.payload === "string"
          ? data.payload
          : "";
    const eventSessionId =
      typeof data?.sessionId === "string"
        ? data.sessionId
        : typeof data?.session_id === "string"
          ? data.session_id
          : null;
    const pane = getPaneState(paneId);
    if (pane.turnId !== turnId || pane.completion !== null) return;
    const routingKey = pane.streamId ?? targetStreamId ?? null;

    // Strict per-stream routing: a frame must carry our routing key (the
    // server tags every frame with sessionId) and our pane must have one to
    // compare against. Untagged frames or mismatches are dropped.
    if (!eventSessionId || !routingKey || eventSessionId !== routingKey) {
      // The handshake echo for `session_id` is consumed in webApi.ts; we can
      // safely ignore everything else that doesn't carry our routing key.
      return;
    }

    if (type === "output" || type === "chunk") {
      if (payload && pane.isStreaming) {
        addStreamLineToPane(paneId, payload);
      }
      return;
    }

    if (type === "error" || type === "auth_required") {
      if (type === "auth_required") {
        setPaneStreaming(paneId, false);
        window.dispatchEvent(new CustomEvent("asv-auth-required"));
      }
      if (payload && isActualChatError(payload)) {
        setPaneError(paneId, payload);
      }
      return;
    }

    if (type === "complete" || type === "done") {
      completePane(paneId, routingKey, turnId, chatCompletionSucceeded(data));
    }
  } catch {
    // ignore non-JSON frames
  }
}

function usePaneChatStream(paneId: string, streamIdOverride?: string | null) {
  const turnId = useChatStore((state) => state.panes[paneId]?.turnId ?? 0);
  const paneStreamId = useChatStore(
    useCallback((state) => state.panes[paneId]?.streamId ?? null, [paneId])
  );
  // Prefer the pane's own streamId once a turn is live; fall back to the
  // override (the URL session id) so we still receive frames after a fresh
  // navigation, before the user has typed anything.
  const targetStreamId = paneStreamId ?? streamIdOverride ?? null;
  const cleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    if (!targetStreamId) return;
    const isCurrentTurn = () => {
      const pane = useChatStore.getState().getPaneState(paneId);
      return pane.turnId === turnId && pane.streamId === targetStreamId && pane.completion === null;
    };

    if (USE_TAURI_TRANSPORT) {
      const addStreamLineToPane = useChatStore.getState().addStreamLineToPane;
      const completePane = useChatStore.getState().completePane;
      const setPaneError = useChatStore.getState().setPaneError;
      let cancelled = false;

      const setupListeners = async () => {
        const { listen } = await import("@tauri-apps/api/event");
        if (cancelled) return;

        const unlistenOutput = await listen<string>(
          `chat-output:${targetStreamId}`,
          (event) => {
            if (!cancelled && isCurrentTurn()) {
              addStreamLineToPane(paneId, event.payload);
            }
          }
        );
        if (cancelled) {
          unlistenOutput();
          return;
        }

        const unlistenError = await listen<string>(
          `chat-error:${targetStreamId}`,
          (event) => {
            if (!cancelled && isCurrentTurn() && event.payload && isActualChatError(event.payload)) {
              setPaneError(paneId, event.payload);
            }
          }
        );
        if (cancelled) {
          unlistenOutput();
          unlistenError();
          return;
        }

        const unlistenComplete = await listen<string>(
          `chat-complete:${targetStreamId}`,
          (event) => {
            if (!cancelled && isCurrentTurn()) {
              completePane(paneId, targetStreamId, turnId, chatCompletionSucceeded(event.payload));
            }
          }
        );
        if (cancelled) {
          unlistenOutput();
          unlistenError();
          unlistenComplete();
          return;
        }

        cleanupRef.current = () => {
          unlistenOutput();
          unlistenError();
          unlistenComplete();
        };
      };

      void setupListeners();

      return () => {
        cancelled = true;
        if (cleanupRef.current) {
          cleanupRef.current();
          cleanupRef.current = null;
        }
      };
    }

    const unsubscribe = subscribeToChatWebSocketMessages((rawMessage) => {
      handlePaneWebChatMessage(paneId, targetStreamId, turnId, rawMessage);
    });

    return () => {
      unsubscribe();
    };
  }, [paneId, targetStreamId, turnId]);
}

const REPAIR_HINT_HIDDEN_KEY = "asv.hideThinkingRepairHint";

function readRepairHintHidden(): boolean {
  try {
    return localStorage.getItem(REPAIR_HINT_HIDDEN_KEY) === "true";
  } catch {
    return false;
  }
}

function writeRepairHintHidden(): void {
  try {
    localStorage.setItem(REPAIR_HINT_HIDDEN_KEY, "true");
  } catch { /* preference storage unavailable: hide for this page only */ }
}

export function MessagesPage() {
  const { t } = useTranslation();
  const params = useParams();
  const location = useLocation();
  const projectId = params.projectId || "";
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const scrollToMessageId = readMessageTarget(location.search, location.hash);
  const matchedOnly = searchParams.get("matchedOnly") === "1";

  // React Router already decodes the wildcard param. Decoding again corrupts
  // paths that legitimately contain "%" (e.g. Grok's URL-encoded cwd dirs).
  const filePath = params["*"] || "";

  const {
    source,
    messages,
    messagesLoading,
    messagesError,
    messagesHasMore,
    messagesHasNewer,
    olderPageFailed,
    newerPageFailed,
    messagesTotal,
    loadedStart,
    loadedEnd,
    selectSession,
    selectProject,
    loadMoreMessages,
    loadNewerMessages,
    jumpToMessageIndex,
    sessions,
    projects,
    searchResults,
    showTimestamp,
    showModel,
    timeZone,
    toggleTimestamp,
    toggleModel,
    refreshInBackground,
  } = useAppStore(
    useShallow((state) => ({
      source: state.source,
      messages: state.messages,
      messagesLoading: state.messagesLoading,
      messagesError: state.messagesError,
      messagesHasMore: state.messagesHasMore,
      messagesHasNewer: state.messagesHasNewer,
      olderPageFailed: state.olderPageFailed,
      newerPageFailed: state.newerPageFailed,
      messagesTotal: state.messagesTotal,
      loadedStart: state.loadedStart,
      loadedEnd: state.loadedEnd,
      selectSession: state.selectSession,
      selectProject: state.selectProject,
      loadMoreMessages: state.loadMoreMessages,
      loadNewerMessages: state.loadNewerMessages,
      jumpToMessageIndex: state.jumpToMessageIndex,
      sessions: state.sessions,
      projects: state.projects,
      searchResults: state.searchResults,
      showTimestamp: state.showTimestamp,
      showModel: state.showModel,
      timeZone: state.timeZone,
      toggleTimestamp: state.toggleTimestamp,
      toggleModel: state.toggleModel,
      refreshInBackground: state.refreshInBackground,
    })),
  );
  // In-app continue only drives the local Claude / Codex CLIs.
  const supportsInlineChat = sourceSupportsInlineChat(source);
  // Grok / Gemini / Antigravity CLI resume only via the CLI command;
  // Antigravity IDE conversations cannot be resumed from a terminal.
  const supportsResume = sessionSupportsResume(source, filePath);
  // Antigravity IDE conversations: show resume disabled with the reason.
  const ideSession = isAntigravityIdeSession(source, filePath);

  const containerRef = useRef<HTMLDivElement>(null);
  const bottomRef = useRef<HTMLDivElement>(null);
  const chatInputRef = useRef<ChatInputHandle>(null);
  const [showScrollDown, setShowScrollDown] = useState(false);
  const [showScrollUp, setShowScrollUp] = useState(false);
  const scrollButtonStateRef = useRef({ showScrollDown: false, showScrollUp: false });
  // Current reading position as a 0–100% of the whole session (not just the
  // loaded window). Drives the right-side position rail thumb.
  const [positionPercent, setPositionPercent] = useState(0);
  const positionPercentRef = useRef(0);
  const [initialScrollDone, setInitialScrollDone] = useState(false);
  const prevScrollHeightRef = useRef<number>(0);
  const isLoadingOlderRef = useRef(false);
  const scrolledTargetRef = useRef<string | null>(null);
  const sessionLoadRef = useRef<Promise<void>>(Promise.resolve());
  const [targetRetry, setTargetRetry] = useState(0);
  const [targetState, setTargetState] = useState<
    | { status: "idle" }
    | { status: "loading" }
    | { status: "missing" }
    | { status: "error"; message: string }
    | { status: "found"; messageIndex: number; generation: number }
  >({ status: "idle" });
  const [expandVersion, setExpandVersion] = useState(0);
  const [allExpanded, setAllExpanded] = useState<boolean>(
    () => localStorage.getItem("messagesAllExpanded") !== "false"
  );
  const setAllExpandedPersist = useCallback((next: boolean) => {
    setAllExpanded(next);
    localStorage.setItem("messagesAllExpanded", String(next));
  }, []);
  const expansion = useMemo(() => ({ expanded: allExpanded, version: expandVersion }), [allExpanded, expandVersion]);
  const [splitFilePaths, setSplitFilePaths] = useState<string[]>([]);
  const [showSplitPicker, setShowSplitPicker] = useState(false);
  const [loadingAll, setLoadingAll] = useState(false);
  const loadAllAbortRef = useRef<AbortController | null>(null);
  const [splitDirection, setSplitDirection] = useState<SplitDirection>("horizontal");
  const [viewMode, setViewMode] = useState<"messages" | "thread" | "trajectory">("messages");
  const [findOpen, setFindOpen] = useState(false);
  const [reader, setReader] = useState(readSettings);
  const [focus, setFocus] = useState(false);
  const [firstVisible, setFirstVisible] = useState(0);
  const [readingIndex, setReadingIndex] = useState<number>();
  const positionKey = JSON.stringify([getActiveNodeId(), source, filePath]);
  const saved = useMemo(() => readPosition(positionKey), [positionKey]);
  const reflow = useRef<ReadingPosition | null>(null);
  const rememberLayout = useCallback(() => {
    if (containerRef.current) reflow.current = visiblePosition(containerRef.current, !messagesHasNewer);
  }, [messagesHasNewer]);
  const toggleFocus = useCallback(() => {
    rememberLayout();
    setFocus((previous) => !previous);
  }, [rememberLayout]);
  useLayoutEffect(() => {
    if (reflow.current && containerRef.current) alignPosition(containerRef.current, reflow.current);
    reflow.current = null;
  }, [reader, focus]);
  useEffect(() => {
    try { localStorage.setItem(preferenceKey, JSON.stringify(reader)); } catch { /* optional */ }
  }, [reader]);
  useEffect(() => setFocus(false), [positionKey, viewMode]);
  const [find, setFind] = useState<FindSelection | null>(null);
  const [findFailed, setFindFailed] = useState(false);
  const findInput = useRef<HTMLInputElement>(null);
  const findButton = useRef<HTMLButtonElement>(null);
  const pendingFind = useRef<FindSelection | null>(null);
  const findJump = useRef<AbortController | null>(null);
  const selectFind = useCallback((selection: FindSelection | null) => {
    pendingFind.current = selection;
    findJump.current?.abort();
    findJump.current = null;
    setFindFailed(false);
    setFind(selection);
  }, []);
  const closeFind = useCallback(() => {
    setFindOpen(false);
    selectFind(null);
  }, [selectFind]);
  useEffect(() => {
    closeFind();
    return () => findJump.current?.abort();
  }, [source, filePath, viewMode, closeFind]);

  const openFind = useCallback(() => {
    if (matchedOnly) {
      const next = new URLSearchParams(searchParams);
      next.delete("matchedOnly");
      next.delete("scrollTo");
      setSearchParams(next, { replace: true });
    }
    setFindOpen(true);
    findInput.current?.focus();
    findInput.current?.select();
  }, [matchedOnly, searchParams, setSearchParams]);

  useEffect(() => {
    if (viewMode !== "messages" || !filePath) return;
    const handleKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "f") {
        event.preventDefault();
        openFind();
      } else if (findOpen && event.key === "Escape") {
        event.preventDefault();
        closeFind();
        findButton.current?.focus();
      } else if (focus && event.key === "Escape") {
        toggleFocus();
      }
    };
    window.addEventListener("keydown", handleKey);
    return () => window.removeEventListener("keydown", handleKey);
  }, [filePath, viewMode, findOpen, openFind, closeFind, focus, toggleFocus]);

  // Wait for any in-flight page, then navigate only the latest selection.
  // Do not pull the reader back when they manually scroll away from a hit.
  useLayoutEffect(() => {
    if (!find || pendingFind.current !== find || messagesLoading || !initialScrollDone) return;
    const state = useAppStore.getState();
    if (state.selectedFilePath !== filePath || state.source !== source) return;
    const index = find.active.messageIndex;
    if (index < loadedStart || index >= loadedEnd) {
      if (findJump.current || index >= messagesTotal) {
        pendingFind.current = null;
        setFindFailed(true);
        return;
      }
      loadAllAbortRef.current?.abort();
      isLoadingOlderRef.current = false;
      findJump.current = new AbortController();
      void jumpToMessageIndex(index, findJump.current.signal);
      return;
    }
    const frame = requestAnimationFrame(() => {
      if (pendingFind.current !== find) return;
      const mark = containerRef.current?.querySelector('[data-find-active="true"]');
      mark?.scrollIntoView({ block: "center", inline: "nearest" });
      pendingFind.current = null;
      setFindFailed(!mark);
    });
    return () => cancelAnimationFrame(frame);
  }, [find, source, filePath, messagesLoading, initialScrollDone, messagesTotal, loadedStart, loadedEnd, jumpToMessageIndex]);
  const [tocCollapsed, setTocCollapsed] = useState<boolean>(
    () => localStorage.getItem("messageTocCollapsed") !== "false"
  );
  const handleToggleToc = useCallback((next: boolean) => {
    setTocCollapsed(next);
    localStorage.setItem("messageTocCollapsed", String(next));
  }, []);
  const [questionIndex, setQuestionIndex] = useState<QuestionIndexEntry[]>([]);
  const mainPaneId = useMemo(() => getMessagesPaneId(filePath), [filePath]);
  const sendAfterCancel = useChatPageLifecycle(mainPaneId, `${source}:${filePath}`);
  const activePaneId = useChatStore((state) => state.activePaneId);

  // Chat store for inline continue-chat
  const {
    availableClis,
    detectCli,
    continueExistingChatInPane,
    cancelPane,
    setPaneProjectPath,
    setPaneModel,
    setPaneSource,
    setActivePane,
    fetchModelList: fetchChatModelList,
  } = useChatStore(
    useShallow((state) => ({ availableClis: state.availableClis, detectCli: state.detectCli, continueExistingChatInPane: state.continueExistingChatInPane, cancelPane: state.cancelPane, setPaneProjectPath: state.setPaneProjectPath, setPaneModel: state.setPaneModel, setPaneSource: state.setPaneSource, setActivePane: state.setActivePane, fetchModelList: state.fetchModelList })),
  );
  const mainChatPane = useChatStore(useCallback((state) => state.panes[mainPaneId], [mainPaneId]));

  const session = sessions.find((s) => s.filePath === filePath);
  const searchHit = searchResults.find((r) => r.filePath === filePath);
  const project = projects.find((p) => p.id === projectId);
  const createdFork = location.state?.forkResult?.newFilePath === filePath ? location.state.forkResult : null;
  const resolvedSessionId = session?.sessionId || searchHit?.sessionId || createdFork?.newSessionId || null;
  const resolvedSessionTitle =
    session?.alias ||
    session?.threadName ||
    session?.firstPrompt ||
    searchHit?.alias ||
    searchHit?.firstPrompt ||
    resolvedSessionId ||
    "Session";

  const chatProjectPath =
    session?.projectPath ||
    session?.cwd ||
    createdFork?.projectPath ||
    project?.displayPath ||
    (source !== "claude" ? searchHit?.projectId : "") ||
    "";

  usePaneChatStream(mainPaneId, resolvedSessionId);
  const cliAvailable = supportsInlineChat && availableClis.some((cli) => cli.cliType === source);
  const [editingSession, setEditingSession] = useState(false);
  const [repairOpen, setRepairOpen] = useState(false);
  const [emptyThinkingCount, setEmptyThinkingCount] = useState(0);
  const [repairHintDismissed, setRepairHintDismissed] = useState(false);
  const [repairHintHidden, setRepairHintHidden] = useState(readRepairHintHidden);

  // Empty thinking blocks make many relays reject a resumed session; hint at
  // the repair. Cheap for sessions without thinking (backend fast path).
  useEffect(() => {
    setEmptyThinkingCount(0);
    setRepairHintDismissed(false);
    if (source !== "claude" || !filePath || repairHintHidden) return;
    let alive = true;
    api.repairSessionThinking(source, filePath, "empty", false)
      .then((report) => { if (alive) setEmptyThinkingCount(report.emptyThinkingBlocks); })
      .catch(() => { /* the hint is optional; the dialog reports errors */ });
    return () => { alive = false; };
  }, [source, filePath, repairHintHidden]);

  // Detect CLI and set chat context on mount
  useEffect(() => {
    detectCli();
  }, [detectCli]);

  // Sync source from appStore into chatStore, then refresh model list
  useEffect(() => {
    setActivePane(mainPaneId);
    if (sourceSupportsInlineChat(source)) {
      setPaneSource(mainPaneId, source);
      fetchChatModelList(mainPaneId);
    }
  }, [fetchChatModelList, mainPaneId, setActivePane, setPaneSource, source]);

  // Extract the model used in this historical session
  const sessionModel = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i].role === "assistant" && messages[i].model) {
        return messages[i].model!;
      }
    }
    return null;
  }, [messages]);
  const chatMessages = mainChatPane?.messages ?? [];
  const chatStreaming = mainChatPane?.isStreaming ?? false;
  const chatError = mainChatPane?.error ?? null;
  const chatModel = mainChatPane?.model ?? sessionModel ?? "";
  const refreshChatHistory = useCallback(
    () => refreshInBackground(true, false, { reason: "chat-complete" }),
    [refreshInBackground],
  );
  useChatHistoryHandoff(mainPaneId, mainChatPane, {
    source, filePath, messages, total: messagesTotal, loadedStart, loading: messagesLoading,
  }, refreshChatHistory);

  useEffect(() => {
    setPaneProjectPath(mainPaneId, chatProjectPath);
  }, [chatProjectPath, mainPaneId, setPaneProjectPath]);

  // Set chat model from the historical session's model when entering a session
  const modelInitRef = useRef<string>("");
  useEffect(() => {
    const modelInitKey = `${source}:${filePath}`;
    if (sessionModel && modelInitRef.current !== modelInitKey) {
      modelInitRef.current = modelInitKey;
      setPaneModel(mainPaneId, sessionModel);
    }
  }, [filePath, mainPaneId, sessionModel, setPaneModel, source]);

  useEffect(() => {
    if (!filePath) return;
    let cancelled = false;
    setInitialScrollDone(false);
    setReadingIndex(undefined);
    setFirstVisible(0);
    setViewMode("messages");
    scrollButtonStateRef.current = { showScrollDown: false, showScrollUp: false };
    setShowScrollDown(false);
    setShowScrollUp(false);
    scrolledTargetRef.current = null;

    const load = async () => {
      // 从搜索跳转时 sessions 可能持有其他项目数据，需先加载正确的项目会话列表
      if (projectId && !sessions.some(s => s.filePath === filePath)) {
        await selectProject(projectId);
      }
      if (!cancelled) {
        await selectSession(filePath);
      }
    };
    sessionLoadRef.current = load();

    return () => {
      cancelled = true;
    };
  }, [filePath, source, projectId]);

  useEffect(() => {
    if (!filePath) {
      setQuestionIndex([]);
      return;
    }

    let cancelled = false;
    setQuestionIndex([]);
    void api.getQuestionIndex(source, filePath)
      .then((entries) => {
        if (!cancelled) setQuestionIndex(entries);
      })
      .catch((error) => {
        console.error("Failed to load question index:", error);
      });

    return () => {
      cancelled = true;
    };
  }, [filePath, source]);

  useEffect(() => {
    scrolledTargetRef.current = null;
    if (!scrollToMessageId || !filePath) {
      setTargetState({ status: "idle" });
      return;
    }
    const controller = new AbortController();
    setTargetState({ status: "loading" });
    setViewMode("messages");
    isLoadingOlderRef.current = false;
    void (async () => {
      await sessionLoadRef.current;
      if (controller.signal.aborted) return;
      const current = useAppStore.getState();
      if (current.source !== source || current.selectedFilePath !== filePath) return;
      const result = await navigateToMessage(
        useAppStore.getState,
        api.getMessageLocation,
        scrollToMessageId,
        controller.signal,
      );
      if (!controller.signal.aborted) {
        setTargetState(result.status === "cancelled" ? { status: "idle" } : result);
      }
    })().catch((error) => {
      if (!controller.signal.aborted) {
        setTargetState({ status: "error", message: error instanceof Error ? error.message : String(error) });
      }
    });
    return () => controller.abort();
  }, [source, filePath, projectId, scrollToMessageId, matchedOnly, targetRetry]);

  // Explicit deep links take precedence over the reader's saved position.
  useEffect(() => {
    if (!initialScrollDone && messages.length > 0 && !messagesLoading) {
      const state = useAppStore.getState();
      if (state.selectedFilePath !== filePath || state.source !== source || state.messagesLoading) return;
      if (scrollToMessageId) {
        setInitialScrollDone(true);
        return;
      }
      const resume = saved && !saved.bottom && saved.index < messagesTotal ? saved : null;
      if (resume && readingIndex !== resume.index) {
        setReadingIndex(resume.index);
        if (resume.index < loadedStart || resume.index >= loadedEnd) void jumpToMessageIndex(resume.index);
        return;
      }
      const frame = requestAnimationFrame(() => {
        const viewport = containerRef.current;
        if (viewport) {
          if (resume && !messagesError) alignPosition(viewport, resume);
          else viewport.scrollTop = viewport.scrollHeight;
        }
        setInitialScrollDone(true);
      });
      return () => cancelAnimationFrame(frame);
    }
  }, [messages, messagesLoading, initialScrollDone, scrollToMessageId, filePath, source, saved, readingIndex,
    messagesTotal, loadedStart, loadedEnd, jumpToMessageIndex, messagesError]);

  useEffect(() => {
    const viewport = containerRef.current;
    if (!viewport || viewMode !== "messages" || !initialScrollDone || matchedOnly) return;
    let frame = 0;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let latest: ReadingPosition | null = null;
    function flush() {
      if (latest) savePosition(positionKey, latest);
      latest = null;
      timer = undefined;
    }
    const track = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        const state = useAppStore.getState();
        if (state.messagesLoading || state.selectedFilePath !== filePath || state.source !== source) return;
        const position = visiblePosition(viewport, !state.messagesHasNewer);
        if (!position) return;
        setFirstVisible(position.index);
        if (findOpen || targetState.status === "loading") return;
        latest = position;
        timer ??= setTimeout(flush, 500);
      });
    };
    track();
    viewport.addEventListener("scroll", track);
    window.addEventListener("pagehide", flush);
    return () => {
      viewport.removeEventListener("scroll", track);
      window.removeEventListener("pagehide", flush);
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      flush();
    };
  }, [positionKey, source, filePath, viewMode, initialScrollDone, matchedOnly, findOpen, targetState.status, messages, reader.mode]);

  // Every role has an absolute index anchor, including deferred messages.
  useEffect(() => {
    if (!scrollToMessageId || targetState.status !== "found" || messagesLoading || viewMode !== "messages") return;
    if (scrolledTargetRef.current === scrollToMessageId) return;
    let secondFrame = 0;
    let highlightTimer: ReturnType<typeof setTimeout> | undefined;
    let element: Element | null | undefined;
    const firstFrame = requestAnimationFrame(() => {
      secondFrame = requestAnimationFrame(() => {
        const current = useAppStore.getState();
        if (current.source !== source || current.selectedFilePath !== filePath || current.messagesGeneration !== targetState.generation) return;
        element = containerRef.current?.querySelector(`[data-message-index="${targetState.messageIndex}"]`);
        if (!element) return;
        scrolledTargetRef.current = scrollToMessageId;
        element.scrollIntoView({ behavior: "smooth", block: "center" });
        element.classList.add("ring-2", "ring-warning/50", "rounded-lg");
        highlightTimer = setTimeout(() => element?.classList.remove("ring-2", "ring-warning/50", "rounded-lg"), 2000);
      });
    });
    return () => {
      cancelAnimationFrame(firstFrame);
      cancelAnimationFrame(secondFrame);
      clearTimeout(highlightTimer);
      element?.classList.remove("ring-2", "ring-warning/50", "rounded-lg");
    };
  }, [source, filePath, scrollToMessageId, targetState, messagesLoading, viewMode]);

  // Preserve scroll position after prepending older messages
  useEffect(() => {
    if (isLoadingOlderRef.current && !messagesLoading && containerRef.current) {
      const newScrollHeight = containerRef.current.scrollHeight;
      const addedHeight = newScrollHeight - prevScrollHeightRef.current;
      containerRef.current.scrollTop += addedHeight;
      isLoadingOlderRef.current = false;
    }
  }, [messages, messagesLoading]);

  const requestOlderMessages = useCallback(() => {
    if (!containerRef.current || messagesLoading || !messagesHasMore) return;
    isLoadingOlderRef.current = true;
    prevScrollHeightRef.current = containerRef.current.scrollHeight;
    void loadMoreMessages();
  }, [loadMoreMessages, messagesHasMore, messagesLoading]);

  // Fill both sides of a restored or jumped-to window.
  // The button is intentionally manual (not auto on mount) since very long
  // sessions can be 10k+ messages and rendering them all is expensive.
  const handleLoadAll = useCallback(async () => {
    if (loadAllAbortRef.current) {
      // Second click cancels an in-flight load-all run.
      loadAllAbortRef.current.abort();
      return;
    }
    const controller = new AbortController();
    loadAllAbortRef.current = controller;
    setLoadingAll(true);
    try {
      await loadAllMessages(useAppStore.getState, controller.signal);
    } finally {
      if (loadAllAbortRef.current === controller) {
        loadAllAbortRef.current = null;
        setLoadingAll(false);
      }
    }
  }, []);

  useEffect(() => {
    setLoadingAll(false);
    return () => {
      loadAllAbortRef.current?.abort();
      loadAllAbortRef.current = null;
    };
  }, [source, filePath]);

  const updateScrollButtonState = useCallback((nextShowScrollUp: boolean, nextShowScrollDown: boolean) => {
    const current = scrollButtonStateRef.current;

    if (current.showScrollUp !== nextShowScrollUp) {
      current.showScrollUp = nextShowScrollUp;
      setShowScrollUp(nextShowScrollUp);
    }

    if (current.showScrollDown !== nextShowScrollDown) {
      current.showScrollDown = nextShowScrollDown;
      setShowScrollDown(nextShowScrollDown);
    }
  }, []);

  const requestNewerMessages = useCallback(() => {
    if (!containerRef.current || messagesLoading || !messagesHasNewer) return;
    void loadNewerMessages();
  }, [loadNewerMessages, messagesHasNewer, messagesLoading]);

  // A whole page of tools can collapse to a single line. Fill a short
  // viewport gradually, leaving manual controls for extremely sparse logs.
  const autoFill = useRef(0);
  useEffect(() => { autoFill.current = 0; }, [positionKey, reader.mode, find, viewMode]);
  useEffect(() => {
    const viewport = containerRef.current;
    if (!viewport || matchedOnly || viewMode !== "messages" || !initialScrollDone) return;
    // When an entire run is hidden there may be no scrollbar to move.
    const advance = (event: WheelEvent) => {
      if (!event.deltaY || event.ctrlKey || viewport.scrollHeight > viewport.clientHeight + 24 ||
        loadingAll || pendingFind.current || useAppStore.getState().messagesLoading) return;
      autoFill.current = 0;
      if (event.deltaY < 0 && !olderPageFailed) requestOlderMessages();
      if (event.deltaY > 0 && !newerPageFailed) requestNewerMessages();
    };
    viewport.addEventListener("wheel", advance, { passive: true });
    return () => viewport.removeEventListener("wheel", advance);
  }, [initialScrollDone, matchedOnly, viewMode, loadingAll, olderPageFailed, newerPageFailed, requestOlderMessages, requestNewerMessages]);
  useEffect(() => {
    if (!initialScrollDone || messagesLoading || loadingAll || matchedOnly || pendingFind.current ||
      viewMode !== "messages" || targetState.status === "loading" || !messages.length) return;
    const frame = requestAnimationFrame(() => {
      const viewport = containerRef.current;
      if (!viewport || viewport.clientHeight === 0) return;
      if (viewport.scrollHeight > viewport.clientHeight + 24) {
        autoFill.current = 0;
        return;
      }
      if (autoFill.current >= 6) return;
      autoFill.current++;
      if (messagesHasMore && !olderPageFailed) requestOlderMessages();
      else if (messagesHasNewer && !newerPageFailed) requestNewerMessages();
    });
    return () => cancelAnimationFrame(frame);
  }, [initialScrollDone, messagesLoading, loadingAll, matchedOnly, viewMode, targetState.status, messages,
    messagesHasMore, olderPageFailed, requestOlderMessages, messagesHasNewer, newerPageFailed, requestNewerMessages, reader.mode]);

  const handleScroll = useCallback(() => {
    if (!containerRef.current) return;
    const { scrollTop, scrollHeight, clientHeight } = containerRef.current;
    const nextShowScrollDown = scrollHeight - scrollTop - clientHeight > 400;
    const nextShowScrollUp = scrollTop > 400;

    updateScrollButtonState(nextShowScrollUp, nextShowScrollDown);

    // Map scroll position within the loaded window to an absolute position in
    // the whole session, so the rail thumb reflects where we really are.
    if (messagesTotal > 0) {
      const scrollFrac =
        scrollHeight > clientHeight ? scrollTop / (scrollHeight - clientHeight) : 0;
      const absIdx = loadedStart + scrollFrac * Math.max(0, loadedEnd - loadedStart - 1);
      const nextPct = Math.max(0, Math.min(100, (absIdx / Math.max(1, messagesTotal - 1)) * 100));
      if (Math.abs(nextPct - positionPercentRef.current) >= 0.5) {
        positionPercentRef.current = nextPct;
        setPositionPercent(nextPct);
      }
    }

    if (matchedOnly || pendingFind.current || loadingAll || !initialScrollDone || targetState.status === "loading") return;

    // Load older messages when scrolling near top
    const canScroll = scrollHeight > clientHeight + 24;
    if (!messagesLoading && !olderPageFailed && messagesHasMore && canScroll && scrollTop < 200) {
      requestOlderMessages();
    }
    // Load newer messages when scrolling near bottom (and we're not at the
    // tail — happens after a TOC jump that placed the window mid-session).
    const distanceFromBottom = scrollHeight - scrollTop - clientHeight;
    if (!messagesLoading && !newerPageFailed && messagesHasNewer && distanceFromBottom < 200) {
      requestNewerMessages();
    }
  }, [
    matchedOnly,
    loadingAll,
    initialScrollDone,
    targetState.status,
    messagesHasMore,
    messagesHasNewer,
    olderPageFailed,
    newerPageFailed,
    messagesLoading,
    requestOlderMessages,
    requestNewerMessages,
    updateScrollButtonState,
    messagesTotal,
    loadedStart,
    loadedEnd,
  ]);

  const scrollToBottom = () => {
    bottomRef.current?.scrollIntoView({ behavior: "smooth" });
  };

  const scrollToTop = () => {
    containerRef.current?.scrollTo({ top: 0, behavior: "smooth" });
  };

  // Jump to a percentage of the whole session. Reuses the windowed
  // `jumpToMessageIndex`, so only a small slice around the target is loaded —
  // fast even for very long sessions, and keeps the DOM small.
  const handleJumpToPercent = useCallback(
    async (percent: number) => {
      const total = useAppStore.getState().messagesTotal;
      if (total <= 0) return;
      const p = Math.max(0, Math.min(100, percent));
      const target = Math.round((p / 100) * (total - 1));
      // Optimistically move the thumb so the rail feels responsive.
      positionPercentRef.current = p;
      setPositionPercent(p);
      const pendingJump = jumpToMessageIndex(target);
      const generation = useAppStore.getState().messagesGeneration;
      await pendingJump;
      // Wait for the new window to render, then position the viewport. 0%/100%
      // snap to the exact top/bottom; mid-session lands on the target (the
      // window is centered on it).
      requestAnimationFrame(() => {
        requestAnimationFrame(() => {
          if (useAppStore.getState().messagesGeneration !== generation) return;
          const viewport = containerRef.current;
          if (!viewport) return;
          if (p <= 0) {
            viewport.scrollTo({ top: 0, behavior: "smooth" });
            return;
          }
          if (p >= 100) {
            viewport.scrollTo({ top: viewport.scrollHeight, behavior: "smooth" });
            return;
          }
          const { loadedStart: ls, loadedEnd: le } = useAppStore.getState();
          const span = Math.max(1, le - ls);
          const rel = Math.max(0, Math.min(1, (target - ls) / span));
          const maxScroll = Math.max(0, viewport.scrollHeight - viewport.clientHeight);
          viewport.scrollTo({ top: rel * maxScroll, behavior: "smooth" });
        });
      });
    },
    [jumpToMessageIndex]
  );

  const displayedWindow = useMemo(() => {
    if (!matchedOnly || !scrollToMessageId) return { messages, offset: loadedStart };
    return getFocusedMessageWindow(messages, loadedStart, scrollToMessageId);
  }, [messages, loadedStart, matchedOnly, scrollToMessageId]);

  useLayoutEffect(() => {
    if (!PERF_DIAGNOSTICS_ENABLED || messages.length === 0) return;
    const pendingCommit = consumePendingMessageCommit();
    if (!pendingCommit) return;

    const committedAt = performance.now();
    const viewport = containerRef.current;
    const commonFields = {
      requestId: pendingCommit.requestId,
      stage: pendingCommit.stage,
      loadedStart,
      loadedEnd,
      total: messagesTotal,
      ...getMessagesPerfFields(messages),
      ...getBrowserPerfSnapshot(viewport),
    };
    recordPerfDiagnostic(
      "messages.dom_committed",
      committedAt - pendingCommit.responseAt,
      commonFields,
    );

    let secondFrame = 0;
    const firstFrame = requestAnimationFrame(() => {
      secondFrame = requestAnimationFrame(() => {
        if (!viewport?.isConnected) return;
        recordPerfDiagnostic(
          "messages.paint_ready",
          performance.now() - committedAt,
          {
            ...commonFields,
            ...getBrowserPerfSnapshot(viewport),
          },
        );
      });
    });

    return () => {
      cancelAnimationFrame(firstFrame);
      if (secondFrame) cancelAnimationFrame(secondFrame);
    };
  }, [loadedEnd, loadedStart, messages, messagesTotal]);

  const questionNumbers = useMemo(() => new Map(questionIndex.map((entry, i) => [entry.messageIndex, i])), [questionIndex]);

  const questionTocItems = useMemo(
    () => questionIndex.map((question, index) => ({
      id: question.messageId,
      index,
      preview: question.preview || t("（用户消息）"),
      timestamp: question.timestamp ? formatTime(question.timestamp, timeZone) : null,
    })),
    [questionIndex, timeZone, t],
  );

  const currentQuestion = currentQuestionAt(questionIndex, displayedWindow, firstVisible);
  const activeQuestion = questionTocItems[currentQuestion];
  const activeUserMsgId = activeQuestion?.id ?? null;

  const handleQuestionSelect = useCallback(async (messageId: string) => {
    if (useAppStore.getState().messagesLoading) return;
    const question = questionIndex.find((entry) => entry.messageId === messageId);
    if (!question) return;

    setViewMode("messages");

    const current = useAppStore.getState();
    setReadingIndex(question.messageIndex);
    const pendingJump = question.messageIndex >= current.loadedStart && question.messageIndex < current.loadedEnd
      ? Promise.resolve() : jumpToMessageIndex(question.messageIndex);
    const generation = useAppStore.getState().messagesGeneration;
    await pendingJump;
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        if (useAppStore.getState().messagesGeneration !== generation) return;
        const element = containerRef.current?.querySelector(
          `[data-message-index="${question.messageIndex}"]`,
        );
        if (!element) return;
        element.scrollIntoView({ behavior: "smooth", block: "start" });
        element.classList.add("ring-2", "ring-primary/40", "rounded-lg");
        setTimeout(() => {
          element.classList.remove("ring-2", "ring-primary/40", "rounded-lg");
        }, 1200);
      });
    });
  }, [jumpToMessageIndex, questionIndex]);

  const assistantName = getAssistantName(source);


  const latestReply = useMemo(() => {
    if (chatMessages.length > 0) {
      for (let i = chatMessages.length - 1; i >= 0; i--) {
        if (chatMessages[i].role !== "assistant") continue;
        const firstText = chatMessages[i].content.find((block) => block.type === "text");
        return {
          key: `${chatMessages[i].id}:${chatMessages[i].timestamp}`,
          preview: firstText && "text" in firstText ? firstText.text.slice(0, 80) : t("有新回复"),
        };
      }
      return null;
    }

    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i].role !== "assistant") continue;
      const firstText = messages[i].content.find((block) => block.type === "text");
      return {
        key: `${messages[i].uuid ?? i}:${messages[i].timestamp}`,
        preview: firstText && "text" in firstText ? firstText.text.slice(0, 80) : t("有新回复"),
      };
    }

    return null;
  }, [messages, chatMessages, t]);

  const { unreadCount: unreadReplyCount, clear: clearUnreadReplies } = useReplyNotification(
    latestReply?.key ?? null,
    t("{{v0}} 有新回复", { v0: assistantName }),
    latestReply?.preview || t("点击查看最新消息")
  );

  // Drop the unread banner when the user navigates to a different session so
  // counts don't bleed across sessions.
  useEffect(() => {
    clearUnreadReplies();
  }, [filePath, clearUnreadReplies]);

  const { copied, copy: copyWithFeedback } = useCopyFeedback();

  useEffect(() => {
    if (filePath && resolvedSessionId && resolvedSessionTitle) {
      rememberSession({ source, projectId, filePath, title: resolvedSessionTitle });
    }
  }, [filePath, resolvedSessionId, resolvedSessionTitle, projectId, source]);

  const handleCopyCommand = async (e: React.MouseEvent) => {
    e.preventDefault();
    const command = resolvedSessionId ? getResumeCommand(source, resolvedSessionId, filePath) : "";
    if (!await copyWithFeedback(command)) {
      setResumeError(t("复制失败，请手动复制：{{v0}}", { v0: command }));
    }
  };

  const terminalShell = useAppStore((state) => state.terminalShell);

  const [resumeError, setResumeError] = useState<string | null>(null);

  const handleResume = async () => {
    if (!resolvedSessionId) return;
    setResumeError(null);
    if (USE_TAURI_TRANSPORT) {
      const path = session?.projectPath || session?.cwd || project?.displayPath || chatProjectPath;
      if (!path) return;
      try {
        await api.resumeSession(source, resolvedSessionId, path, filePath, terminalShell);
      } catch (err) {
        const msg = typeof err === "string" ? err : String(err);
        setResumeError(msg);
        setTimeout(() => setResumeError(null), 5000);
      }
    } else {
      const cmd = resolvedSessionId ? getResumeCommand(source, resolvedSessionId, filePath) : "";
      if (!await copyWithFeedback(cmd)) {
        setResumeError(t("复制失败，请手动复制：{{v0}}", { v0: cmd }));
      }
    }
  };

  // Auto-scroll when new chat messages arrive
  useEffect(() => {
    if (!findOpen && !focus && (chatMessages.length > 0 || chatStreaming)) {
      requestAnimationFrame(() => {
        bottomRef.current?.scrollIntoView({ behavior: "smooth" });
      });
    }
  }, [chatMessages, chatStreaming]);

  const handleSendChat = (prompt: string) => {
    if (!resolvedSessionId) return;
    continueExistingChatInPane(
      mainPaneId,
      resolvedSessionId,
      chatProjectPath,
      prompt,
      chatModel
    );
  };

  const handleSubmitAnswers = useCallback(async (answers: string) => {
    if (!resolvedSessionId || !chatProjectPath) return;
    await sendAfterCancel(() => {
      void continueExistingChatInPane(mainPaneId, resolvedSessionId, chatProjectPath, answers, chatModel);
    });
  }, [sendAfterCancel, chatModel, chatProjectPath, continueExistingChatInPane, mainPaneId, resolvedSessionId]);

  const availableSplitSessions = sessions.filter(
    (item) => item.filePath !== filePath && !splitFilePaths.includes(item.filePath)
  );
  const isSplitHorizontal = splitFilePaths.length > 0 && splitDirection === "horizontal";
  const splitScrollDrag = useHorizontalDragScroll(isSplitHorizontal);

  // Percentage-jump controls only make sense for long sessions and the main
  // (non-thread, non-matched-fragment) message view.
  const showJumpControls =
    viewMode === "messages" &&
    !matchedOnly &&
    splitFilePaths.length === 0 &&
    messagesTotal > JUMP_CONTROLS_MIN_TOTAL;
  const railMarkers = useMemo<RailMarker[]>(
    () =>
      messagesTotal > 0
        ? questionIndex.map((question, index) => ({
            id: question.messageId,
            // Same basis as positionPercent (absIdx / (total - 1)).
            percent: (question.messageIndex / Math.max(1, messagesTotal - 1)) * 100,
            preview: questionTocItems[index]?.preview ?? question.preview,
            timestamp: questionTocItems[index]?.timestamp ?? null,
          }))
        : [],
    [messagesTotal, questionIndex, questionTocItems],
  );
  const messageThread = (
    <MessageThread
      mode={reader.mode}
      questionNumbers={questionNumbers}
      readingIndex={readingIndex}
      messages={displayedWindow.messages}
      source={source}
      showTimestamp={showTimestamp}
      showModel={showModel}
      sessionId={resolvedSessionId ?? undefined}
      projectId={projectId}
      filePath={filePath}
      sessionTitle={resolvedSessionTitle}
      projectName={project?.shortName || projectId}
      projectPath={chatProjectPath}
      viewportRef={containerRef}
      priorityMessageId={scrollToMessageId}
      find={find}
      messageOffset={displayedWindow.offset}
    />
  );
  const measuredMessageThread = PERF_DIAGNOSTICS_ENABLED ? (
    <Profiler id="MessageThread" onRender={recordMessagesProfilerRender}>
      {messageThread}
    </Profiler>
  ) : (
    messageThread
  );

  return (
    <div className="message-workspace flex h-full min-h-0 flex-col relative overflow-hidden"
      data-focus={focus} data-mode={reader.mode} data-wrap={reader.wrap}
      style={{
        "--reading-size": reader.size + "px", "--reading-leading": reader.leading,
        "--reading-code": reader.code + "px",
        "--reading-width": { narrow: "42rem", medium: "54rem", wide: "68rem", full: "100%" }[reader.width],
        "--reading-gap": { compact: "0.625rem", normal: "1.375rem", loose: "2rem" }[reader.spacing],
      } as React.CSSProperties}>
      {/* Header */}
      <div className="reading-header shrink-0 border-b border-border bg-card px-4 py-2 flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-1 items-center gap-2 min-w-0 basis-60">
          <div className="min-w-0">
            {!focus && <Breadcrumbs
              items={[
                projectId.startsWith("<codex-direct>/")
                  ? { label: t("Codex 直连对话"), to: "/direct-chat" }
                  : { label: t("所有项目"), to: "/projects" },
                {
                  label: project?.shortName || projectId,
                  to: `/projects/${encodeURIComponent(projectId)}`,
                },
                { label: resolvedSessionTitle || t("会话") },
              ]}
            />}
            {focus && <p className="text-sm font-medium truncate">
              {resolvedSessionTitle}
            </p>}
            {!focus && <p className="text-xs text-muted-foreground flex items-center gap-1.5 flex-wrap">
              {messages.length < messagesTotal ? (
                <button
                  onClick={handleLoadAll}
                  disabled={!messagesHasMore && !messagesHasNewer && !loadingAll}
                  className="inline-flex items-center gap-1 rounded border border-border/60 bg-background/50 px-1.5 py-0.5 text-[11px] text-muted-foreground hover:text-foreground hover:bg-accent transition-colors disabled:opacity-60"
                  title={loadingAll ? t("点击中止加载") : t("点击一次性加载全部历史消息")}
                >
                  {loadingAll && <Loader2 className="w-3 h-3 animate-spin" />}
                  {t("已加载")}{messages.length} / {messagesTotal}
                  <span className="text-primary">{loadingAll ? t("·中止") : t("·加载全部")}</span>
                </button>
              ) : (
                <span>{messagesTotal} {t("条消息")}</span>
              )}
              {session?.gitBranch && <span>· {session.gitBranch}</span>}
              <span>· {assistantName}</span>
              {showJumpControls && (
                <>
                  <span className="text-border">·</span>
                  <JumpToPercentControl
                    onJump={handleJumpToPercent}
                    disabled={messagesLoading}
                  />
                </>
              )}
            </p>}
          </div>
        </div>
        <div className="reader-toolbar flex min-w-0 flex-wrap items-center gap-1">
          {!focus && (
            <div role="group" aria-label={t("阅读视图")} className="reader-views">
              <button aria-pressed={viewMode === "messages"} onClick={() => setViewMode("messages")}>{t("消息")}</button>
              <button aria-pressed={viewMode === "thread"} onClick={() => setViewMode("thread")}>{t("提问汇总")}</button>
              {source === "codex" && <button aria-pressed={viewMode === "trajectory"} onClick={() => setViewMode("trajectory")}>{t("轨迹")}</button>}
            </div>
          )}
          {viewMode === "messages" && <>
            <button ref={findButton} className="reader-tool" aria-expanded={findOpen}
              title={t("搜索当前对话 (Ctrl+F)")} aria-label={t("搜索当前对话")}
              onClick={findOpen ? closeFind : openFind}>
              <Search className="h-4 w-4" />
            </button>
            {questionTocItems.length > 0 && !matchedOnly && (
              <button id="message-directory-toggle" className="reader-tool gap-1" aria-expanded={!tocCollapsed}
                onClick={() => handleToggleToc(!tocCollapsed)} aria-label={t("提问目录")}
                title={`${t("提问目录")} · ${questionTocItems.length}`}>
                <ListTree className="h-4 w-4" />
                <span className="text-[11px] tabular-nums">{questionTocItems.length}</span>
              </button>
            )}
            <ReadingControls settings={reader} focus={focus} toggle={toggleFocus}
              change={(next) => { rememberLayout(); setReader(next); }}>
              {!focus && availableSplitSessions.length > 0 && (
                <button className="reader-tool" aria-expanded={showSplitPicker}
                  title={t("分屏查看其他会话")} aria-label={t("分屏查看其他会话")}
                  onClick={() => setShowSplitPicker((value) => !value)}>
                  <Columns2 className="h-4 w-4" />
                </button>
              )}
            </ReadingControls>
          </>}
          {!focus && <>
          <ActionMenu compact label={<Ellipsis className="h-4 w-4" />} title={t("更多操作")}>
            {viewMode === "messages" && <>
              <label><span>{t("消息时间")}</span><input type="checkbox" checked={showTimestamp} onChange={toggleTimestamp} /></label>
              <label><span>{t("模型名称")}</span><input type="checkbox" checked={showModel} onChange={toggleModel} /></label>
              <button onClick={() => { setAllExpandedPersist(true); setExpandVersion((v) => v + 1); }}><Rows3 className="h-4 w-4" />{t("展开全部消息")}</button>
              <button onClick={() => { setAllExpandedPersist(false); setExpandVersion((v) => v + 1); }}><ChevronsUpDown className="h-4 w-4" />{t("折叠全部消息")}</button>
              {splitFilePaths.length > 0 && <button onClick={() => setSplitDirection((prev) => prev === "horizontal" ? "vertical" : "horizontal")}><Columns2 className="h-4 w-4" />{splitDirection === "horizontal" ? t("改为上下分屏") : t("改为左右分屏")}</button>}
              <div className="my-1 border-t border-border" />
            </>}
            <p>{t("会话信息")}</p>
            {sourceSupportsStats(source) && filePath && <div className="px-3 py-2"><SessionCostBadge filePath={filePath} /></div>}
            {resolvedSessionId && <button onClick={() => setEditingSession(true)}><Tag className="h-4 w-4" />{t("编辑标签和别名")}</button>}
            {source === "claude" && filePath && <button onClick={() => setRepairOpen(true)}><Wrench className="h-4 w-4" />{t("修复 thinking 块")}</button>}
            {supportsResume && <button onClick={handleCopyCommand}><Copy className="h-4 w-4" />{copied ? t("已复制") : t("复制续聊命令")}</button>}
            {supportsResume && USE_TAURI_TRANSPORT && <button onClick={handleResume}><Play className="h-4 w-4" />{t("在终端打开")}</button>}
          </ActionMenu>
          {resolvedSessionId && cliAvailable ? (
            <button className="toolbar-primary" onClick={() => { setViewMode("messages"); requestAnimationFrame(() => chatInputRef.current?.focus()); }}><MessageSquare className="h-3.5 w-3.5" />{t("继续对话")}</button>
          ) : supportsResume && resolvedSessionId ? (
            <button
              className="toolbar-primary"
              onClick={handleResume}
              title={source === "antigravity" && antigravityGeminiDir(filePath)
                ? t("cc-switch API Key 供应商的会话：续聊前需在终端环境中设置该供应商的 GEMINI_API_KEY")
                : undefined}
            >{USE_TAURI_TRANSPORT ? <Play className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}{USE_TAURI_TRANSPORT ? t("终端续聊") : copied ? t("已复制") : t("复制续聊命令")}</button>
          ) : ideSession ? (
            <button
              type="button"
              className="toolbar-button cursor-not-allowed opacity-60"
              disabled
              aria-disabled="true"
              title={t("这是 Antigravity IDE 创建的会话，agy CLI 无法续聊，请在 Antigravity IDE 中打开")}
            ><Play className="h-3.5 w-3.5" />{t("IDE 会话，无法终端续聊")}</button>
          ) : null}
          </>}
        </div>
      </div>

      {findOpen && viewMode === "messages" && (
        <SessionFindBar key={mainPaneId} source={source} filePath={filePath} total={messagesTotal}
          inputRef={findInput} onSelect={selectFind} onClose={closeFind} jumpFailed={findFailed} />
      )}

      {showSplitPicker && !focus && viewMode === "messages" && availableSplitSessions.length > 0 && (
        <div className="mx-4 mt-2 rounded-lg border border-border bg-card shadow-sm max-w-md">
          <div className="px-3 py-2 text-xs text-muted-foreground border-b border-border">
            {t("选择要分屏查看的会话")}</div>
          <div className="max-h-56 overflow-y-auto">
            {availableSplitSessions.map((item) => (
              <button
                key={item.filePath}
                onClick={() => {
                  setSplitFilePaths((prev) => [...prev, item.filePath]);
                  setShowSplitPicker(false);
                }}
                className="w-full px-3 py-2 text-left hover:bg-accent transition-colors"
              >
                <div className="text-sm text-foreground truncate">
                  {item.alias || item.threadName || item.firstPrompt || item.sessionId}
                </div>
                <div className="text-xs text-muted-foreground mt-0.5">
                  {item.messageCount} {t("条消息")}</div>
              </button>
            ))}
          </div>
        </div>
      )}

      {targetState.status === "loading" && (
        <div role="status" className="mx-4 mt-2 flex items-center gap-2 text-sm text-muted-foreground">
          <Loader2 className="h-4 w-4 animate-spin" />{t("正在定位消息…")}
        </div>
      )}
      {(targetState.status === "missing" || targetState.status === "error") && (
        <div role="alert" className="mx-4 mt-2 flex items-center gap-2 rounded-lg border border-border p-3 text-sm">
          <span className="text-muted-foreground">{targetState.status === "missing" ? t("未找到目标消息，消息可能已被删除或会话已变更。") : t("消息定位失败：{{message}}", { message: targetState.message })}</span>
          <button onClick={() => setTargetRetry((value) => value + 1)} className="shrink-0 text-primary underline">{t("重试")}</button>
        </div>
      )}
      {olderPageFailed && messagesHasMore && (
        <div role="alert" className="mx-4 mt-2 flex items-center gap-2 text-sm text-destructive">
          {t("更早的消息加载失败")}
          <button onClick={requestOlderMessages} disabled={messagesLoading} className="shrink-0 text-primary underline">{t("重试")}</button>
        </div>
      )}
      {newerPageFailed && messagesHasNewer && (
        <div role="alert" className="mx-4 mt-2 flex items-center gap-2 text-sm text-destructive">
          {t("更新的消息加载失败")}
          <button onClick={requestNewerMessages} disabled={messagesLoading} className="shrink-0 text-primary underline">{t("重试")}</button>
        </div>
      )}
      {matchedOnly && scrollToMessageId && (
        <div className="mx-4 mt-2 flex items-center gap-2 rounded-lg border border-primary/20 bg-primary/5 px-4 py-2 text-sm">
          <span className="text-muted-foreground">{t("当前仅显示匹配消息片段")}</span>
          <button
            onClick={() => {
              const next = new URLSearchParams(searchParams);
              next.delete("matchedOnly");
              setSearchParams(next, { replace: true });
            }}
            className="text-primary hover:text-primary/80 transition-colors"
          >
            {t("显示全部消息")}</button>
        </div>
      )}

      {/* Load progress bar — only visible when not all messages are loaded */}
      {messagesHasMore && messages.length < messagesTotal && (
        <div className="h-0.5 bg-muted shrink-0">
          <div
            className="h-full bg-primary/40 transition-all duration-300"
            style={{ width: `${Math.round((messages.length / messagesTotal) * 100)}%` }}
          />
        </div>
      )}

      {/* Resume error toast */}
      {createdFork && (
        <div role="status" className="mx-4 mt-2 rounded-lg border border-primary/30 bg-primary/10 px-4 py-2 text-sm">
          <div>{t("已创建独立分叉，原会话保留。")}</div>
          {location.state.forkWarning && <div className="mt-1 text-destructive">{location.state.forkWarning}</div>}
          {(!USE_TAURI_TRANSPORT || location.state.forkWarning) && (
            <div className="mt-1 space-y-1">
              <div>{source === "grok" ? t("Grok 请使用下方命令续聊。") : t("可在下方继续对话，或使用命令续聊。")}{t("在会话所在机器的项目目录运行：")}</div>
              <div className="break-all text-xs text-muted-foreground">{createdFork.projectPath}</div>
              <code className="block select-all break-all font-mono text-xs">{resolvedSessionId ? getResumeCommand(source, resolvedSessionId, filePath) : ""}</code>
            </div>
          )}
        </div>
      )}
      {resumeError && (
        <div className="mx-4 mt-2 px-4 py-2 bg-destructive/10 border border-destructive/30 rounded-lg text-sm text-destructive">
          {resumeError}
        </div>
      )}
      {emptyThinkingCount > 0 && !repairHintDismissed && !repairHintHidden && (
        <div role="status" className="mx-4 mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 rounded-lg border border-warning/30 bg-warning/10 px-4 py-2 text-sm">
          <span className="min-w-0 flex-1 text-muted-foreground">
            {t("此会话含 {{n}} 个空 thinking 块，切换到部分中转站续聊时可能报 400（each thinking block must contain thinking）。", { n: emptyThinkingCount })}
          </span>
          <button onClick={() => setRepairOpen(true)} className="shrink-0 text-primary hover:text-primary/80">{t("修复")}</button>
          <button
            onClick={() => { writeRepairHintHidden(); setRepairHintHidden(true); }}
            className="shrink-0 text-muted-foreground hover:text-foreground"
          >{t("不再提示")}</button>
          <button aria-label={t("关闭")} onClick={() => setRepairHintDismissed(true)} className="shrink-0 text-muted-foreground hover:text-foreground">
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {/* Unread replies banner — accumulates while the page is hidden, shown on return */}
      {unreadReplyCount > 0 && (
        <div className="mx-4 mt-2 flex items-center gap-2 rounded-lg border border-primary/30 bg-primary/10 px-4 py-2 text-sm">
          <span className="text-primary">{t("期间收到{{v0}} 条新回复", { v0: unreadReplyCount })}</span>
          <button
            onClick={() => {
              clearUnreadReplies();
              scrollToBottom();
            }}
            className="ml-auto rounded px-2 py-0.5 text-xs text-primary hover:bg-primary/15 transition-colors"
          >
            {t("跳到底部")}</button>
          <button
            onClick={clearUnreadReplies}
            className="rounded px-2 py-0.5 text-xs text-muted-foreground hover:text-foreground hover:bg-accent transition-colors"
          >
            {t("关闭")}</button>
        </div>
      )}

      <ExpandAllProvider value={expansion}>
        <div className="relative flex-1 min-h-0 flex min-w-0">
          {viewMode === "messages" && questionTocItems.length > 0 && !matchedOnly && !tocCollapsed && (
            <>
            <button className="message-directory-backdrop" aria-label={t("关闭提问目录")} onClick={() => handleToggleToc(true)} />
            <div className="message-directory" onKeyDown={(event) => { if (event.key === "Escape") { handleToggleToc(true); document.getElementById("message-directory-toggle")?.focus(); } }}>
              <MessageTOCSidebar
                items={questionTocItems}
                disabled={messagesLoading}
                activeId={activeUserMsgId}
                onSelect={(id) => { handleQuestionSelect(id); if (window.matchMedia("(max-width: 1279px)").matches) handleToggleToc(true); }}
                collapsed={tocCollapsed}
                onToggleCollapsed={handleToggleToc}
              />
            </div>
            </>
          )}
          <div
          className={`flex-1 min-w-0 ${
            isSplitHorizontal ? "overflow-x-auto overflow-y-hidden" : "overflow-y-auto"
          } ${splitScrollDrag.isEnabled ? "cursor-grab" : ""}`}
          onPointerDown={splitScrollDrag.onPointerDown}
          onPointerMove={splitScrollDrag.onPointerMove}
          onPointerUp={splitScrollDrag.onPointerUp}
          onPointerCancel={splitScrollDrag.onPointerCancel}
          onClickCapture={splitScrollDrag.onClickCapture}
        >
          <div
            className={`gap-2 p-0 ${
              isSplitHorizontal
                ? "flex h-full min-w-full w-max"
                : "flex h-full min-w-0 flex-col"
            }`}
          >
            <div
              onMouseDownCapture={() => {
                if (splitFilePaths.length > 0 && activePaneId !== mainPaneId) {
                  setActivePane(mainPaneId);
                }
              }}
              className={`message-reading-pane relative flex flex-col border bg-card transition-colors ${
                splitFilePaths.length > 0 && activePaneId === mainPaneId
                  ? "border-primary ring-1 ring-primary/40 shadow-[0_0_0_1px_hsl(var(--primary)/0.4)]"
                  : "border-border"
              } ${
                splitFilePaths.length === 0
                  ? "min-h-0 min-w-0 flex-1"
                  : isSplitHorizontal
                    ? "w-[min(70vw,64rem)] min-w-[28rem] shrink-0"
                    : "min-h-[28rem] max-h-[70vh] min-w-0 shrink-0"
              }`}
            >
              {viewMode === "messages" && !matchedOnly && questionTocItems.length > 0 && (
                <nav aria-label={t("问答导航")} className="flex shrink-0 items-center gap-2 border-b border-border bg-muted/20 px-3 py-1 text-xs text-muted-foreground">
                  <button className="reading-step" disabled={messagesLoading || currentQuestion <= 0}
                    onClick={() => handleQuestionSelect(questionTocItems[currentQuestion - 1].id)}>
                    <ArrowUp className="h-3.5 w-3.5" />{t("上一问")}
                  </button>
                  <button className="flex min-w-0 flex-1 items-center justify-center gap-2 py-1 hover:text-primary"
                    title={activeQuestion?.preview} disabled={!activeQuestion || messagesLoading}
                    onClick={() => handleQuestionSelect(activeQuestion.id)}>
                    <span className="shrink-0 tabular-nums text-primary">{currentQuestion + 1} / {questionTocItems.length}</span>
                    <span className="truncate">{activeQuestion?.preview}</span>
                  </button>
                  <button className="reading-step" disabled={messagesLoading || currentQuestion + 1 >= questionTocItems.length}
                    onClick={() => handleQuestionSelect(questionTocItems[currentQuestion + 1].id)}>
                    {t("下一问")}<ArrowDown className="h-3.5 w-3.5" />
                  </button>
                </nav>
              )}
              {viewMode === "trajectory" ? (
                <div
                  className="flex-1 min-h-0 overflow-y-auto overscroll-contain"
                  style={{ contain: "strict" }}
                >
                  {PERF_DIAGNOSTICS_ENABLED ? (
                    <Profiler
                      id="TrajectoryView"
                      onRender={recordPerfProfilerRender}
                    >
                      <TrajectoryView source={source} filePath={filePath} />
                    </Profiler>
                  ) : (
                    <TrajectoryView source={source} filePath={filePath} />
                  )}
                </div>
              ) : (
                <ScrollArea
                  className="flex-1 min-h-0"
                  viewportRef={containerRef}
                  onViewportScroll={handleScroll}
                  viewportClassName="h-full"
                  hideTrack={showJumpControls}
                >
                {viewMode === "messages" && messagesHasMore && messages.length > 0 && !matchedOnly && (
                  <div className="flex justify-center px-4 pt-4">
                    <button
                      onClick={requestOlderMessages}
                      disabled={messagesLoading}
                      className="inline-flex items-center gap-2 rounded-full border border-border bg-background px-4 py-2 text-xs text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:cursor-not-allowed disabled:opacity-70"
                    >
                      {messagesLoading && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                      {messagesLoading ? t("加载更早的消息...") : t("加载更早的消息")}
                    </button>
                  </div>
                )}
                {viewMode === "messages" && !messagesHasMore && messages.length > 0 && (
                  <div className="text-center py-4 text-xs text-muted-foreground">
                    {t("— 会话开始 —")}</div>
                )}
                {viewMode === "thread" ? (
                  <ThreadSummaryView
                    questions={questionIndex}
                    source={source}
                    onSelect={handleQuestionSelect}
                    filePath={filePath}
                    projectPath={chatProjectPath}
                  />
                ) : messagesLoading && messages.length === 0 ? (
                  <LoadingState label={t("加载消息中...")} />
                ) : messagesError && messages.length === 0 ? (
                  <ErrorState
                    title={t("消息加载失败")}
                    message={messagesError}
                    onRetry={() => {
                      sessionLoadRef.current = selectSession(filePath);
                      setTargetRetry((value) => value + 1);
                    }}
                  />
                ) : !messagesLoading && messages.length === 0 && messagesTotal === 0 && chatMessages.length === 0 ? (
                  <EmptyState
                    icon={<MessageSquare className="h-8 w-8" />}
                    title={t("此会话没有可显示的消息")}
                  />
                ) : (
                  measuredMessageThread
                )}
                {viewMode === "messages" && messagesHasNewer && !matchedOnly && (
                  <div className="py-3 text-center">
                    <button className="toolbar-button" disabled={messagesLoading} onClick={requestNewerMessages}>
                      {t("加载更新的消息")}
                    </button>
                  </div>
                )}
                {viewMode === "messages" && !messagesHasNewer && !messagesLoading && messages.length > 0 && chatMessages.length === 0 && !chatStreaming && (
                  <div className="text-center py-4 text-xs text-muted-foreground">
                    {t("— 会话结束 —")}</div>
                )}

                {viewMode === "messages" && chatMessages.length > 0 && (
                  <ChatMessagesBlock
                    messages={chatMessages}
                    source={source}
                    onSubmitAnswers={handleSubmitAnswers}
                  />
                )}
                {viewMode === "messages" && chatStreaming && (
                  <div className="max-w-4xl mx-auto px-6">
                    <div className="flex items-center gap-2 py-2 text-sm text-muted-foreground">
                      <div className="flex gap-1">
                        <div className="w-1.5 h-1.5 bg-muted-foreground rounded-full animate-bounce [animation-delay:-0.3s]" />
                        <div className="w-1.5 h-1.5 bg-muted-foreground rounded-full animate-bounce [animation-delay:-0.15s]" />
                        <div className="w-1.5 h-1.5 bg-muted-foreground rounded-full animate-bounce" />
                      </div>
                    </div>
                  </div>
                )}
                {viewMode === "messages" && mainChatPane?.completion === "cancelled" && (
                  <p role="status" className="px-6 py-2 text-sm text-muted-foreground">{t("已取消，输入和已收到的回复已保留。")}</p>
                )}
                {viewMode === "messages" && chatError && (
                  <div className="max-w-4xl mx-auto px-6">
                    <div className="flex items-center gap-2 py-2 text-sm text-destructive">
                      <AlertCircle className="w-4 h-4 shrink-0" />
                      {chatError}
                    </div>
                  </div>
                )}
                <div ref={bottomRef} />
                </ScrollArea>
              )}
            </div>

            {splitFilePaths.map((splitPath) => (
              <SplitSessionPane
                mode={reader.mode}
                key={splitPath}
                source={source}
                filePath={splitPath}
                showTimestamp={showTimestamp}
                showModel={showModel}
                session={sessions.find((item) => item.filePath === splitPath) || null}
                cliAvailable={cliAvailable}
                fallbackProjectPath={project?.displayPath || ""}
                splitDirection={splitDirection}
                onClose={() => setSplitFilePaths((prev) => prev.filter((item) => item !== splitPath))}
              />
            ))}
          </div>
        </div>
        </div>
      </ExpandAllProvider>

      {/* Chat input */}
      {resolvedSessionId && cliAvailable && viewMode === "messages" && (
        // Always docked, aligned with the message column — the same composer
        // a new conversation continues in after it leaves /chat.
        <div className="reading-composer shrink-0 border-t border-border bg-card">
          <div className="mx-auto w-full max-w-4xl">
            <ChatInput
              ref={chatInputRef}
              paneId={mainPaneId}
              onSend={handleSendChat}
              onCancel={() => cancelPane(mainPaneId)}
              isStreaming={chatStreaming}
              disabled={!chatProjectPath}
            />
          </div>
        </div>
      )}

      {/* Floating "Reply" button that appears when the user selects text inside the messages area */}
      {resolvedSessionId && cliAvailable && viewMode === "messages" && (
        <SelectionReplyButton
          scopeRef={containerRef}
          disabled={chatStreaming || focus}
          onReply={(text) => { requestAnimationFrame(() => chatInputRef.current?.insertQuote(text)); }}
        />
      )}

      {/* Session position rail — jump to any percentage of a long session */}
      {showJumpControls && (
        <SessionPositionRail
          currentPercent={positionPercent}
          onJump={handleJumpToPercent}
          disabled={messagesLoading}
          markers={railMarkers}
          activeMarkerId={activeUserMsgId}
          onMarkerClick={handleQuestionSelect}
        />
      )}

      {/* Timeline dots for shorter sessions; long ones show ticks on the rail */}
      {!showJumpControls && questionTocItems.length > 1 && viewMode === "messages" && !matchedOnly && !tocCollapsed && (
        <TimelineDots
          dots={questionTocItems}
          disabled={messagesLoading}
          activeId={activeUserMsgId}
          onDotClick={handleQuestionSelect}
        />
      )}

      {/* Scroll buttons */}
      <div className="absolute bottom-20 right-6 flex flex-col gap-2">
        {showScrollUp && (
          <button
            onClick={scrollToTop}
            className="p-2.5 rounded-full bg-primary text-primary-foreground shadow-lg hover:bg-primary/90 transition-all hover:scale-105"
            title={t("跳转到顶部")}
          >
            <ArrowUp className="w-4 h-4" />
          </button>
        )}
        {(showScrollDown || (viewMode === "messages" && messagesHasNewer && !matchedOnly)) && (
          <button
            onClick={messagesHasNewer && !matchedOnly ? () => handleJumpToPercent(100) : scrollToBottom}
            className="p-2.5 rounded-full bg-primary text-primary-foreground shadow-lg hover:bg-primary/90 transition-all hover:scale-105"
            title={t("跳转到底部")}
          >
            <ArrowDown className="w-4 h-4" />
          </button>
        )}
      </div>

      {editingSession && resolvedSessionId && (
        <SessionMetaEditor
          sessionId={resolvedSessionId}
          currentAlias={session?.alias || searchHit?.alias || null}
          currentTags={session?.tags || searchHit?.tags || null}
          onClose={() => setEditingSession(false)}
        />
      )}
      {repairOpen && (
        <RepairThinkingDialog
          source={source}
          filePath={filePath}
          title={resolvedSessionTitle}
          onClose={() => setRepairOpen(false)}
          onRepaired={() => setEmptyThinkingCount(0)}
        />
      )}
    </div>
  );
}

function SplitSessionPane({
  mode,
  source,
  filePath,
  showTimestamp,
  showModel,
  session,
  cliAvailable,
  fallbackProjectPath,
  splitDirection,
  onClose,
}: {
  mode: ReadingMode;
  source: SessionSource;
  filePath: string;
  showTimestamp: boolean;
  showModel: boolean;
  session: SessionIndexEntry | null;
  cliAvailable: boolean;
  fallbackProjectPath: string;
  splitDirection: SplitDirection;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const containerRef = useRef<HTMLDivElement>(null);
  const initialScrollDoneRef = useRef(false);
  const requestVersionRef = useRef(0);
  const prevScrollHeightRef = useRef(0);
  const isLoadingOlderRef = useRef(false);
  const [messages, setMessages] = useState<DisplayMessage[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [page, setPage] = useState(0);
  const [hasMore, setHasMore] = useState(false);
  const [total, setTotal] = useState(0);
  const bottomRef = useRef<HTMLDivElement>(null);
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
  const paneState = useChatStore(useCallback((state) => state.panes[paneId], [paneId]));
  const activePaneId = useChatStore((state) => state.activePaneId);
  const isActivePane = activePaneId === paneId;

  const sessionTitle =
    session?.alias ||
    session?.threadName ||
    session?.firstPrompt ||
    session?.sessionId ||
    filePath;
  const resolvedSessionId = session?.sessionId || null;
  const chatProjectPath = session?.projectPath || session?.cwd || fallbackProjectPath || "";
  const chatMessages = paneState?.messages ?? [];
  const chatStreaming = paneState?.isStreaming ?? false;
  const chatError = paneState?.error ?? null;
  const sessionModel = useMemo(() => {
    for (let i = messages.length - 1; i >= 0; i--) {
      if (messages[i].role === "assistant" && messages[i].model) {
        return messages[i].model!;
      }
    }
    return null;
  }, [messages]);
  const chatModel = paneState?.model ?? sessionModel ?? "";

  usePaneChatStream(paneId, resolvedSessionId);

  const loadMessages = useCallback(
    async (nextPage: number, mode: "replace" | "prepend") => {
      const requestVersion = ++requestVersionRef.current;
      setLoading(true);
      if (mode === "replace") {
        setError(null);
      }

      try {
        const result = await api.getMessages(source, filePath, nextPage, SPLIT_PANE_MESSAGES_PAGE_SIZE, true);
        if (requestVersionRef.current !== requestVersion) return;

        setMessages((prev) =>
          mode === "prepend" ? [...result.messages, ...prev] : result.messages
        );
        setPage(nextPage);
        setHasMore(result.hasMore);
        setTotal(result.total);
      } catch (err) {
        if (requestVersionRef.current !== requestVersion) return;
        setError(typeof err === "string" ? err : String(err));
      } finally {
        if (requestVersionRef.current === requestVersion) {
          setLoading(false);
        }
      }
    },
    [filePath, source]
  );

  useEffect(() => {
    initialScrollDoneRef.current = false;
    isLoadingOlderRef.current = false;
    setMessages([]);
    setPage(0);
    setHasMore(false);
    setTotal(0);
    setError(null);
    void loadMessages(0, "replace");

    return () => {
      requestVersionRef.current += 1;
    };
  }, [loadMessages]);

  useEffect(() => {
    if (sourceSupportsInlineChat(source)) {
      setPaneSource(paneId, source);
    }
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

  useEffect(() => {
    if (!initialScrollDoneRef.current && messages.length > 0 && !loading) {
      requestAnimationFrame(() => {
        if (containerRef.current) {
          containerRef.current.scrollTop = containerRef.current.scrollHeight;
        }
        initialScrollDoneRef.current = true;
      });
    }
  }, [loading, messages]);

  useEffect(() => {
    if (isLoadingOlderRef.current && !loading && containerRef.current) {
      const newScrollHeight = containerRef.current.scrollHeight;
      containerRef.current.scrollTop += newScrollHeight - prevScrollHeightRef.current;
      isLoadingOlderRef.current = false;
    }
  }, [loading, messages]);

  const requestOlderMessages = useCallback(() => {
    if (!containerRef.current || loading || !hasMore) return;
    isLoadingOlderRef.current = true;
    prevScrollHeightRef.current = containerRef.current.scrollHeight;
    void loadMessages(page + 1, "prepend");
  }, [hasMore, loadMessages, loading, page]);

  useEffect(() => {
    if (chatMessages.length > 0 || chatStreaming) {
      requestAnimationFrame(() => {
        bottomRef.current?.scrollIntoView({ behavior: "smooth" });
      });
    }
  }, [chatMessages, chatStreaming]);

  const handleScroll = useCallback(() => {
    if (!containerRef.current || loading || !hasMore) return;
    const { scrollTop, scrollHeight, clientHeight } = containerRef.current;
    if (scrollHeight > clientHeight + 24 && scrollTop < 200) {
      requestOlderMessages();
    }
  }, [hasMore, loading, requestOlderMessages]);

  const handleSendChat = useCallback((prompt: string) => {
    if (!resolvedSessionId || !chatProjectPath) return;
    void continueExistingChatInPane(paneId, resolvedSessionId, chatProjectPath, prompt, chatModel);
  }, [chatModel, chatProjectPath, continueExistingChatInPane, paneId, resolvedSessionId]);

  const handleSubmitAnswers = useCallback(async (answers: string) => {
    if (!resolvedSessionId || !chatProjectPath) return;
    await sendAfterCancel(() => {
      void continueExistingChatInPane(paneId, resolvedSessionId, chatProjectPath, answers, chatModel);
    });
  }, [sendAfterCancel, chatModel, chatProjectPath, continueExistingChatInPane, paneId, resolvedSessionId]);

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

      <ScrollArea
        className="flex-1 min-h-0"
        viewportRef={containerRef}
        onViewportScroll={handleScroll}
        viewportClassName="h-full"
      >
        {hasMore && messages.length > 0 && (
          <div className="flex justify-center px-4 pt-4">
            <button
              onClick={requestOlderMessages}
              disabled={loading}
              className="inline-flex items-center gap-2 rounded-full border border-border bg-background px-4 py-2 text-xs text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:cursor-not-allowed disabled:opacity-70"
            >
              {loading && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              {loading ? t("加载更早的消息...") : t("加载更早的消息")}
            </button>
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
        ) : error ? (
          <div className="px-4 py-6 text-sm text-destructive">{error}</div>
        ) : (
          <MessageThread
            mode={mode}
            messages={messages}
            source={source}
            showTimestamp={showTimestamp}
            showModel={showModel}
            viewportRef={containerRef}
          />
        )}

        {!loading && !error && messages.length > 0 && chatMessages.length === 0 && !chatStreaming && (
          <div className="py-4 text-center text-xs text-muted-foreground">
            {t("— 会话结束 —")}</div>
        )}

        {chatMessages.length > 0 && (
          <ChatMessagesBlock
            messages={chatMessages}
            source={source}
            onSubmitAnswers={handleSubmitAnswers}
          />
        )}
        {chatStreaming && (
          <div className="px-6">
            <div className="flex items-center gap-2 py-2 text-sm text-muted-foreground">
              <div className="flex gap-1">
                <div className="h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground [animation-delay:-0.3s]" />
                <div className="h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground [animation-delay:-0.15s]" />
                <div className="h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground" />
              </div>
            </div>
          </div>
        )}
        {paneState?.completion === "cancelled" && (
          <p role="status" className="px-6 py-2 text-sm text-muted-foreground">{t("已取消，输入和已收到的回复已保留。")}</p>
        )}
        {chatError && (
          <div className="px-6">
            <div className="flex items-center gap-2 py-2 text-sm text-destructive">
              <AlertCircle className="h-4 w-4 shrink-0" />
              {chatError}
            </div>
          </div>
        )}
        <div ref={bottomRef} />
      </ScrollArea>

      {resolvedSessionId && cliAvailable && (
        <div className="reading-composer shrink-0 border-t border-border">
          <ChatInput
            paneId={paneId}
            onSend={handleSendChat}
            onCancel={() => cancelPane(paneId)}
            isStreaming={chatStreaming}
            disabled={!chatProjectPath}
          />
        </div>
      )}
    </div>
  );
}

/* ── Helper: Chat messages with tool linking ── */
const ChatMessagesBlock = memo(function ChatMessagesBlock({
  messages,
  source,
  onSubmitAnswers,
}: {
  messages: ChatMessage[];
  source: SessionSource;
  onSubmitAnswers: (answers: string) => void;
}) {
  useTranslation();
  const { toolResultMap, linkedToolUseIds } = useMemo(() => {
    const resultMap = new Map<string, { content: string; isError: boolean }>();
    for (const msg of messages) {
      for (const block of msg.content) {
        if (block.type === "tool_result") {
          resultMap.set(block.toolUseId, { content: block.content, isError: block.isError });
        }
      }
    }

    const linkedIds = new Set<string>();
    for (const msg of messages) {
      for (const toolUseId of getLinkedToolUseIds(msg, resultMap)) {
        linkedIds.add(toolUseId);
      }
    }

    return { toolResultMap: resultMap, linkedToolUseIds: linkedIds };
  }, [messages]);

  return (
    <div className="max-w-4xl mx-auto px-6 py-2 space-y-1 border-t border-dashed border-border mt-2">
      {messages.map((msg) => (
        <StreamingMessage
          key={msg.id}
          message={msg}
          source={source}
          toolResultMap={toolResultMap}
          linkedToolUseIds={linkedToolUseIds}
          onSubmitAnswers={onSubmitAnswers}
          interactiveQuestions
        />
      ))}
      </div>
    );
}, (prevProps, nextProps) => (
  prevProps.messages === nextProps.messages &&
  prevProps.source === nextProps.source &&
  prevProps.onSubmitAnswers === nextProps.onSubmitAnswers
));
