export interface ProjectEntry {
  source: string;
  id: string;
  displayPath: string;
  shortName: string;
  sessionCount: number;
  lastModified: string | null;
  modelProvider: string | null;
  alias: string | null;
  pathExists: boolean;
  /** Codex only: synthetic "unrooted" project that buckets sessions with no
   *  cwd by date. Real cwd projects keep this falsy. */
  isVirtual?: boolean;
  /** Path of the repository this project is a Git worktree of; equals the
   *  repository's `displayPath` when that is listed as well. */
  worktreeOf?: string;
  worktreeName?: string;
}

/** Where a source keeps its sessions on the selected machine. */
export interface SourceLocation {
  source: string;
  /** Session roots that exist (Antigravity can have several). */
  paths: string[];
  /** The default root, shown when none exists yet. */
  defaultPath: string | null;
}

/** A discovered skill (one `SKILL.md` directory). Mirrors the Rust
 *  `SkillEntry` in session-core. */
export interface SkillEntry {
  name: string;
  description: string;
  /** Absolute path to the skill's SKILL.md. */
  path: string;
  scope: "global" | "project" | "plugin" | "shared";
  /** For plugin skills: the marketplace / source dir name. */
  sourceLabel: string | null;
  slug: string;
  /** True when the skill dir is a symlink (deleting only removes the link). */
  isSymlink: boolean;
}

/** Grouped result of a skills scan for one source. Mirrors Rust `SkillsResult`. */
export interface SkillsResult {
  /** The source's own skills directory (e.g. ~/.codex/skills). */
  global: SkillEntry[];
  globalRoot: string | null;
  /** The shared store ~/.agents/skills (read-only). */
  shared: SkillEntry[];
  sharedRoot: string | null;
  /** Claude only. */
  plugin: SkillEntry[];
  /** Claude only. */
  project: SkillEntry[];
  projectPath: string | null;
}

/** Outcome of importing skills from an archive. Mirrors Rust `ImportResult`. */
export interface ImportResult {
  imported: string[];
  skipped: string[];
  errors: string[];
}

/** Writable skill scopes (plugin skills are read-only here). */
export type SkillScope = "global" | "project";

/** Scan-time health classification of a session file.
 *  - `valid`   — has messages and JSONL parsed cleanly.
 *  - `empty`   — file exists but has no user/assistant messages.
 *  - `corrupt` — has messages but a non-last line failed to parse
 *               (typically mid-file NUL bytes from a crashed CC writer). */
export type SessionStatus = "valid" | "empty" | "corrupt";

export interface SessionIndexEntry {
  source: string;
  sessionId: string;
  filePath: string;
  firstPrompt: string | null;
  /** Codex only: Codex Desktop's human-readable thread title from
   *  session_index.jsonl. Preferred over firstPrompt for display. */
  threadName: string | null;
  messageCount: number;
  created: string | null;
  modified: string | null;
  gitBranch: string | null;
  projectPath: string | null;
  // Claude-specific
  isSidechain: boolean | null;
  // Codex-specific
  cwd: string | null;
  modelProvider: string | null;
  cliVersion: string | null;
  // User metadata
  alias: string | null;
  tags: string[] | null;
  /** Optional for backward compat with older API responses. Treat
   *  missing value as `"valid"` for main-list rows and `"empty"` for
   *  rows returned by `getInvalidSessions`. */
  status?: SessionStatus;
  /** Codex only: the rollout lives under archived_sessions/. */
  archived?: boolean;
  /** Codex only: the rollout is stored as .jsonl.zst. */
  compressed?: boolean;
  /** The transcript is still being counted in the background: messageCount is
   *  a lower bound, and the session must not be treated as empty. */
  messageCountPending?: boolean;
  /** Antigravity only: JSONL transcript was missing or unreadable, so dialogue
   *  was recovered read-only from `conversation_summaries.db` (`conversations_fts`). */
  ftsRecovered?: boolean;
}

export type DisplayContentBlock =
  | { type: "text"; text: string }
  | { type: "thinking"; thinking: string }
  | { type: "tool_use"; id: string; name: string; input: string }
  // Serialized as-is by the backend (the variant fields are not camelCased).
  | { type: "tool_result"; tool_use_id: string; content: string; is_error: boolean }
  | { type: "reasoning"; text: string }
  | { type: "function_call"; name: string; arguments: string; call_id: string }
  | { type: "function_call_output"; call_id: string; output: string }
  // A placeholder: the bytes are fetched on demand with `image_ref` (null = not loadable).
  | { type: "image"; media_type: string | null; byte_size: number | null; image_ref: string | null };

/** One image fetched through `getMessageImage`. */
export interface MessageImage {
  mediaType: string;
  dataBase64: string;
}

export interface DisplayMessage {
  uuid: string | null;
  parentUuid: string | null;
  role: string;
  timestamp: string | null;
  model: string | null;
  content: DisplayContentBlock[];
}

export interface SessionBlockMatch {
  messageIndex: number;
  blockIndex: number;
  count: number;
}

/** Session-wide navigation metadata for a user question. */
export interface QuestionIndexEntry {
  messageIndex: number;
  messageId: string;
  preview: string;
  timestamp: string | null;
  parentMessageIndex: number | null;
  replyPreview: string;
  replyModel: string | null;
  replyTimestamp: string | null;
  hasTool: boolean;
}

export interface MessageLocation {
  /** Absolute DisplayMessage index, or null when the ID no longer exists. */
  messageIndex: number | null;
}

export interface PaginatedMessages {
  messages: DisplayMessage[];
  total: number;
  page: number;
  pageSize: number;
  hasMore: boolean;
}

/** Result of a range-based message load `[start, end)`. */
export interface RangeMessages {
  messages: DisplayMessage[];
  total: number;
  start: number;
  end: number;
}

export interface TrajectoryTokenUsage {
  inputTokens: number;
  cachedInputTokens: number;
  outputTokens: number;
  reasoningOutputTokens: number;
  totalTokens: number;
}

export interface TrajectorySession {
  id: string;
  title: string;
  cwd: string | null;
  model: string | null;
  effort: string | null;
  originator: string | null;
  sourceKind: string | null;
  startedAt: string | null;
  updatedAt: string | null;
  archived: boolean;
  parentThreadId: string | null;
  agentPath: string | null;
  gitBranch: string | null;
}

export interface TrajectoryStats {
  turns: number;
  records: number;
  visibleRecords: number;
  toolCalls: number;
  failedTools: number;
  compactions: number;
  tokens: TrajectoryTokenUsage | null;
  durationMs: number | null;
}

export interface TrajectoryTurn {
  index: number;
  id: string | null;
  startedAt: string | null;
  completedAt: string | null;
  durationMs: number | null;
  timeToFirstTokenMs: number | null;
  status: "running" | "complete" | "error" | "aborted" | string;
  error: string | null;
  records: number;
  steps: number;
  modelCalls: number;
  usage: TrajectoryTokenUsage | null;
  model: string | null;
}

export interface TrajectoryRecord {
  index: number;
  turn: number;
  step: number | null;
  kind: "user" | "assistant" | "reasoning" | "tool" | "subagent" | "compaction" | string;
  event: string;
  summary: string;
  timestamp: string | null;
  startedAt: string | null;
  completedAt: string | null;
  durationMs: number | null;
  status: "running" | "complete" | "error" | "aborted" | string;
  input: string | null;
  output: string | null;
  callId: string | null;
  tokenUsage: TrajectoryTokenUsage | null;
}

export interface TrajectoryWarning {
  code: string;
  line: number;
  message: string;
}

export interface TrajectoryPagination {
  complete: boolean;
  firstRecord: number | null;
  lastRecord: number | null;
  earlierRecords: number;
  laterRecords: number;
  hasEarlier: boolean;
  hasLater: boolean;
  nextBeforeRecord: number | null;
}

export interface Trajectory {
  schemaVersion: number;
  generatedAt: string;
  session: TrajectorySession;
  stats: TrajectoryStats;
  pagination: TrajectoryPagination;
  turns: TrajectoryTurn[];
  records: TrajectoryRecord[];
  warnings: TrajectoryWarning[];
}

export interface TokenUsageSummary {
  totalInputTokens: number;
  totalOutputTokens: number;
  totalCacheReadTokens: number;
  totalCacheCreationTokens: number;
  totalTokens: number;
  totalCostUsd: number;
  tokensByModel: Record<string, number>;
  costByModel: Record<string, number>;
  unpricedModels: string[];
  dailyTokens: DailyTokenEntry[];
  sessionCount: number;
  messageCount: number;
  isFirstBuild: boolean;
  /** Part of the totals whose session files are gone. Older nodes omit it. */
  deletedUsage?: DeletedUsage;
  /** Why the usage ledger is unavailable, or that a damaged one was replaced. */
  ledgerWarning?: string | null;
}

export interface DeletedUsage {
  sessionCount: number;
  requestCount: number;
  totalTokens: number;
  costUsd: number;
}

export interface DailyTokenEntry {
  date: string;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheCreationTokens: number;
  totalTokens: number;
  costUsd: number;
  tokensByModel: Record<string, number>;
  costByModel: Record<string, number>;
  unpricedModels: string[];
  messageCount: number;
  /** Per-model cache hit ratio for this day. */
  cacheHitRatioByModel: Record<string, number>;
  /** Part of this day whose session files are gone. Older nodes omit it. */
  deletedMessageCount?: number;
  deletedTotalTokens?: number;
  deletedCostUsd?: number;
}

/** Where model prices come from and how the optional online update is doing. */
export interface PricingStatus {
  autoUpdate: boolean;
  refreshing: boolean;
  /** "online" when downloaded prices are in use, otherwise the built-in snapshot. */
  activeSource: "online" | "snapshot";
  snapshotGeneratedAt: string | null;
  snapshotModelCount: number;
  onlineFetchedAt: string | null;
  onlineModelCount: number | null;
  onlineSourceUrl: string | null;
  lastAttemptAt: string | null;
  lastError: string | null;
}

/** The optional full-text index behind the global search. */
export interface SearchIndexStatus {
  enabled: boolean;
  /** The index was cleared and is not built again until a rebuild. */
  paused: boolean;
  building: boolean;
  indexedSessions: number;
  totalSessions: number;
  /** Indexed only in part; searches still read these files. */
  partialSessions: number;
  sizeBytes: number;
  lastError: string | null;
}

/** The record that keeps the usage of sessions whose files are gone. */
export interface UsageLedgerStatus {
  available: boolean;
  error: string | null;
  /** Deleting a session in the app also deletes its usage. */
  deleteWithSession: boolean;
  sizeBytes: number;
  /** Sessions deleted before this moment are not covered. */
  createdAt: string | null;
  sessionCount: number;
  requestCount: number;
  deletedSessionCount: number;
  deletedRequestCount: number;
  path: string | null;
  /** Damaged ledgers that were kept. */
  preservedFiles: string[];
}

/** Single assistant request as recorded in a JSONL file. */
export interface RequestRecord {
  timestamp: string;
  source: string;
  projectId: string;
  sessionId: string;
  filePath: string;
  model: string;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheCreationTokens: number;
  totalTokens: number;
  costUsd: number;
  isPriced: boolean;
  /** Milliseconds between the preceding user message and this assistant message. */
  durationMs: number | null;
  messageUuid: string | null;
  /** The session file is gone, so there is nothing to open. */
  sourceDeleted?: boolean;
}

export interface RequestLogPage {
  records: RequestRecord[];
  total: number;
  page: number;
  pageSize: number;
  hasMore: boolean;
  totalCostUsd: number;
  totalInputTokens: number;
  totalOutputTokens: number;
  totalCacheReadTokens: number;
  totalCacheCreationTokens: number;
  hasUnpricedUsage: boolean;
}

export interface ProjectCostEntry {
  source: string;
  projectId: string;
  displayName: string;
  requestCount: number;
  totalTokens: number;
  cacheReadTokens: number;
  costUsd: number;
  hasUnpricedUsage: boolean;
  /** Requests whose session file is gone. Older nodes omit it. */
  deletedRequestCount?: number;
}

export interface SessionCostSummary {
  source: string;
  sessionId: string;
  filePath: string;
  requestCount: number;
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheCreationTokens: number;
  totalTokens: number;
  costUsd: number;
  avgCostUsd: number | null;
  requests: RequestRecord[];
}

export interface RequestLogFilter {
  projectId?: string | null;
  sessionId?: string | null;
  startDate?: string | null;
  endDate?: string | null;
  model?: string | null;
  /** true: only requests whose session file is gone; false: only the others. */
  sourceDeleted?: boolean | null;
  page?: number;
  pageSize?: number;
  timeZone?: string;
}

export interface SearchResult {
  source: string;
  projectId: string;
  projectName: string;
  sessionId: string;
  firstPrompt: string | null;
  /** Codex only: Codex Desktop thread title. Preferred over firstPrompt. */
  threadName: string | null;
  alias: string | null;
  tags: string[] | null;
  matchedText: string;
  role: string;
  timestamp: string | null;
  filePath: string;
  totalMessageCount: number;
  matchedMessageId: string | null;
}

export interface SearchResponse {
  /** Newest sessions first. */
  results: SearchResult[];
  /** More matches exist than were returned. */
  truncated: boolean;
}

export interface SearchOptions {
  /** Only sessions carrying all of these tags. */
  tags?: string[];
  /** With `sequence`: a newer search of the same client stops the older one. */
  clientId?: string;
  sequence?: number;
}

export interface Bookmark {
  id: string;
  source: string;
  projectId: string;
  sessionId: string;
  filePath: string;
  messageId: string | null;
  preview: string;
  sessionTitle: string;
  projectName: string;
  createdAt: string;
}

export type DeleteLevel = "sessionOnly" | "withCcConfig";

/** 会话导出格式。 */
export type ExportFormat = "json" | "markdown" | "html";

/** 会话导出内容：完整 / 对话与工具摘要 / 仅对话。 */
export type ExportContent = "full" | "summary" | "conversation";

/** 冷启动扫描进度快照。 */
export interface ScanProgress {
  active: boolean;
  scanned: number;
  total: number;
  phase: string;
}

export interface DeleteResult {
  sessionsDeleted: number;
  configCleaned: boolean;
  bookmarksRemoved: number;
  /** Extra clean-up steps that failed although the project was deleted.
   *  Missing on older remote nodes. */
  cleanupWarnings?: string[];
}

export interface RecycledItem {
  id: string;
  itemType: string;
  reason: string;
  source: string;
  projectId: string;
  sessionTitle: string | null;
  projectName: string | null;
  originalPath: string;
  storedName: string;
  companionOriginalPath?: string | null;
  companionStoredName?: string | null;
  /** Grouped project entry (OMP / Grok): every recycled path of the project. */
  members?: { originalPath: string; storedName: string }[];
  movedAt: string;
}

/** Which thinking blocks a session repair removes. */
export type ThinkingRepairMode = "empty" | "all";

export interface ThinkingRepairReport {
  mode: ThinkingRepairMode;
  /** Thinking blocks without text (rejected by many relays). */
  emptyThinkingBlocks: number;
  /** Thinking blocks with text plus redacted thinking blocks. */
  otherThinkingBlocks: number;
  blocksRemoved: number;
  linesModified: number;
  linesRemoved: number;
  linksUpdated: number;
  applied: boolean;
  backupPath: string | null;
}

/** Request payload for read-only handoff context extraction. */
export interface HandoffRequest {
  source: string;
  filePath: string;
  slim: boolean;
  redactSecrets: boolean;
  includePrompt: boolean;
  includeArtifacts?: string[] | null;
  render: boolean;
}

export interface HandoffSourceFile {
  name: string;
  kind: "transcript" | "companion" | "fts" | "artifact" | string;
  sizeBytes: number;
}

export interface HandoffArtifactInfo {
  name: string;
  sizeBytes: number;
  modified: string | null;
}

export interface HandoffReport {
  title: string;
  source: string;
  project: string | null;
  sessionId: string | null;
  startedAt: string | null;
  endedAt: string | null;
  models: string[];
  messageCount: number;
  turnCount: number;
  sources: HandoffSourceFile[];
  mergedCompanion: boolean;
  companionRecoveredSteps: number;
  usedFtsFallback: boolean;
  /** Whether the underlying transcript was scanned line-by-line for corruption. */
  integrityChecked?: boolean;
  malformedLines: number;
  truncatedSteps: number[];
  missingStepRanges: string[];
  availableArtifacts: HandoffArtifactInfo[];
  includedArtifacts: string[];
  redactedCount: number;
  omittedNoiseBlocks: number;
  outputBytes: number;
  markdown: string | null;
}
