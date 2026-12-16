import { create } from "zustand";
import type {
  ProjectEntry,
  SessionIndexEntry,
  DisplayMessage,
  TokenUsageSummary,
  RequestRecord,
  ProjectCostEntry,
  SessionCostSummary,
  RequestLogFilter,
  SearchResult,
  Bookmark,
  DeleteLevel,
  RecycledItem,
  PaginatedMessages,
  RangeMessages,
} from "../types";
import { api } from "../services/api";
import { getSystemTimeZone, normalizeTimeZone } from "../utils/dateTime";
import { isSessionSource, type SessionSource } from "../utils/sources";
import {
  PERF_DIAGNOSTICS_ENABLED,
  getMessagesPerfFields,
  markPendingMessageCommit,
  nextPerfTraceId,
  recordPerfDiagnostic,
  type MessageRequestStage,
} from "../utils/perfDiagnostics";

/**
 * Window size for the progressive message view: how many messages we
 * load on initial entry and how many we tack on per scroll-driven extension.
 * Smaller = faster first paint at the cost of more round-trips when the user
 * scrolls a lot. 30 keeps a typical viewport saturated while finishing the
 * first paint in well under a second even on long sessions.
 */
const MAIN_MESSAGES_PAGE_SIZE = 30;
/** Half-window when jumping to a specific message (e.g. via TOC). */
const JUMP_HALF_WINDOW = 15;
const NO_PAGE_FAILURES = { olderPageFailed: false, newerPageFailed: false };

/**
 * In-flight `loadProjects` request, keyed by source. The Sidebar and
 * ProjectsPage both call `loadProjects` on mount; without this guard a cold
 * cache would trigger two concurrent full project scans on the backend.
 * Concurrent callers share the same promise.
 */
const projectsInFlight = new Map<string, Promise<void>>();
const initialMessagesInFlight = new Map<
  string,
  Promise<TracedMessageResult<PaginatedMessages>>
>();
const sessionCostsInFlight = new Map<
  string,
  Promise<SessionCostSummary | null>
>();
let crossProjectTagsVersion = 0;
let crossProjectTagsInFlight: Promise<void> | null = null;
let messagesRequestVersion = 0;
let searchRequestVersion = 0;
let requestLogVersion = 0;

function emptyRequestLog() {
  return {
    requestLog: [] as RequestRecord[],
    requestLogTotal: 0,
    requestLogTotalCost: 0,
    requestLogHasUnpricedUsage: false,
    requestLogPage: 0,
    requestLogPageSize: 500,
    requestLogHasMore: false,
    requestLogLoading: false,
    requestLogError: null as string | null,
  };
}

function requestLogQueryChanged(previous: RequestLogFilter, next: RequestLogFilter) {
  return previous.projectId !== next.projectId || previous.sessionId !== next.sessionId ||
    previous.startDate !== next.startDate || previous.endDate !== next.endDate ||
    previous.model !== next.model || previous.pageSize !== next.pageSize;
}

function mergeRequestLogFilter(previous: RequestLogFilter, override: RequestLogFilter = {}) {
  const next = { ...previous, ...override };
  if (requestLogQueryChanged(previous, next)) next.page = 0;
  return next;
}

function beginMessagesRequest(state: AppState) {
  return {
    source: state.source,
    filePath: state.selectedFilePath,
    generation: state.messagesGeneration,
    version: ++messagesRequestVersion,
  };
}

function isCurrentMessagesRequest(state: AppState, request: ReturnType<typeof beginMessagesRequest>) {
  return request.version === messagesRequestVersion &&
    request.generation === state.messagesGeneration &&
    request.source === state.source && request.filePath === state.selectedFilePath;
}

function resetCrossProjectTags() {
  crossProjectTagsVersion += 1;
  crossProjectTagsInFlight = null;
  return {
    crossProjectTagsStatus: "idle" as const,
    crossProjectTagsError: null,
  };
}

export interface BackgroundRefreshContext {
  reason?: "interval" | "file-watcher" | "chat-complete" | "action";
  changedPaths?: string[];
}

interface TracedMessageResult<T extends PaginatedMessages | RangeMessages> {
  result: T;
  requestId: string;
  responseAt: number;
}

const SOURCE_STORAGE_KEY = "asv.source";

/** Restore the last active source so reloading a Codex/Grok/OMP/Gemini/Antigravity
 *  page doesn't fall back to Claude and look the session up in the wrong directory. */
function readStoredSource(): SessionSource {
  try {
    const stored = localStorage.getItem(SOURCE_STORAGE_KEY);
    if (isSessionSource(stored)) return stored;
  } catch {
    // storage unavailable
  }
  return "claude";
}

function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  return typeof error === "string" && error ? error : String(error);
}

function normalizeFilePath(value: string): string {
  const normalized = value.replace(/\\/g, "/");
  return /^[a-z]:\//i.test(normalized) ? normalized.toLowerCase() : normalized;
}

function pathsIncludeFile(paths: string[] | undefined, filePath: string): boolean {
  if (paths == null) return true;
  const target = normalizeFilePath(filePath);
  return paths.some((path) => {
    const changed = normalizeFilePath(path);
    if (!changed) return false;
    // Recreated provider roots invalidate every session below that directory.
    const directoryPrefix = `${changed.replace(/\/+$/, "")}/`;
    return changed === target || target.startsWith(directoryPrefix);
  });
}

function sameNullableStrings(left: string[] | null, right: string[] | null): boolean {
  if (left === right) return true;
  if (!left || !right || left.length !== right.length) return false;
  return left.every((value, index) => value === right[index]);
}

function sameProjects(left: ProjectEntry[], right: ProjectEntry[]): boolean {
  if (left === right) return true;
  if (left.length !== right.length) return false;
  return left.every((value, index) => {
    const other = right[index];
    return (
      value.source === other.source &&
      value.id === other.id &&
      value.displayPath === other.displayPath &&
      value.shortName === other.shortName &&
      value.sessionCount === other.sessionCount &&
      value.lastModified === other.lastModified &&
      value.modelProvider === other.modelProvider &&
      value.alias === other.alias &&
      value.pathExists === other.pathExists &&
      value.isVirtual === other.isVirtual
    );
  });
}

function sameSessions(
  left: SessionIndexEntry[],
  right: SessionIndexEntry[],
): boolean {
  if (left === right) return true;
  if (left.length !== right.length) return false;
  return left.every((value, index) => {
    const other = right[index];
    return (
      value.source === other.source &&
      value.sessionId === other.sessionId &&
      value.filePath === other.filePath &&
      value.firstPrompt === other.firstPrompt &&
      value.threadName === other.threadName &&
      value.messageCount === other.messageCount &&
      value.created === other.created &&
      value.modified === other.modified &&
      value.gitBranch === other.gitBranch &&
      value.projectPath === other.projectPath &&
      value.isSidechain === other.isSidechain &&
      value.cwd === other.cwd &&
      value.modelProvider === other.modelProvider &&
      value.cliVersion === other.cliVersion &&
      value.alias === other.alias &&
      sameNullableStrings(value.tags, other.tags) &&
      value.status === other.status
    );
  });
}

function sameMessageContent(
  left: DisplayMessage["content"][number],
  right: DisplayMessage["content"][number],
): boolean {
  if (left.type !== right.type) return false;
  switch (left.type) {
    case "text":
      return right.type === "text" && left.text === right.text;
    case "thinking":
      return right.type === "thinking" && left.thinking === right.thinking;
    case "tool_use":
      return (
        right.type === "tool_use" &&
        left.id === right.id &&
        left.name === right.name &&
        left.input === right.input
      );
    case "tool_result":
      return (
        right.type === "tool_result" &&
        left.tool_use_id === right.tool_use_id &&
        left.content === right.content &&
        left.is_error === right.is_error
      );
    case "reasoning":
      return right.type === "reasoning" && left.text === right.text;
    case "function_call":
      return (
        right.type === "function_call" &&
        left.name === right.name &&
        left.arguments === right.arguments &&
        left.callId === right.callId
      );
    case "function_call_output":
      return (
        right.type === "function_call_output" &&
        left.callId === right.callId &&
        left.output === right.output
      );
  }
}

function sameMessages(left: DisplayMessage[], right: DisplayMessage[]): boolean {
  if (left === right) return true;
  if (left.length !== right.length) return false;
  return left.every((message, index) => {
    const other = right[index];
    return (
      message.uuid === other.uuid &&
      message.parentUuid === other.parentUuid &&
      message.role === other.role &&
      message.timestamp === other.timestamp &&
      message.model === other.model &&
      message.content.length === other.content.length &&
      message.content.every((block, blockIndex) =>
        sameMessageContent(block, other.content[blockIndex]),
      )
    );
  });
}

async function traceMessagesRequest<T extends PaginatedMessages | RangeMessages>(
  stage: MessageRequestStage,
  fields: Record<string, string | number | boolean | null>,
  request: () => Promise<T>,
): Promise<TracedMessageResult<T>> {
  const requestId = PERF_DIAGNOSTICS_ENABLED
    ? nextPerfTraceId(`messages-${stage}`)
    : "";
  const startedAt = PERF_DIAGNOSTICS_ENABLED ? performance.now() : 0;
  if (PERF_DIAGNOSTICS_ENABLED) {
    recordPerfDiagnostic("messages.request_started", undefined, {
      requestId,
      stage,
      ...fields,
    });
  }

  try {
    const result = await request();
    const responseAt = performance.now();
    if (PERF_DIAGNOSTICS_ENABLED) {
      recordPerfDiagnostic("messages.ipc_roundtrip", responseAt - startedAt, {
        requestId,
        stage,
        total: result.total,
        ...getMessagesPerfFields(result.messages),
        ...fields,
      });
    }
    return { result, requestId, responseAt };
  } catch (reason) {
    if (PERF_DIAGNOSTICS_ENABLED) {
      recordPerfDiagnostic("messages.request_error", performance.now() - startedAt, {
        requestId,
        stage,
        errorType: reason instanceof Error ? reason.name : typeof reason,
        ...fields,
      });
    }
    throw reason;
  }
}

function requestInitialMessages(
  source: string,
  filePath: string,
  generation: number,
): Promise<TracedMessageResult<PaginatedMessages>> {
  const key = `${generation}\u0000${source}\u0000${normalizeFilePath(filePath)}`;
  const existing = initialMessagesInFlight.get(key);
  if (existing) {
    recordPerfDiagnostic("messages.request_deduplicated", undefined, {
      stage: "initial",
      source,
    });
    return existing;
  }

  const request = traceMessagesRequest(
    "initial",
    { source, page: 0, pageSize: MAIN_MESSAGES_PAGE_SIZE, fromEnd: true },
    () => api.getMessages(source, filePath, 0, MAIN_MESSAGES_PAGE_SIZE, true),
  ).finally(() => {
    if (initialMessagesInFlight.get(key) === request) {
      initialMessagesInFlight.delete(key);
    }
  });
  initialMessagesInFlight.set(key, request);
  return request;
}

interface AppState {
  // Source
  source: SessionSource;
  setSource: (s: SessionSource) => void;

  // Display settings
  showTimestamp: boolean;
  showModel: boolean;
  timeZone: string;
  toggleTimestamp: () => void;
  toggleModel: () => void;
  setTimeZone: (timeZone: string) => void;

  // Terminal shell (Windows only)
  terminalShell: "cmd" | "powershell";
  setTerminalShell: (shell: "cmd" | "powershell") => void;

  // Projects
  projects: ProjectEntry[];
  projectsLoading: boolean;
  selectedProject: string | null;

  // Sessions（仅 Valid，给主列表用 —— 老代码语义不变）
  sessions: SessionIndexEntry[];
  // 异常会话（Empty + Corrupt）—— 由同一次 getSessions 响应拆分而来，
  // 提供给 SessionsPage 顶部"损坏会话"banner 和"清理空会话"按钮使用。
  // **不要单独再 RPC 拿这个数据** —— 同一份缓存的拆片即可。
  invalidSessions: SessionIndexEntry[];
  sessionsLoading: boolean;
  /** Last session-list load failure; cleared on the next load. */
  sessionsError: string | null;
  selectedFilePath: string | null;

  // Messages — progressive (windowed) loading
  messages: DisplayMessage[];
  /** Changes when navigation or a jump replaces the loaded window. */
  messagesGeneration: number;
  messagesLoading: boolean;
  /** Initial message load failure for `selectedFilePath`; cleared on reselect. */
  messagesError: string | null;
  messagesTotal: number;
  /** Index of the first loaded message in the full session (inclusive). */
  loadedStart: number;
  /** Exclusive index of the last loaded message + 1. */
  loadedEnd: number;
  /** True iff there are more messages older than the current window. */
  messagesHasMore: boolean;
  /** True iff there are more messages newer than the current window. */
  messagesHasNewer: boolean;
  olderPageFailed: boolean;
  newerPageFailed: boolean;

  // Search
  searchQuery: string;
  searchScope: "all" | "content" | "session" | "tags";
  searchResults: SearchResult[];
  searchLoading: boolean;
  searchError: string | null;

  // Stats
  tokenSummary: TokenUsageSummary | null;
  statsLoading: boolean;
  /** null = unknown (loading), true = first-time full scan, false = cache hit */
  statsIsFirstBuild: boolean | null;

  // Per-request log (档位 2)
  requestLog: RequestRecord[];
  requestLogTotal: number;
  requestLogTotalCost: number;
  requestLogHasUnpricedUsage: boolean;
  requestLogPage: number;
  requestLogPageSize: number;
  requestLogHasMore: boolean;
  requestLogLoading: boolean;
  requestLogError: string | null;
  requestLogFilter: RequestLogFilter;

  // Per-project cost ranking (档位 3)
  projectCosts: ProjectCostEntry[];
  projectCostsLoading: boolean;

  // Per-session cost (档位 4, keyed by file path)
  sessionCosts: Record<string, SessionCostSummary>;

  // Tags
  allTags: string[];
  tagFilter: string[];

  // Cross-project tags
  crossProjectTags: Record<string, string[]>;
  crossProjectTagsStatus: "idle" | "loading" | "loaded" | "error";
  crossProjectTagsError: string | null;
  globalTagFilter: string[];

  // Bookmarks
  bookmarks: Bookmark[];
  bookmarksLoading: boolean;

  // Recyclebin
  recycledItems: RecycledItem[];
  recyclebinLoading: boolean;

  // Actions
  loadProjects: () => Promise<void>;
  selectProject: (projectId: string) => Promise<void>;
  selectSession: (filePath: string) => Promise<void>;
  deleteSession: (filePath: string, sessionId?: string) => Promise<void>;
  deleteProject: (projectId: string, level?: DeleteLevel) => Promise<void>;
  setProjectAlias: (projectId: string, alias: string | null) => Promise<void>;
  /** Extend the loaded window backwards by one page. */
  loadMoreMessages: () => Promise<void>;
  /** Extend the loaded window forwards by one page (only meaningful when loadedEnd < total). */
  loadNewerMessages: () => Promise<void>;
  /**
   * Replace the loaded window with one centered on `targetIndex`. Used when
   * the user clicks a TOC entry whose message isn't currently in the
   * window.
   */
  jumpToMessageIndex: (targetIndex: number, signal?: AbortSignal) => Promise<void>;
  search: (query: string) => Promise<void>;
  setSearchScope: (scope: "all" | "content" | "session" | "tags", query?: string) => void;
  loadStats: () => Promise<void>;
  /** Load (or reload) the per-request log with the current filter. */
  loadRequestLog: (filter?: RequestLogFilter) => Promise<void>;
  setRequestLogFilter: (filter: RequestLogFilter) => void;
  loadProjectCosts: () => Promise<void>;
  /** Fetch the cost summary for a session, cached per file path. */
  loadSessionCost: (filePath: string, force?: boolean) => Promise<SessionCostSummary | null>;
  clearSelection: () => void;
  /** Silently refresh projects and the current session list. `rebuildProjects`
   * is reserved for the explicit manual cache refresh. */
  refreshInBackground: (
    forceReload?: boolean,
    rebuildProjects?: boolean,
    context?: BackgroundRefreshContext,
  ) => Promise<void>;
  /** Force-reload page 0 of the currently selected session's messages. Preserves user's scroll position in the viewport but rewinds state to the latest page. */
  reloadLatestMessages: () => Promise<void>;
  updateSessionMeta: (
    sessionId: string,
    alias: string | null,
    tags: string[]
  ) => Promise<void>;
  loadAllTags: () => Promise<void>;
  setTagFilter: (tags: string[]) => void;
  loadCrossProjectTags: (force?: boolean) => Promise<void>;
  setGlobalTagFilter: (tags: string[]) => void;
  loadBookmarks: () => Promise<void>;
  addBookmark: (bookmark: Omit<Bookmark, "id" | "createdAt">) => Promise<void>;
  removeBookmark: (id: string) => Promise<void>;
  isBookmarked: (sessionId: string, messageId?: string | null) => boolean;

  loadRecycledItems: () => Promise<void>;
  restoreItem: (id: string) => Promise<void>;
  permanentlyDeleteItem: (id: string) => Promise<void>;
  emptyRecyclebin: () => Promise<void>;
  cleanupOrphanDirs: () => Promise<number>;
}

export const useAppStore = create<AppState>((set, get) => ({
  source: readStoredSource(),
  setSource: (s) => {
    searchRequestVersion += 1;
    requestLogVersion += 1;
    try {
      localStorage.setItem(SOURCE_STORAGE_KEY, s);
    } catch {
      // storage unavailable: the choice just won't survive a reload
    }
    set({
      source: s,
      projects: [],
      projectsLoading: true,
      sessions: [],
      invalidSessions: [],
      sessionsLoading: false,
      sessionsError: null,
      messages: [],
      messagesGeneration: get().messagesGeneration + 1,
      ...NO_PAGE_FAILURES,
      messagesTotal: 0,
      loadedStart: 0,
      loadedEnd: 0,
      messagesHasMore: false,
      messagesHasNewer: false,
      messagesLoading: false,
      messagesError: null,
      selectedProject: null,
      selectedFilePath: null,
      searchResults: [],
      searchQuery: "",
      searchScope: "all",
      searchLoading: false,
      searchError: null,
      tokenSummary: null,
      statsLoading: false,
      statsIsFirstBuild: null,
      ...emptyRequestLog(),
      requestLogFilter: { ...get().requestLogFilter, page: 0 },
      projectCosts: [],
      projectCostsLoading: false,
      sessionCosts: {},
      allTags: [],
      tagFilter: [],
      crossProjectTags: {},
      ...resetCrossProjectTags(),
      globalTagFilter: [],
    });
  },

  showTimestamp: localStorage.getItem("showTimestamp") !== "false",
  showModel: localStorage.getItem("showModel") !== "false",
  timeZone: normalizeTimeZone(localStorage.getItem("timeZone")),
  toggleTimestamp: () => {
    const next = !get().showTimestamp;
    localStorage.setItem("showTimestamp", String(next));
    set({ showTimestamp: next });
  },
  toggleModel: () => {
    const next = !get().showModel;
    localStorage.setItem("showModel", String(next));
    set({ showModel: next });
  },
  setTimeZone: (timeZone) => {
    const next = normalizeTimeZone(timeZone);
    if (next) localStorage.setItem("timeZone", next);
    else localStorage.removeItem("timeZone");
    if (next !== get().timeZone) {
      requestLogVersion += 1;
      set({
        timeZone: next,
        ...emptyRequestLog(),
        requestLogFilter: { ...get().requestLogFilter, page: 0 },
      });
    }
  },

  terminalShell: (localStorage.getItem("terminalShell") === "powershell" ? "powershell" : "cmd") as "cmd" | "powershell",
  setTerminalShell: (shell) => {
    localStorage.setItem("terminalShell", shell);
    set({ terminalShell: shell });
  },

  projects: [],
  projectsLoading: true,
  selectedProject: null,

  sessions: [],
  invalidSessions: [],
  sessionsLoading: false,
  sessionsError: null,
  selectedFilePath: null,

  messages: [],
  messagesGeneration: 0,
  ...NO_PAGE_FAILURES,
  messagesLoading: false,
  messagesError: null,
  messagesTotal: 0,
  loadedStart: 0,
  loadedEnd: 0,
  messagesHasMore: false,
  messagesHasNewer: false,

  searchQuery: "",
  searchScope: "all",
  searchResults: [],
  searchLoading: false,
  searchError: null,

  tokenSummary: null,
  statsLoading: false,
  statsIsFirstBuild: null,

  ...emptyRequestLog(),
  requestLogFilter: { page: 0, pageSize: 500 },

  projectCosts: [],
  projectCostsLoading: false,

  sessionCosts: {},

  allTags: [],
  tagFilter: [],

  crossProjectTags: {},
  crossProjectTagsStatus: "idle",
  crossProjectTagsError: null,
  globalTagFilter: [],

  bookmarks: [],
  bookmarksLoading: false,

  recycledItems: [],
  recyclebinLoading: false,

  loadProjects: async () => {
    const requestSource = get().source;
    // Share a single in-flight request per source so duplicate mount-time
    // callers (Sidebar + ProjectsPage) don't each kick off a full scan.
    const existing = projectsInFlight.get(requestSource);
    if (existing) {
      if (get().source === requestSource) {
        set({ projectsLoading: true });
      }
      return existing;
    }

    const run = (async () => {
      set({ projectsLoading: true });
      try {
        const projects = await api.getProjects(requestSource);
        if (get().source !== requestSource) return;
        set({ projects, projectsLoading: false });
      } catch (e) {
        console.error("Failed to load projects:", e);
        if (get().source === requestSource) {
          set({ projectsLoading: false });
        }
      } finally {
        projectsInFlight.delete(requestSource);
      }
    })();

    projectsInFlight.set(requestSource, run);
    return run;
  },

  selectProject: async (projectId: string) => {
    const requestSource = get().source;
    set({
      selectedProject: projectId,
      sessions: [],
      invalidSessions: [],
      sessionsLoading: true,
      sessionsError: null,
      selectedFilePath: null,
      messages: [],
      messagesGeneration: get().messagesGeneration + 1,
      ...NO_PAGE_FAILURES,
      messagesLoading: false,
      messagesError: null,
      messagesTotal: 0,
      loadedStart: 0,
      loadedEnd: 0,
      messagesHasMore: false,
      messagesHasNewer: false,
      tagFilter: [],
    });
    try {
      // 后端 v3 起 getSessions 返回全分类（含 Empty + Corrupt），由前端按
      // status 拆分。一次 RPC 同时填两个数组，避免 SessionsPage 再单独拉一次
      // getInvalidSessions —— 冷缓存时两个调用会各自启动一次完整扫描，是
      // 用户报 "侧边栏黄色项目点进去卡死" 的根因。
      const all = await api.getSessions(requestSource, projectId);
      // Stale check: ignore result if user already navigated to another project
      if (
        get().source !== requestSource ||
        get().selectedProject !== projectId
      ) {
        return;
      }
      const validSessions = all.filter(
        (s) => (s.status ?? "valid") === "valid",
      );
      const invalidSessions = all.filter(
        (s) => (s.status ?? "valid") !== "valid",
      );
      set((state) => ({
        sessions: validSessions,
        invalidSessions,
        sessionsLoading: false,
        projects: state.projects.map((p) =>
          p.id === projectId ? { ...p, sessionCount: validSessions.length } : p
        ),
      }));
      // Load all tags for this project
      if (get().selectedProject === projectId) {
        get().loadAllTags();
      }
    } catch (e) {
      console.error("Failed to load sessions:", e);
      if (
        get().source === requestSource &&
        get().selectedProject === projectId
      ) {
        set({
          sessions: [],
          invalidSessions: [],
          sessionsLoading: false,
          sessionsError: errorMessage(e),
        });
      }
    }
  },

  selectSession: async (filePath: string) => {
    const requestSource = get().source;
    const currentBeforeRequest = get();
    const alreadyLoadingSameSession =
      currentBeforeRequest.selectedFilePath === filePath &&
      currentBeforeRequest.messagesLoading && currentBeforeRequest.messages.length === 0;
    if (!alreadyLoadingSameSession) {
      set({
        selectedFilePath: filePath,
        messagesGeneration: currentBeforeRequest.messagesGeneration + 1,
        ...NO_PAGE_FAILURES,
        messagesLoading: true,
        messagesError: null,
        messages: [],
        messagesTotal: 0,
        loadedStart: 0,
        loadedEnd: 0,
        messagesHasMore: false,
        messagesHasNewer: false,
      });
    }
    const request = beginMessagesRequest(get());
    try {
      // Initial load: the tail window — same code path as before, just
      // with a smaller page size. The result tells us `total`, which we
      // use to seed loadedStart / loadedEnd.
      const response = await requestInitialMessages(requestSource, filePath, request.generation);
      const result = response.result;
      if (!isCurrentMessagesRequest(get(), request)) return;
      const loadedStart = Math.max(0, result.total - result.messages.length);
      const loadedEnd = result.total;
      const current = get();
      const unchanged =
        sameMessages(current.messages, result.messages) &&
        current.messagesTotal === result.total &&
        current.loadedStart === loadedStart &&
        current.loadedEnd === loadedEnd &&
        current.messagesHasMore === (loadedStart > 0) &&
        !current.messagesHasNewer;
      if (unchanged) {
        if (current.messagesLoading) set({ messagesLoading: false });
        recordPerfDiagnostic("messages.store_skipped", undefined, {
          requestId: response.requestId,
          stage: "initial",
          reason: "same-snapshot",
        });
        return;
      }

      markPendingMessageCommit({
        requestId: response.requestId,
        stage: "initial",
        responseAt: response.responseAt,
      });
      set({
        messages: result.messages,
        messagesTotal: result.total,
        loadedStart,
        loadedEnd,
        messagesHasMore: loadedStart > 0,
        messagesHasNewer: false,
        messagesLoading: false,
      });
      recordPerfDiagnostic("messages.store_applied", undefined, {
        requestId: response.requestId,
        stage: "initial",
        loadedStart,
        loadedEnd,
        total: result.total,
      });
    } catch (e) {
      if (isCurrentMessagesRequest(get(), request)) {
        console.error("Failed to load messages:", e);
        set({ messagesLoading: false, messagesError: errorMessage(e) });
      }
    }
  },

  deleteSession: async (filePath: string, sessionId?: string) => {
    const { source, selectedProject } = get();
    await api.deleteSession(filePath, source, selectedProject || undefined, sessionId);
    if (get().source === source) set(resetCrossProjectTags());
    set((state) => ({
      sessions: state.sessions.filter((s) => s.filePath !== filePath),
      // 损坏 / 空会话也可能在这里被删（清理对话框走这条路径），同步清掉。
      invalidSessions: state.invalidSessions.filter(
        (s) => s.filePath !== filePath,
      ),
    }));
  },

  deleteProject: async (projectId: string, level?: DeleteLevel) => {
    const { source } = get();
    await api.deleteProject(source, projectId, level || "sessionOnly");
    if (get().source === source) set(resetCrossProjectTags());
    // 在 await 完成后重新读取 selectedProject，避免竞态
    set((state) => {
      const filtered = state.projects.filter((p) => p.id !== projectId);
      if (state.selectedProject === projectId) {
        return {
          projects: filtered,
          selectedProject: null,
          selectedFilePath: null,
          sessions: [],
          invalidSessions: [],
          messages: [],
          messagesGeneration: state.messagesGeneration + 1,
          ...NO_PAGE_FAILURES,
          messagesLoading: false,
          messagesTotal: 0,
          loadedStart: 0,
          loadedEnd: 0,
          messagesHasMore: false,
          messagesHasNewer: false,
        };
      }
      return { projects: filtered };
    });
  },

  setProjectAlias: async (projectId: string, alias: string | null) => {
    const { source, projects } = get();
    const prev = projects;
    // 乐观更新
    set({ projects: projects.map(p =>
      p.id === projectId ? { ...p, alias } : p
    )});
    try {
      await api.setProjectAlias(source, projectId, alias);
    } catch (e) {
      set({ projects: prev }); // 回滚
      throw e;
    }
  },

  loadMoreMessages: async () => {
    // Extend the loaded window backwards (towards older messages).
    const state = get();
    if (
      !state.selectedFilePath ||
      !state.messagesHasMore ||
      state.messagesLoading ||
      state.loadedStart <= 0
    ) {
      return;
    }

    const requestEnd = state.loadedStart;
    const requestStart = Math.max(0, requestEnd - MAIN_MESSAGES_PAGE_SIZE);
    const request = beginMessagesRequest(state);
    set({ messagesLoading: true, olderPageFailed: false });
    try {
      const response = await traceMessagesRequest(
        "older",
        {
          source: state.source,
          requestedStart: requestStart,
          requestedEnd: requestEnd,
        },
        () =>
          api.getMessagesRange(
            state.source,
            state.selectedFilePath!,
            requestStart,
            requestEnd,
          ),
      );
      const result = response.result;
      const current = get();
      if (!isCurrentMessagesRequest(current, request)) return;
      if (current.loadedStart !== state.loadedStart || current.loadedEnd !== state.loadedEnd) {
        set({ messagesLoading: false });
        return;
      }
      // Defensive: if the file grew under us, the backend's `total` is the
      // source of truth.
      const total = result.total;
      const newStart = result.start;
      // A non-contiguous page is not an end marker. The load-all loop
      // stops when loadedStart does not advance.
      const madeProgress =
        result.messages.length > 0 && newStart < current.loadedStart &&
        result.end === current.loadedStart && result.end - newStart === result.messages.length;
      if (!madeProgress) {
        console.warn(
          "loadMoreMessages: backend returned no progress",
          { requestStart, requestEnd, resultStart: newStart, resultLen: result.messages.length },
        );
        set({
          olderPageFailed: true,
          messagesLoading: false,
        });
        recordPerfDiagnostic("messages.store_skipped", undefined, {
          requestId: response.requestId,
          stage: "older",
          reason: "no-progress",
        });
        return;
      }
      markPendingMessageCommit({
        requestId: response.requestId,
        stage: "older",
        responseAt: response.responseAt,
      });
      set({
        messages: [...result.messages, ...current.messages],
        messagesTotal: total,
        loadedStart: newStart,
        messagesHasMore: newStart > 0,
        messagesHasNewer: current.loadedEnd < total,
        messagesLoading: false,
      });
      recordPerfDiagnostic("messages.store_applied", undefined, {
        requestId: response.requestId,
        stage: "older",
        loadedStart: newStart,
        loadedEnd: current.loadedEnd,
        total,
      });
    } catch (e) {
      if (!isCurrentMessagesRequest(get(), request)) return;
      console.error("Failed to load more messages:", e);
      set({ olderPageFailed: true, messagesLoading: false });
    }
  },

  loadNewerMessages: async () => {
    // Extend the loaded window forwards (towards newer messages). Only
    // meaningful after a `jumpToMessageIndex` since selectSession starts
    // at the tail.
    const state = get();
    if (
      !state.selectedFilePath ||
      !state.messagesHasNewer ||
      state.messagesLoading ||
      state.loadedEnd >= state.messagesTotal
    ) {
      return;
    }

    const requestStart = state.loadedEnd;
    const requestEnd = Math.min(
      state.messagesTotal,
      state.loadedEnd + MAIN_MESSAGES_PAGE_SIZE,
    );
    const request = beginMessagesRequest(state);
    set({ messagesLoading: true, newerPageFailed: false });
    try {
      const response = await traceMessagesRequest(
        "newer",
        {
          source: state.source,
          requestedStart: requestStart,
          requestedEnd: requestEnd,
        },
        () =>
          api.getMessagesRange(
            state.source,
            state.selectedFilePath!,
            requestStart,
            requestEnd,
          ),
      );
      const result = response.result;
      const current = get();
      if (!isCurrentMessagesRequest(current, request)) return;
      if (current.loadedStart !== state.loadedStart || current.loadedEnd !== state.loadedEnd) {
        set({ messagesLoading: false });
        return;
      }
      const total = result.total;
      const newEnd = result.end;
      const madeProgress =
        result.messages.length > 0 && newEnd > current.loadedEnd &&
        result.start === current.loadedEnd && newEnd - result.start === result.messages.length;
      if (!madeProgress) {
        console.warn(
          "loadNewerMessages: backend returned no progress",
          { requestStart, requestEnd, resultEnd: newEnd, resultLen: result.messages.length },
        );
        set({
          newerPageFailed: true,
          messagesLoading: false,
        });
        recordPerfDiagnostic("messages.store_skipped", undefined, {
          requestId: response.requestId,
          stage: "newer",
          reason: "no-progress",
        });
        return;
      }
      markPendingMessageCommit({
        requestId: response.requestId,
        stage: "newer",
        responseAt: response.responseAt,
      });
      set({
        messages: [...current.messages, ...result.messages],
        messagesTotal: total,
        loadedEnd: newEnd,
        messagesHasMore: current.loadedStart > 0,
        messagesHasNewer: newEnd < total,
        messagesLoading: false,
      });
      recordPerfDiagnostic("messages.store_applied", undefined, {
        requestId: response.requestId,
        stage: "newer",
        loadedStart: current.loadedStart,
        loadedEnd: newEnd,
        total,
      });
    } catch (e) {
      if (!isCurrentMessagesRequest(get(), request)) return;
      console.error("Failed to load newer messages:", e);
      set({ newerPageFailed: true, messagesLoading: false });
    }
  },

  jumpToMessageIndex: async (targetIndex: number, signal?: AbortSignal) => {
    // Replace the loaded window with one centered on `targetIndex`. Used
    // by TOC navigation when the target message is currently outside the
    // loaded range.
    const state = get();
    if (!state.selectedFilePath || signal?.aborted) return;

    const total = state.messagesTotal;
    if (total <= 0) return;

    const clampedTarget = Math.max(0, Math.min(targetIndex, total - 1));
    const requestStart = Math.max(0, clampedTarget - JUMP_HALF_WINDOW);
    const requestEnd = Math.min(total, clampedTarget + JUMP_HALF_WINDOW + 1);

    // Already covered? Nothing to do.
    if (state.loadedStart <= requestStart && state.loadedEnd >= requestEnd) {
      return;
    }

    set({ messagesLoading: true, messagesError: null, messagesGeneration: state.messagesGeneration + 1, ...NO_PAGE_FAILURES });
    const request = beginMessagesRequest(get());
    try {
      const response = await traceMessagesRequest(
        "jump",
        {
          source: state.source,
          requestedStart: requestStart,
          requestedEnd: requestEnd,
        },
        () =>
          api.getMessagesRange(
            state.source,
            state.selectedFilePath!,
            requestStart,
            requestEnd,
          ),
      );
      const result = response.result;
      const current = get();
      if (!isCurrentMessagesRequest(current, request)) return;
      if (signal?.aborted) {
        set({ messagesLoading: false });
        return;
      }
      const newTotal = result.total;
      markPendingMessageCommit({
        requestId: response.requestId,
        stage: "jump",
        responseAt: response.responseAt,
      });
      set({
        messages: result.messages,
        messagesTotal: newTotal,
        loadedStart: result.start,
        loadedEnd: result.end,
        messagesHasMore: result.start > 0,
        messagesHasNewer: result.end < newTotal,
        messagesLoading: false,
      });
      recordPerfDiagnostic("messages.store_applied", undefined, {
        requestId: response.requestId,
        stage: "jump",
        loadedStart: result.start,
        loadedEnd: result.end,
        total: newTotal,
      });
    } catch (e) {
      if (!isCurrentMessagesRequest(get(), request)) return;
      if (signal?.aborted) {
        set({ messagesLoading: false });
        return;
      }
      console.error("Failed to jump to message:", e);
      set({ messagesLoading: false, messagesError: e instanceof Error ? e.message : String(e) });
    }
  },

  search: async (query: string) => {
    const { source, searchScope: scope } = get();
    const version = ++searchRequestVersion;
    const isCurrent = () => version === searchRequestVersion && get().source === source &&
      get().searchQuery === query && get().searchScope === scope;
    const hasQuery = query.trim().length > 0;
    set({ searchQuery: query, searchLoading: hasQuery, searchResults: [], searchError: null });
    if (!hasQuery) return;
    try {
      const results = await api.globalSearch(source, query, 50, scope);
      if (!isCurrent()) return;
      set({ searchResults: results, searchLoading: false });
    } catch (e) {
      if (!isCurrent()) return;
      console.error("Failed to search:", e);
      set({ searchLoading: false, searchError: errorMessage(e) });
    }
  },

  setSearchScope: (scope, query = get().searchQuery) => {
    set({ searchScope: scope, searchResults: [], searchError: null });
    void get().search(query);
  },

  loadStats: async () => {
    const requestSource = get().source;
    const requestTimeZone = get().timeZone || getSystemTimeZone();
    set({ statsLoading: true, statsIsFirstBuild: null });
    try {
      const tokenSummary = await api.getStats(requestSource, requestTimeZone);
      if (
        get().source !== requestSource ||
        (get().timeZone || getSystemTimeZone()) !== requestTimeZone
      ) return;
      set({ tokenSummary, statsLoading: false, statsIsFirstBuild: tokenSummary.isFirstBuild });
    } catch (e) {
      console.error("Failed to load stats:", e);
      if (
        get().source === requestSource &&
        (get().timeZone || getSystemTimeZone()) === requestTimeZone
      ) set({ statsLoading: false });
    }
  },

  setRequestLogFilter: (filter: RequestLogFilter) => {
    requestLogVersion += 1;
    const previous = get().requestLogFilter;
    const next = mergeRequestLogFilter(previous, filter);
    set({
      ...(requestLogQueryChanged(previous, next) ? emptyRequestLog() : {}),
      requestLogFilter: next,
      requestLogLoading: false,
      requestLogError: null,
    });
  },

  loadRequestLog: async (filterOverride?: RequestLogFilter) => {
    const requestSource = get().source;
    const requestTimeZone = get().timeZone || getSystemTimeZone();
    const previous = get().requestLogFilter;
    const filter = mergeRequestLogFilter(previous, filterOverride);
    const version = ++requestLogVersion;
    const isCurrent = () => version === requestLogVersion &&
      get().source === requestSource &&
      (get().timeZone || getSystemTimeZone()) === requestTimeZone;
    set({
      ...(requestLogQueryChanged(previous, filter) ? emptyRequestLog() : {}),
      requestLogFilter: filter,
      requestLogLoading: true,
      requestLogError: null,
    });
    try {
      const page = await api.getRequestLog(requestSource, {
        ...filter,
        timeZone: requestTimeZone,
      });
      if (!isCurrent()) return;
      set({
        requestLog: page.records,
        requestLogTotal: page.total,
        requestLogTotalCost: page.totalCostUsd,
        requestLogHasUnpricedUsage: page.hasUnpricedUsage,
        requestLogPage: page.page,
        requestLogPageSize: page.pageSize,
        requestLogHasMore: page.hasMore,
        requestLogFilter: { ...filter, page: page.page, pageSize: page.pageSize },
        requestLogLoading: false,
      });
    } catch (e) {
      if (!isCurrent()) return;
      set({ requestLogLoading: false, requestLogError: e instanceof Error ? e.message : String(e) });
    }
  },

  loadProjectCosts: async () => {
    const requestSource = get().source;
    set({ projectCostsLoading: true });
    try {
      const projectCosts = await api.getProjectCosts(requestSource);
      if (get().source !== requestSource) return;
      set({ projectCosts, projectCostsLoading: false });
    } catch (e) {
      console.error("Failed to load project costs:", e);
      if (get().source === requestSource) {
        set({ projectCostsLoading: false });
      }
    }
  },

  loadSessionCost: async (filePath: string, force = false) => {
    const cached = get().sessionCosts[filePath];
    if (cached && !force) return cached;
    const requestSource = get().source;
    const key = `${requestSource}\u0000${normalizeFilePath(filePath)}`;
    const existing = sessionCostsInFlight.get(key);
    if (existing) return existing;

    const request = (async () => {
      try {
        const summary = await api.getSessionCost(requestSource, filePath);
        if (get().source !== requestSource) return null;
        set((state) => ({
          sessionCosts: { ...state.sessionCosts, [filePath]: summary },
        }));
        return summary;
      } catch (e) {
        console.error("Failed to load session cost:", e);
        return null;
      }
    })().finally(() => {
      if (sessionCostsInFlight.get(key) === request) {
        sessionCostsInFlight.delete(key);
      }
    });
    sessionCostsInFlight.set(key, request);
    return request;
  },

  clearSelection: () => {
    set({
      selectedProject: null,
      selectedFilePath: null,
      sessions: [],
      messages: [],
      messagesGeneration: get().messagesGeneration + 1,
      ...NO_PAGE_FAILURES,
      messagesLoading: false,
      messagesError: null,
      messagesTotal: 0,
      loadedStart: 0,
      loadedEnd: 0,
      messagesHasMore: false,
      messagesHasNewer: false,
    });
  },

  reloadLatestMessages: async () => {
    const { source: currentSource, selectedFilePath } = get();
    if (!selectedFilePath) return;
    set({ messagesGeneration: get().messagesGeneration + 1, messagesLoading: true, ...NO_PAGE_FAILURES });
    const request = beginMessagesRequest(get());
    try {
      const response = await traceMessagesRequest(
        "reload",
        {
          source: currentSource,
          page: 0,
          pageSize: MAIN_MESSAGES_PAGE_SIZE,
          fromEnd: true,
        },
        () =>
          api.getMessages(
            currentSource,
            selectedFilePath,
            0,
            MAIN_MESSAGES_PAGE_SIZE,
            true,
          ),
      );
      const result = response.result;
      if (!isCurrentMessagesRequest(get(), request)) return;
      const loadedStart = Math.max(0, result.total - result.messages.length);
      const current = get();
      const unchanged =
        sameMessages(current.messages, result.messages) &&
        current.messagesTotal === result.total &&
        current.loadedStart === loadedStart &&
        current.loadedEnd === result.total &&
        current.messagesHasMore === (loadedStart > 0) &&
        !current.messagesHasNewer;
      if (unchanged) {
        recordPerfDiagnostic("messages.store_skipped", undefined, {
          requestId: response.requestId,
          stage: "reload",
          reason: "same-snapshot",
        });
        return;
      }

      markPendingMessageCommit({
        requestId: response.requestId,
        stage: "reload",
        responseAt: response.responseAt,
      });
      set({
        messages: result.messages,
        messagesTotal: result.total,
        loadedStart,
        loadedEnd: result.total,
        messagesHasMore: loadedStart > 0,
        messagesHasNewer: false,
      });
      recordPerfDiagnostic("messages.store_applied", undefined, {
        requestId: response.requestId,
        stage: "reload",
        loadedStart,
        loadedEnd: result.total,
        total: result.total,
      });
    } catch {
      // silent
    } finally {
      if (isCurrentMessagesRequest(get(), request)) set({ messagesLoading: false });
    }
  },

  refreshInBackground: async (
    forceReload = false,
    rebuildProjects = false,
    context = {},
  ) => {
    const { source, selectedProject } = get();
    const reason = context.reason ?? "action";
    const refreshStartedAt = performance.now();
    let listsChanged = false;
    try {
      const loadProjects = rebuildProjects
        ? api.rebuildProjectsCache
        : forceReload
          ? api.refreshProjectsCache
          : api.getProjects;
      const loadSessions = forceReload
        ? api.refreshSessionsCache
        : api.getSessions;
      const projects = await loadProjects(source);
      if (get().source !== source) return;

      if (selectedProject) {
        // Fetch sessions first, then update projects + sessions atomically
        // to avoid sessionCount flashing between raw file count and filtered count
        const all = await loadSessions(source, selectedProject);
        if (
          get().source !== source ||
          get().selectedProject !== selectedProject
        ) {
          return;
        }
        // 后端 v3 起返回全分类（含 Empty + Corrupt），拆成 sessions / invalidSessions。
        const validSessions = all.filter(
          (s) => (s.status ?? "valid") === "valid",
        );
        const invalidSessions = all.filter(
          (s) => (s.status ?? "valid") !== "valid",
        );
        const nextProjects = projects.map((project) =>
          project.id === selectedProject &&
          project.sessionCount !== validSessions.length
            ? { ...project, sessionCount: validSessions.length }
            : project,
        );
        const current = get();
        const projectsChanged = !sameProjects(current.projects, nextProjects);
        const sessionsChanged = !sameSessions(current.sessions, validSessions);
        const invalidChanged = !sameSessions(
          current.invalidSessions,
          invalidSessions,
        );
        listsChanged = projectsChanged || sessionsChanged || invalidChanged;
        if (listsChanged) {
          set({
            ...(projectsChanged ? { projects: nextProjects } : {}),
            ...(sessionsChanged ? { sessions: validSessions } : {}),
            ...(invalidChanged ? { invalidSessions } : {}),
          });
        }
      } else {
        const current = get();
        if (!sameProjects(current.projects, projects)) {
          listsChanged = true;
          set({ projects });
        }
      }
    } catch (e) {
      console.error("Background refresh failed:", e);
    }

    recordPerfDiagnostic(
      "background_refresh.completed",
      performance.now() - refreshStartedAt,
      {
        reason,
        source,
        forceReload,
        changedPaths: context.changedPaths?.length ?? null,
        listsChanged,
      },
    );

    // 静默刷新当前会话消息（仅当窗口贴在尾部，不打断用户上翻历史/跳转后正在浏览中段）
    const { selectedFilePath, loadedEnd, messagesTotal, messagesLoading, source: currentSource } = get();
    const atTail = loadedEnd >= messagesTotal && messagesTotal > 0;
    // `messagesLoading` 守卫：用户正在点"加载全部"时 handleLoadAll 在循环
    // 调 loadMoreMessages，这里不能再发请求把 messages 覆盖回尾部窗口
    // ——否则刚加载的历史被擦掉、外层循环又重新加载，进度数字就会循环波动。
    if (!selectedFilePath || !atTail || messagesLoading) return;
    if (!pathsIncludeFile(context.changedPaths, selectedFilePath)) {
      recordPerfDiagnostic("messages.refresh_skipped", undefined, {
        stage: "background",
        reason: "unrelated-file-change",
        refreshReason: reason,
      });
      return;
    }
    const request = beginMessagesRequest(get());
    try {
      const response = await traceMessagesRequest(
        "background",
        {
          source: currentSource,
          page: 0,
          pageSize: MAIN_MESSAGES_PAGE_SIZE,
          fromEnd: true,
          refreshReason: reason,
        },
        () =>
          api.getMessages(
            currentSource,
            selectedFilePath,
            0,
            MAIN_MESSAGES_PAGE_SIZE,
            true,
          ),
      );
      const result = response.result;
      const after = get();
      if (
        !isCurrentMessagesRequest(after, request) ||
        after.loadedEnd < after.messagesTotal ||
        after.messagesLoading
      ) {
        return;
      }
      // 用户已上翻历史超出默认尾部页：只更新总数 + 标记有新消息，不替换 messages
      // ——替换会把已加载历史擦掉，又把 handleLoadAll 的循环踢回起点（进度循环波动）。
      const userExpanded = after.loadedStart < Math.max(0, after.messagesTotal - MAIN_MESSAGES_PAGE_SIZE);
      if (userExpanded) {
        if (result.total === after.messagesTotal) {
          recordPerfDiagnostic("messages.store_skipped", undefined, {
            requestId: response.requestId,
            stage: "background",
            reason: "expanded-window-unchanged",
          });
          return;
        }
        set({
          messagesTotal: result.total,
          messagesHasNewer: after.loadedEnd < result.total,
        });
        return;
      }
      // 普通的尾部追加场景（窗口本来就只有最后一页）：照旧整段替换。
      const newStart = Math.max(0, result.total - result.messages.length);
      const unchanged =
        sameMessages(after.messages, result.messages) &&
        after.messagesTotal === result.total &&
        after.loadedStart === newStart &&
        after.loadedEnd === result.total &&
        after.messagesHasMore === (newStart > 0) &&
        !after.messagesHasNewer;
      if (unchanged) {
        recordPerfDiagnostic("messages.store_skipped", undefined, {
          requestId: response.requestId,
          stage: "background",
          reason: "same-snapshot",
        });
        return;
      }

      markPendingMessageCommit({
        requestId: response.requestId,
        stage: "background",
        responseAt: response.responseAt,
      });
      set({
        messages: result.messages,
        messagesTotal: result.total,
        loadedStart: newStart,
        loadedEnd: result.total,
        ...NO_PAGE_FAILURES,
        messagesHasMore: newStart > 0,
        messagesHasNewer: false,
      });
      recordPerfDiagnostic("messages.store_applied", undefined, {
        requestId: response.requestId,
        stage: "background",
        loadedStart: newStart,
        loadedEnd: result.total,
        total: result.total,
      });
    } catch {
      // 静默失败
    }
  },

  updateSessionMeta: async (
    sessionId: string,
    alias: string | null,
    tags: string[]
  ) => {
    const { source, selectedProject, sessions } = get();
    if (!selectedProject) return;
    const session = sessions.find(s => s.sessionId === sessionId);
    const filePath = session?.filePath ?? null;
    await api.updateSessionMeta(source, selectedProject, sessionId, alias, tags, filePath);
    if (get().source === source) set(resetCrossProjectTags());
    // Update local state
    set((state) => ({
      sessions: state.sessions.map((s) =>
        s.sessionId === sessionId
          ? { ...s, alias, tags: tags.length > 0 ? tags : null }
          : s
      ),
    }));
    // Refresh tags
    get().loadAllTags();
  },

  loadAllTags: async () => {
    const { source, selectedProject } = get();
    if (!selectedProject) return;
    try {
      const allTags = await api.getAllTags(source, selectedProject);
      // Drop the result if the user switched source/project while we were
      // waiting — otherwise stale tags would land on the new view.
      const latest = get();
      if (latest.source !== source || latest.selectedProject !== selectedProject) {
        return;
      }
      set({ allTags });
    } catch (e) {
      console.error("Failed to load tags:", e);
    }
  },

  setTagFilter: (tags: string[]) => {
    set({ tagFilter: tags });
  },

  loadCrossProjectTags: async (force = false) => {
    const { source, crossProjectTagsStatus } = get();
    if (crossProjectTagsStatus === "loading") {
      return crossProjectTagsInFlight ?? undefined;
    }
    // Empty is a valid loaded result. Failed requests wait for explicit retry.
    if (!force && crossProjectTagsStatus !== "idle") return;
    const version = ++crossProjectTagsVersion;
    set({ crossProjectTagsStatus: "loading", crossProjectTagsError: null });
    const request = (async () => {
      try {
        const crossProjectTags = await api.getCrossProjectTags(source);
        if (version !== crossProjectTagsVersion) return;
        set({ crossProjectTags, crossProjectTagsStatus: "loaded" });
      } catch (e) {
        if (version !== crossProjectTagsVersion) return;
        set({ crossProjectTagsStatus: "error", crossProjectTagsError: errorMessage(e) });
      } finally {
        if (version === crossProjectTagsVersion) crossProjectTagsInFlight = null;
      }
    })();
    crossProjectTagsInFlight = request;
    return request;
  },

  setGlobalTagFilter: (tags: string[]) => {
    set({ globalTagFilter: tags });
  },

  loadBookmarks: async () => {
    set({ bookmarksLoading: true });
    try {
      const bookmarks = await api.listBookmarks();
      set({ bookmarks, bookmarksLoading: false });
    } catch (e) {
      console.error("Failed to load bookmarks:", e);
      set({ bookmarksLoading: false });
    }
  },

  addBookmark: async (bookmark) => {
    try {
      const created = await api.addBookmark(bookmark);
      set((state) => ({ bookmarks: [...state.bookmarks, created] }));
    } catch (e) {
      console.error("Failed to add bookmark:", e);
    }
  },

  removeBookmark: async (id) => {
    try {
      await api.removeBookmark(id);
      set((state) => ({
        bookmarks: state.bookmarks.filter((b) => b.id !== id),
      }));
    } catch (e) {
      console.error("Failed to remove bookmark:", e);
    }
  },

  isBookmarked: (sessionId, messageId) => {
    return get().bookmarks.some(
      (b) => b.sessionId === sessionId && b.messageId === (messageId ?? null)
    );
  },

  loadRecycledItems: async () => {
    set({ recyclebinLoading: true });
    try {
      const recycledItems = await api.listRecycledItems();
      set({ recycledItems, recyclebinLoading: false });
    } catch (e) {
      console.error("Failed to load recycled items:", e);
      set({ recyclebinLoading: false });
    }
  },

  restoreItem: async (id: string) => {
    await api.restoreRecycledItem(id);
    set(resetCrossProjectTags());
    set((state) => ({
      recycledItems: state.recycledItems.filter((item) => item.id !== id),
    }));
    // Refresh projects/sessions list so the restored item shows up
    void get().refreshInBackground(true);
  },

  permanentlyDeleteItem: async (id: string) => {
    await api.permanentlyDeleteRecycledItem(id);
    set((state) => ({
      recycledItems: state.recycledItems.filter((item) => item.id !== id),
    }));
  },

  emptyRecyclebin: async () => {
    await api.emptyRecyclebin();
    set({ recycledItems: [] });
  },

  cleanupOrphanDirs: async () => {
    const { source } = get();
    const count = await api.cleanupOrphanDirs(source);
    // 刷新回收站列表
    if (count > 0) {
      const recycledItems = await api.listRecycledItems();
      set({ recycledItems });
    }
    return count;
  },
}));
