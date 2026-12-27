import { t } from "../i18n/index.js";
import { create } from "zustand";
import type {
  CliInstallation,
  CliConfig,
  ModelInfo,
  ChatMessage,
  ChatContentBlock,
  ChatPrompt,
  ChatSource,
  PermissionMode,
  PromptAnswer,
  TokenUsage,
} from "../types/chat";
import { api } from "../services/api";
import { applyAcpPlan, applyAcpToolCall, parseAcpLine, type AcpUsage } from "../services/acpStream";
import { parseCommonLine } from "../services/chatPrompt";
import {
  applyStreamDeltas,
  applyStreamUsage,
  closeStreamMessage,
  mergeAssistantMessage,
  openStreamMessage,
  queueDelta,
  settleStream,
  startStreamBlock,
  type StreamDelta,
} from "../services/chatStream";
import { readPermissionModes, writePermissionMode } from "../services/permissionMode";
import { generateUUID } from "../utils/id";
import { sourceHasCliConfig, sourceHasModelList, sourceUsesAcp } from "../utils/sources";

export const DEFAULT_CHAT_PANE_ID = "default";
// Resume calls reuse session IDs, so a separate identity protects each
// startup promise from overwriting a later turn in the same pane.
const paneChatRequests = new Map<string, symbol>();
let nextChatTurnId = 0;

/** Text deltas waiting for the next frame, so a fast stream renders once per frame. */
const queuedDeltas = new Map<string, StreamDelta[]>();
/** Browsers pause animation frames in hidden windows; replies must still arrive there. */
const HIDDEN_FRAME_MS = 250;
let cancelScheduledFlush: (() => void) | null = null;

function scheduleFlush(flush: () => void) {
  if (cancelScheduledFlush) return;
  let done = false;
  const run = () => {
    if (done) return;
    cancelScheduledFlush?.();
    flush();
  };
  const timer = setTimeout(run, HIDDEN_FRAME_MS);
  cancelScheduledFlush = () => {
    done = true;
    cancelScheduledFlush = null;
    clearTimeout(timer);
  };
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(run);
}

function userText(message: ChatMessage | undefined): string {
  if (message?.role !== "user") return "";
  return message.content.flatMap((block) => block.type === "text" ? [block.text] : []).join("\n").trim();
}

function systemMessage(text: string): ChatMessage {
  return {
    id: generateUUID(),
    role: "system",
    content: [{ type: "text", text }],
    timestamp: new Date().toISOString(),
  };
}

/** A prompt the CLI waits on, and how far its answer got. */
export interface PendingPrompt {
  prompt: ChatPrompt;
  /** Answered; the CLI has not confirmed it yet. */
  sending: boolean;
  error: string | null;
}

interface ChatPaneModelListState {
  modelList: ModelInfo[];
  modelListLoading: boolean;
  modelListError: string | null;
}

export interface ChatPaneState {
  /** Distinguishes consecutive turns even when they share a session ID. */
  turnId: number;
  turnPromptId: string | null;
  /** `cancelled`: stopped here. `interrupted`: Codex reported the turn as interrupted. */
  completion: "success" | "cancelled" | "interrupted" | "error" | null;
  isActive: boolean;
  /**
   * The session id displayed to the user (URL, resume, etc). Updated mid-stream
   * when the CLI's system init / codex thread/start announces the real id.
   */
  sessionId: string | null;
  /**
   * Stable routing key for the active stream. Set when a turn starts and used
   * to filter incoming WS frames / Tauri events. Never updated mid-stream so
   * listeners don't have to re-subscribe and miss data.
   */
  streamId: string | null;
  projectPath: string;
  model: string;
  source: ChatSource;
  messages: ChatMessage[];
  /** Codex `token_usage` held until the turn's `done` event renders it. */
  pendingCodexUsage: CodexUsage | null;
  isStreaming: boolean;
  error: string | null;
  /** Error Codex is retrying right now; gone as soon as the turn goes on. */
  retryNotice: string | null;
  /** Approvals and questions waiting for the user. Empty unless streaming. */
  prompts: PendingPrompt[];
  /** The CLI asks its questions through prompts, so the question tool in the
   *  messages must not offer a second way to answer them. Kept for as long as
   *  the pane lists those messages. */
  questionPrompted: boolean;
  /** Context size an ACP agent reported last, shown when the turn completes. */
  contextUsage: AcpUsage | null;
}

type ChatPaneStateMap = Record<string, ChatPaneState>;
type ChatPaneModelListStateMap = Record<string, ChatPaneModelListState>;
type ChatPaneStateUpdater =
  | Partial<ChatPaneState>
  | ((pane: ChatPaneState) => ChatPaneState);

interface ChatState {
  activePaneId: string;
  panes: ChatPaneStateMap;
  paneModelLists: ChatPaneModelListStateMap;

  // Chat status
  isActive: boolean;
  sessionId: string | null;
  projectPath: string;
  model: string;
  source: ChatSource;

  // Messages
  messages: ChatMessage[];
  isStreaming: boolean;
  error: string | null;

  // CLI info
  availableClis: CliInstallation[];

  // Model list
  modelList: ModelInfo[];
  modelListLoading: boolean;
  modelListError: string | null;

  // CLI config (auto-detected)
  cliConfig: CliConfig | null;
  cliConfigLoading: boolean;
  cliConfigError: string | null;
  codexCliConfig: CliConfig | null;
  codexCliConfigLoading: boolean;
  codexCliConfigError: string | null;

  // Manual API overrides (persisted to localStorage)
  claudeApiKeyOverride: string;
  claudeBaseUrlOverride: string;
  codexApiKeyOverride: string;
  codexBaseUrlOverride: string;

  // Settings (persisted to localStorage)
  permissionModes: Record<ChatSource, PermissionMode>;
  defaultModel: string;
  cliPath: string;

  // Actions
  detectCli: () => Promise<void>;
  fetchCliConfig: () => Promise<void>;
  fetchCodexCliConfig: () => Promise<void>;
  setClaudeApiKeyOverride: (v: string) => void;
  setClaudeBaseUrlOverride: (v: string) => void;
  setCodexApiKeyOverride: (v: string) => void;
  setCodexBaseUrlOverride: (v: string) => void;
  fetchModelList: (paneId?: string) => Promise<void>;
  getPaneState: (paneId?: string) => ChatPaneState;
  getPaneModelListState: (paneId?: string) => ChatPaneModelListState;
  setActivePane: (paneId: string) => void;
  setPaneState: (paneId: string, updater: ChatPaneStateUpdater) => void;
  clearPane: (paneId: string) => void;
  cancelPane: (paneId: string) => Promise<void>;
  completePane: (paneId: string, streamId: string, turnId: number, success: boolean) => void;
  /** Answer an open prompt. A refused answer is shown on the prompt itself. */
  answerPrompt: (paneId: string, promptId: string, answer: PromptAnswer) => Promise<void>;
  startNewChatInPane: (
    paneId: string,
    projectPath: string,
    prompt: string,
    model: string
  ) => Promise<void>;
  continueExistingChatInPane: (
    paneId: string,
    sessionId: string,
    projectPath: string,
    prompt: string,
    model: string
  ) => Promise<void>;
  /** `historyShown`: the page already lists the session's earlier turns, so
   *  the ones Codex replays on resume must not be added to the pane. */
  addStreamLineToPane: (paneId: string, line: string, options?: { historyShown?: boolean }) => void;
  /** Apply queued text deltas now, for one pane or for all of them. */
  flushStreamDeltas: (paneId?: string) => void;
  setPaneStreaming: (paneId: string, value: boolean) => void;
  setPaneSessionId: (paneId: string, id: string | null) => void;
  setPaneError: (paneId: string, error: string | null) => void;
  setPaneProjectPath: (paneId: string, path: string) => void;
  setPaneModel: (paneId: string, model: string) => void;
  setPaneSource: (paneId: string, source: ChatSource) => void;
  startNewChat: (
    projectPath: string,
    prompt: string,
    model: string
  ) => Promise<void>;
  continueExistingChat: (
    sessionId: string,
    projectPath: string,
    prompt: string,
    model: string
  ) => Promise<void>;
  cancelChat: () => Promise<void>;
  clearChat: () => void;
  setPermissionMode: (source: ChatSource, mode: PermissionMode) => void;
  setDefaultModel: (m: string) => void;
  setCliPath: (p: string) => void;
  addCustomModel: (modelId: string, source?: ChatSource, paneId?: string) => void;
  removeCustomModel: (modelId: string, source?: ChatSource, paneId?: string) => void;
  addStreamLine: (line: string) => void;
  setStreaming: (v: boolean) => void;
  setSessionId: (id: string) => void;
  setError: (e: string | null) => void;
  setProjectPath: (p: string) => void;
  setModel: (m: string) => void;
  setSource: (s: ChatSource) => void;
}

function createChatPaneState(
  overrides: Partial<ChatPaneState> = {}
): ChatPaneState {
  return {
    turnId: 0,
    turnPromptId: null,
    completion: null,
    isActive: false,
    sessionId: null,
    streamId: null,
    projectPath: "",
    model: localStorage.getItem("chat_lastUsedModel") || "",
    source: "claude",
    messages: [],
    pendingCodexUsage: null,
    isStreaming: false,
    error: null,
    retryNotice: null,
    prompts: [],
    questionPrompted: false,
    contextUsage: null,
    ...overrides,
  };
}

function createChatPaneModelListState(
  overrides: Partial<ChatPaneModelListState> = {}
): ChatPaneModelListState {
  return {
    modelList: [],
    modelListLoading: false,
    modelListError: null,
    ...overrides,
  };
}

function toLegacyPaneFields(pane: ChatPaneState): Pick<
  ChatState,
  | "isActive"
  | "sessionId"
  | "projectPath"
  | "model"
  | "source"
  | "messages"
  | "isStreaming"
  | "error"
> {
  return {
    isActive: pane.isActive,
    sessionId: pane.sessionId,
    projectPath: pane.projectPath,
    model: pane.model,
    source: pane.source,
    messages: pane.messages,
    isStreaming: pane.isStreaming,
    error: pane.error,
  };
}

function toLegacyModelListFields(modelListState: ChatPaneModelListState): Pick<
  ChatState,
  "modelList" | "modelListLoading" | "modelListError"
> {
  return {
    modelList: modelListState.modelList,
    modelListLoading: modelListState.modelListLoading,
    modelListError: modelListState.modelListError,
  };
}

function getOrCreatePaneState(
  panes: ChatPaneStateMap,
  paneId: string,
  fallback?: Partial<ChatPaneState>
): ChatPaneState {
  return panes[paneId] ?? createChatPaneState(fallback);
}

function getOrCreatePaneModelListState(
  paneModelLists: ChatPaneModelListStateMap,
  paneId: string
): ChatPaneModelListState {
  return paneModelLists[paneId] ?? createChatPaneModelListState();
}

function getPaneFallbackFromState(
  state: Pick<ChatState, "model" | "source" | "projectPath">
): Partial<ChatPaneState> {
  return {
    model: state.model,
    source: state.source,
    projectPath: state.projectPath,
  };
}

function applyPaneStateUpdate(
  state: ChatState,
  paneId: string,
  updater: ChatPaneStateUpdater
): Partial<ChatState> {
  const currentPane = getOrCreatePaneState(
    state.panes,
    paneId,
    getPaneFallbackFromState(state)
  );
  let nextPane =
    typeof updater === "function"
      ? updater(currentPane)
      : { ...currentPane, ...updater };
  // However a turn stops (completed, cancelled, failed, cleared), nothing
  // waits for an answer any more.
  if (!nextPane.isStreaming && nextPane.prompts.length > 0) nextPane = { ...nextPane, prompts: [] };
  const panes = {
    ...state.panes,
    [paneId]: nextPane,
  };

  if (paneId === state.activePaneId) {
    return {
      panes,
      ...toLegacyPaneFields(nextPane),
    };
  }

  return { panes };
}

function waitForNextPaint(): Promise<void> {
  return new Promise((resolve) => {
    if (typeof requestAnimationFrame === "function") {
      requestAnimationFrame(() => resolve());
      return;
    }
    setTimeout(resolve, 0);
  });
}

function getSourceOverrides(
  state: Pick<
    ChatState,
    | "claudeApiKeyOverride"
    | "claudeBaseUrlOverride"
    | "codexApiKeyOverride"
    | "codexBaseUrlOverride"
  >,
  source: ChatSource
): { apiKey?: string; baseUrl?: string } {
  // Never hand one vendor's key to another CLI.
  if (!sourceHasCliConfig(source)) return {};
  const apiKey =
    source === "codex" ? state.codexApiKeyOverride : state.claudeApiKeyOverride;
  const baseUrl =
    source === "codex" ? state.codexBaseUrlOverride : state.claudeBaseUrlOverride;

  return {
    apiKey: apiKey || undefined,
    baseUrl: baseUrl || undefined,
  };
}

/** For later panes. A source without a model list starts with its CLI's
 *  default (an empty model) each time, so its models are not remembered. */
function rememberModel(source: ChatSource, model: string) {
  if (sourceHasModelList(source)) localStorage.setItem("chat_lastUsedModel", model);
}

/** Result of parsing a single stream line */
type ParseResult =
  | { action: "add"; message: ChatMessage }
  /** End of a turn. `summary` replaces the text when it repeats `reply`. */
  | { action: "result"; message: ChatMessage; reply: string; summary: string }
  | { action: "message_start"; message: ChatMessage }
  | { action: "message_stop" }
  | { action: "assistant"; message: ChatMessage }
  | { action: "usage"; usage: TokenUsage }
  | { action: "delta"; delta: StreamDelta }
  | { action: "block_start"; blockType: "text" | "thinking"; blockIndex: number }
  | null;

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function parseClaudeUsage(usage: any): TokenUsage | undefined {
  if (!usage || typeof usage !== "object") return undefined;
  return {
    inputTokens: usage.input_tokens ?? 0,
    outputTokens: usage.output_tokens ?? 0,
    cacheCreationInputTokens: usage.cache_creation_input_tokens ?? 0,
    cacheReadInputTokens: usage.cache_read_input_tokens ?? 0,
  };
}

function readMessageId(value: unknown): string | undefined {
  return typeof value === "string" && value ? value : undefined;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function parseClaudeStreamLine(line: string): ParseResult {
  let data: any;
  try {
    data = JSON.parse(line);
  } catch {
    return null;
  }

  if (!data || typeof data !== "object" || !data.type) return null;

  const recordType: string = data.type;

  // System init — extract session_id only, no visible message
  if (recordType === "system" && data.subtype === "init") {
    return null;
  }

  // Stream events — incremental content updates
  if (recordType === "stream_event" && data.event) {
    // Sub-agents run in parallel and would mix into the main message here;
    // their complete messages still arrive as `assistant` events.
    if (data.parent_tool_use_id) return null;
    const evt = data.event;
    if (evt.type === "content_block_start" && typeof evt.index === "number") {
      // Tool calls appear once complete; their partial JSON is not shown.
      const blockType = evt.content_block?.type || "text";
      if (blockType !== "text" && blockType !== "thinking") return null;
      return { action: "block_start", blockType, blockIndex: evt.index };
    }
    if (evt.type === "content_block_delta" && typeof evt.index === "number") {
      const delta = evt.delta;
      if (delta?.type === "text_delta" && delta.text) {
        return { action: "delta", delta: { kind: "claude", blockType: "text", text: delta.text, blockIndex: evt.index } };
      }
      if (delta?.type === "thinking_delta" && delta.thinking) {
        return { action: "delta", delta: { kind: "claude", blockType: "thinking", text: delta.thinking, blockIndex: evt.index } };
      }
    }
    if (evt.type === "message_delta") {
      const usage = parseClaudeUsage(evt.usage);
      return usage ? { action: "usage", usage } : null;
    }
    if (evt.type === "message_stop") return { action: "message_stop" };
    // message_start: create a placeholder assistant message
    if (evt.type === "message_start" && evt.message) {
      const msg = evt.message;
      return {
        action: "message_start",
        message: {
          id: generateUUID(),
          cliMessageId: readMessageId(msg.id),
          role: "assistant",
          content: [],
          model: msg.model,
          timestamp: new Date().toISOString(),
          usage: parseClaudeUsage(msg.usage),
        },
      };
    }
    return null;
  }

  // Complete assistant content: one block of a message, or the whole message.
  if (recordType === "assistant" && data.message) {
    const msg = data.message;
    const content = parseContentValue(msg.content);
    if (content.length === 0) return null;
    // Written by the CLI itself (e.g. an API error); the result line repeats it.
    // Real replies are kept even when a relay reports no output tokens.
    const usage = parseClaudeUsage(msg.usage || data.usage);
    if (msg.model === "<synthetic>" && !usage?.outputTokens) return null;

    return {
      action: "assistant",
      message: {
        id: generateUUID(),
        cliMessageId: readMessageId(msg.id),
        role: "assistant",
        content,
        model: msg.model || data.model,
        timestamp: data.timestamp || new Date().toISOString(),
        usage,
      },
    };
  }

  // User message (including tool_result content blocks)
  if (recordType === "user" && data.message) {
    const msg = data.message;
    const content = parseContentValue(msg.content);
    if (content.length === 0) return null;

    return {
      action: "add",
      message: {
        id: generateUUID(),
        role: "user",
        content,
        timestamp: data.timestamp || new Date().toISOString(),
      },
    };
  }

  // Result message — final summary with token breakdown
  if (recordType === "result") {
    const failed = Boolean(data.is_error || data.error);
    const text = String(data.result || data.error || "").trim();
    const durationInfo = data.duration_ms
      ? ` (${(data.duration_ms / 1000).toFixed(1)}s)`
      : "";

    const usage = data.usage;
    let tokenInfo = "";
    if (usage) {
      const parts: string[] = [];
      if (usage.input_tokens) parts.push(t("输入: {{v0}}", { v0: usage.input_tokens.toLocaleString() }));
      if (usage.output_tokens) parts.push(t("输出: {{v0}}", { v0: usage.output_tokens.toLocaleString() }));
      if (usage.cache_creation_input_tokens) parts.push(t("写入缓存: {{v0}}", { v0: usage.cache_creation_input_tokens.toLocaleString() }));
      if (usage.cache_read_input_tokens) parts.push(t("读取缓存: {{v0}}", { v0: usage.cache_read_input_tokens.toLocaleString() }));
      if (parts.length > 0) tokenInfo = ` [${parts.join(" · ")}]`;
    }

    const label = failed ? t("出错") : t("完成");
    return {
      action: "result",
      reply: text,
      summary: `${label}${durationInfo}${tokenInfo}`,
      message: {
        id: generateUUID(),
        role: "system",
        content: [{ type: "text", text: `${text || label}${durationInfo}${tokenInfo}` }],
        timestamp: new Date().toISOString(),
      },
    };
  }

  return null;
}

/**
 * Parse Claude's `content` field which can be:
 * - A plain string (user prompt text)
 * - An array of content blocks (text, thinking, tool_use, tool_result, etc.)
 */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
function parseContentValue(content: any): ChatContentBlock[] {
  if (!content) return [];

  // Plain string content
  if (typeof content === "string") {
    return content.trim() ? [{ type: "text", text: content }] : [];
  }

  // Array of content blocks
  if (!Array.isArray(content)) return [];

  const results: ChatContentBlock[] = [];
  for (const block of content) {
    if (!block || typeof block !== "object") continue;
    const blockType: string = block.type;

    if (blockType === "text" && block.text) {
      results.push({ type: "text", text: block.text });
    } else if (blockType === "thinking" && block.thinking) {
      results.push({ type: "thinking", text: block.thinking });
    } else if (blockType === "tool_use" && block.name) {
      results.push({
        type: "tool_use",
        id: block.id || "",
        name: block.name,
        input:
          typeof block.input === "string"
            ? block.input
            : JSON.stringify(block.input, null, 2),
      });
    } else if (blockType === "tool_result") {
      let resultContent: string;
      if (typeof block.content === "string") {
        resultContent = block.content;
      } else if (Array.isArray(block.content)) {
        // tool_result content can be an array of {type:"text", text:"..."} blocks
        resultContent = block.content
          .map((c: any) => (typeof c === "string" ? c : c?.text || JSON.stringify(c)))
          .join("\n");
      } else if (block.content) {
        resultContent = JSON.stringify(block.content, null, 2);
      } else {
        resultContent = "";
      }
      results.push({
        type: "tool_result",
        toolUseId: block.tool_use_id || "",
        content: resultContent,
        isError: block.is_error || false,
      });
    }
  }
  return results;
}

/**
 * Parse one line emitted by the Rust backend on the codex chat stream. The
 * line is either an envelope tagged by `type` (session_id / history) or a
 * `notification` envelope wrapping a raw `codex app-server` JSON-RPC method.
 *
 * Supported app-server notification methods (translated):
 *   thread/started, thread/tokenUsage/updated,
 *   item/agentMessage/delta, item/completed, item/started,
 *   turn/started, turn/completed, turn/failed, error, and
 *   viewer/requestDeclined (added by our backend).
 */
interface CodexUsage {
  inputTokens: number;
  outputTokens: number;
  cachedInputTokens: number;
}

type CodexParseResult =
  | { action: "session_id"; id: string }
  | { action: "replace_messages"; messages: ChatMessage[] }
  | { action: "add"; message: ChatMessage }
  | { action: "delta"; itemId: string; delta: string }
  | { action: "token_usage"; usage: CodexUsage }
  | { action: "done" }
  | { action: "interrupted" }
  | { action: "retrying"; message: string }
  /** The turn goes on; only clears a retry notice. */
  | { action: "progress" }
  | { action: "error"; message: string }
  | null;

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function buildCodexMessageFromItem(item: any): ChatMessage | null {
  if (!item || typeof item !== "object") return null;
  const itemType: string = item.type || "";
  const id: string = typeof item.id === "string" && item.id ? item.id : generateUUID();
  const ts = new Date().toISOString();

  if (itemType === "userMessage") {
    // app-server format: content: [{type:"text", text}|{type:"image",url}|...]
    const parts: ChatContentBlock[] = [];
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const content = Array.isArray(item.content) ? item.content : [];
    for (const c of content) {
      if (c?.type === "text" && typeof c.text === "string" && c.text) {
        parts.push({ type: "text", text: c.text });
      }
    }
    if (parts.length === 0) return null;
    return { id, role: "user", content: parts, timestamp: ts };
  }

  if (itemType === "agentMessage") {
    const text = typeof item.text === "string" ? item.text : "";
    if (!text) return null;
    return { id, role: "assistant", content: [{ type: "text", text }], timestamp: ts };
  }

  if (itemType === "reasoning") {
    // summary: string[] (concise) — prefer; fall back to content (full)
    const summaryArr: string[] = Array.isArray(item.summary) ? item.summary : [];
    const contentArr: string[] = Array.isArray(item.content) ? item.content : [];
    const text = (summaryArr.length > 0 ? summaryArr : contentArr).join("\n").trim();
    if (!text) return null;
    return { id, role: "assistant", content: [{ type: "thinking", text }], timestamp: ts };
  }

  if (itemType === "commandExecution") {
    const cmd: string = typeof item.command === "string" ? item.command : "";
    const output: string = typeof item.aggregatedOutput === "string" ? item.aggregatedOutput : "";
    const exitCode: number | null = typeof item.exitCode === "number" ? item.exitCode : null;
    const isError = exitCode !== null && exitCode !== 0;
    return {
      id,
      role: "assistant",
      content: [
        { type: "tool_use", id, name: "shell", input: cmd },
        ...(output ? [{ type: "tool_result" as const, toolUseId: id, content: output, isError }] : []),
      ],
      timestamp: ts,
    };
  }

  if (itemType === "fileChange") {
    const changes = Array.isArray(item.changes) ? item.changes : [];
    return {
      id,
      role: "assistant",
      content: [
        { type: "tool_use", id, name: "fileChange", input: JSON.stringify(changes, null, 2) },
      ],
      timestamp: ts,
    };
  }

  if (itemType === "webSearch") {
    const query = typeof item.query === "string" ? item.query : "";
    return {
      id,
      role: "assistant",
      content: [{ type: "tool_use", id, name: "webSearch", input: query }],
      timestamp: ts,
    };
  }

  if (itemType === "mcpToolCall") {
    const server = typeof item.server === "string" ? item.server : "";
    const tool = typeof item.tool === "string" ? item.tool : "";
    const args = item.arguments;
    const inputStr =
      typeof args === "string" ? args : JSON.stringify(args ?? null, null, 2);
    const resultText: string =
      item.result && typeof item.result === "object"
        ? JSON.stringify(item.result, null, 2)
        : "";
    const errText: string =
      item.error && typeof item.error === "object"
        ? JSON.stringify(item.error, null, 2)
        : "";
    return {
      id,
      role: "assistant",
      content: [
        { type: "tool_use", id, name: `mcp:${server}/${tool}`, input: inputStr },
        ...(errText
          ? [{ type: "tool_result" as const, toolUseId: id, content: errText, isError: true }]
          : resultText
          ? [{ type: "tool_result" as const, toolUseId: id, content: resultText, isError: false }]
          : []),
      ],
      timestamp: ts,
    };
  }

  // Unknown item type — skip
  return null;
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function turnsToMessages(turns: any[]): ChatMessage[] {
  const out: ChatMessage[] = [];
  for (const turn of turns) {
    const items = Array.isArray(turn?.items) ? turn.items : [];
    for (const item of items) {
      const msg = buildCodexMessageFromItem(item);
      if (msg) out.push(msg);
    }
  }
  return out;
}

/** Same order as `failure_message` in codex_app_server.rs. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
function codexErrorMessage(params: any): string {
  for (const source of [params?.turn?.error, params?.error, params]) {
    if (typeof source?.message === "string" && source.message) return source.message;
  }
  return t("Codex 未能完成这一轮对话");
}

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function parseCodexStreamLine(line: string): CodexParseResult {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  let data: any;
  try { data = JSON.parse(line); } catch { return null; }
  if (!data || typeof data !== "object") return null;

  const envType: string = typeof data.type === "string" ? data.type : "";

  if (envType === "session_id" && typeof data.data === "string") {
    return { action: "session_id", id: data.data };
  }

  if (envType === "history" && Array.isArray(data.data)) {
    return { action: "replace_messages", messages: turnsToMessages(data.data) };
  }

  if (envType !== "notification" || typeof data.method !== "string") {
    return null;
  }

  const method: string = data.method;
  const params = data.params ?? {};

  if (method === "thread/started") {
    const id = params?.thread?.id;
    if (typeof id === "string") return { action: "session_id", id };
    return null;
  }

  if (method === "item/agentMessage/delta") {
    const itemId = typeof params?.itemId === "string" ? params.itemId : "";
    const delta = typeof params?.delta === "string" ? params.delta : "";
    if (!itemId || !delta) return null;
    return { action: "delta", itemId, delta };
  }

  if (method === "item/completed") {
    const message = buildCodexMessageFromItem(params?.item);
    if (message) return { action: "add", message };
    return null;
  }

  if (method === "thread/tokenUsage/updated") {
    const last = params?.tokenUsage?.last;
    if (last && typeof last === "object") {
      return {
        action: "token_usage",
        usage: {
          inputTokens: typeof last.inputTokens === "number" ? last.inputTokens : 0,
          outputTokens: typeof last.outputTokens === "number" ? last.outputTokens : 0,
          cachedInputTokens:
            typeof last.cachedInputTokens === "number" ? last.cachedInputTokens : 0,
        },
      };
    }
    return null;
  }

  if (method === "turn/completed") {
    // Releases without `status` only sent this on success.
    const status = params?.turn?.status ?? "completed";
    if (status === "completed") return { action: "done" };
    if (status === "interrupted") return { action: "interrupted" };
    return { action: "error", message: codexErrorMessage(params) };
  }

  if (method === "turn/failed") {
    return { action: "error", message: codexErrorMessage(params) };
  }

  if (method === "error") {
    return { action: params?.willRetry === true ? "retrying" : "error", message: codexErrorMessage(params) };
  }

  // Our backend turned down a request nobody could answer; the turn goes on.
  if (method === "viewer/requestDeclined") {
    const text = typeof params?.message === "string" ? params.message.trim() : "";
    return text ? { action: "add", message: systemMessage(text) } : null;
  }

  if (method.startsWith("item/")) return { action: "progress" };

  // Quietly ignore other notifications (mcpServer status, thread/tokenUsage,
  // hook/*, turn/diff, turn/plan, account/*, fs/*, model/rerouted, etc.).
  return null;
}
export const useChatStore = create<ChatState>((set, get) => {
  const initialDefaultPane = createChatPaneState();
  const initialDefaultPaneModelList = createChatPaneModelListState();

  return {
    activePaneId: DEFAULT_CHAT_PANE_ID,
    panes: {
      [DEFAULT_CHAT_PANE_ID]: initialDefaultPane,
    },
    paneModelLists: {
      [DEFAULT_CHAT_PANE_ID]: initialDefaultPaneModelList,
    },
    ...toLegacyPaneFields(initialDefaultPane),
    ...toLegacyModelListFields(initialDefaultPaneModelList),

    availableClis: [],

    cliConfig: null,
    cliConfigLoading: false,
    cliConfigError: null,
    codexCliConfig: null,
    codexCliConfigLoading: false,
    codexCliConfigError: null,

    claudeApiKeyOverride: localStorage.getItem("chat_claudeApiKey") || "",
    claudeBaseUrlOverride: localStorage.getItem("chat_claudeBaseUrl") || "",
    codexApiKeyOverride: localStorage.getItem("chat_codexApiKey") || "",
    codexBaseUrlOverride: localStorage.getItem("chat_codexBaseUrl") || "",

    permissionModes: readPermissionModes(),
    defaultModel: localStorage.getItem("chat_defaultModel") || "",
    cliPath: localStorage.getItem("chat_cliPath") || "",

  detectCli: async () => {
    try {
      const clis = await api.detectCli();
      set({ availableClis: clis });
    } catch (e) {
      console.error("Failed to detect CLI:", e);
    }
  },

  fetchCliConfig: async () => {
    set({ cliConfigLoading: true, cliConfigError: null });
    try {
      const config = await api.getCliConfig("claude");
      set({ cliConfig: config, cliConfigLoading: false });
    } catch (e) {
      set({
        cliConfigLoading: false,
        cliConfigError: e instanceof Error ? e.message : String(e),
      });
    }
  },

  fetchCodexCliConfig: async () => {
    set({ codexCliConfigLoading: true, codexCliConfigError: null });
    try {
      const config = await api.getCliConfig("codex");
      set({ codexCliConfig: config, codexCliConfigLoading: false });
    } catch (e) {
      set({
        codexCliConfigLoading: false,
        codexCliConfigError: e instanceof Error ? e.message : String(e),
      });
    }
  },

  getPaneState: (paneId = DEFAULT_CHAT_PANE_ID) => {
    const state = get();
    return getOrCreatePaneState(
      state.panes,
      paneId,
      getPaneFallbackFromState(state)
    );
  },

  getPaneModelListState: (paneId = DEFAULT_CHAT_PANE_ID) => {
    const state = get();
    return getOrCreatePaneModelListState(state.paneModelLists, paneId);
  },

  setActivePane: (paneId) => {
    set((state) => {
      const nextPane = getOrCreatePaneState(
        state.panes,
        paneId,
        getPaneFallbackFromState(state)
      );
      const nextPaneModelList = getOrCreatePaneModelListState(
        state.paneModelLists,
        paneId
      );
      return {
        activePaneId: paneId,
        panes: {
          ...state.panes,
          [paneId]: nextPane,
        },
        paneModelLists: {
          ...state.paneModelLists,
          [paneId]: nextPaneModelList,
        },
        ...toLegacyPaneFields(nextPane),
        ...toLegacyModelListFields(nextPaneModelList),
      };
    });
  },

  setPaneState: (paneId, updater) => {
    set((state) => applyPaneStateUpdate(state, paneId, updater));
  },

  flushStreamDeltas: (paneId) => {
    const targets = paneId === undefined ? Array.from(queuedDeltas.keys()) : [paneId];
    for (const target of targets) {
      const deltas = queuedDeltas.get(target);
      if (!deltas) continue;
      queuedDeltas.delete(target);
      get().setPaneState(target, (pane) => ({ ...pane, messages: applyStreamDeltas(pane.messages, deltas) }));
    }
    if (queuedDeltas.size === 0) cancelScheduledFlush?.();
  },

  clearPane: (paneId) => {
    paneChatRequests.delete(paneId);
    queuedDeltas.delete(paneId);
    set((state) => {
      const currentPane = getOrCreatePaneState(
        state.panes,
        paneId,
        getPaneFallbackFromState(state)
      );
      return applyPaneStateUpdate(state, paneId, () =>
        createChatPaneState({
          projectPath: currentPane.projectPath,
          model: currentPane.model || (sourceHasModelList(currentPane.source) ? state.defaultModel || state.model : ""),
          source: currentPane.source,
        })
      );
    });
  },

  cancelPane: async (paneId) => {
    const pane = get().getPaneState(paneId);
    if (!pane.streamId || pane.completion !== null) return;
    paneChatRequests.delete(paneId);
    get().flushStreamDeltas(paneId);
    get().setPaneState(paneId, (current) => ({
      ...current, isStreaming: false, completion: "cancelled", retryNotice: null, messages: settleStream(current.messages),
    }));
    // Cancel by streamId — the routing key the backend uses for this turn.
    // Falls back to sessionId only if streamId hasn't been set yet (e.g. very
    // early failure before the start handshake).
    const target = pane.streamId ?? pane.sessionId;
    if (target) {
      try {
        await api.cancelChat(target);
      } catch (e) {
        console.error("Failed to cancel chat:", e);
      }
    }
  },

  completePane: (paneId, streamId, turnId, success) => {
    const pane = get().getPaneState(paneId);
    if (pane.streamId !== streamId || pane.turnId !== turnId || pane.completion !== null) return;
    get().flushStreamDeltas(paneId);
    const succeeded = success && !pane.error;
    const context = succeeded ? pane.contextUsage : null;
    get().setPaneState(paneId, (current) => ({
      ...current,
      isStreaming: false,
      completion: succeeded ? "success" : "error",
      error: !success && !pane.error ? t("聊天未成功完成，请重试。") : pane.error,
      retryNotice: null,
      contextUsage: null,
      messages: [
        ...settleStream(current.messages),
        ...(context ? [systemMessage(t("完成 [上下文: {{used}} / {{size}}]", {
          used: context.used.toLocaleString(), size: context.size.toLocaleString(),
        }))] : []),
      ],
    }));
  },

  answerPrompt: async (paneId, promptId, answer) => {
    const { streamId, prompts } = get().getPaneState(paneId);
    const pending = prompts.find((entry) => entry.prompt.id === promptId);
    if (!streamId || !pending || pending.sending) return;
    const update = (change: Partial<PendingPrompt>) => get().setPaneState(paneId, (pane) => ({
      ...pane,
      prompts: pane.prompts.map((entry) => entry.prompt.id === promptId ? { ...entry, ...change } : entry),
    }));
    update({ sending: true, error: null });
    try {
      // `prompt_resolved` takes the prompt away.
      await api.answerChatPrompt(streamId, promptId, answer);
    } catch (e) {
      // Without effect once the prompt or its turn is gone.
      update({ sending: false, error: e instanceof Error ? e.message : String(e) });
    }
  },

  fetchModelList: async (paneId) => {
    const state = get();
    const targetPaneId = paneId ?? state.activePaneId;
    const pane = state.getPaneState(targetPaneId);
    const {
      claudeApiKeyOverride,
      claudeBaseUrlOverride,
      codexApiKeyOverride,
      codexBaseUrlOverride,
    } = state;
    const { source } = pane;
    if (!sourceHasModelList(source)) return;
    const apiKey = source === "codex" ? codexApiKeyOverride : claudeApiKeyOverride;
    const baseUrl = source === "codex" ? codexBaseUrlOverride : claudeBaseUrlOverride;
    set((currentState) => {
      const currentPaneModelList = getOrCreatePaneModelListState(
        currentState.paneModelLists,
        targetPaneId
      );
      const nextPaneModelList = {
        ...currentPaneModelList,
        modelListLoading: true,
        modelListError: null,
      };
      return {
        paneModelLists: {
          ...currentState.paneModelLists,
          [targetPaneId]: nextPaneModelList,
        },
        ...(targetPaneId === currentState.activePaneId
          ? toLegacyModelListFields(nextPaneModelList)
          : {}),
      };
    });
    try {
      let activeCliConfig = source === "codex" ? get().codexCliConfig : get().cliConfig;
      if (!activeCliConfig) {
        try {
          const config = await api.getCliConfig(source);
          activeCliConfig = config;
          if (source === "codex") {
            set({ codexCliConfig: config, codexCliConfigError: null });
          } else {
            set({ cliConfig: config, cliConfigError: null });
          }
        } catch (configError) {
          const message = configError instanceof Error ? configError.message : String(configError);
          if (source === "codex") {
            set({ codexCliConfigError: message });
          } else {
            set({ cliConfigError: message });
          }
        }
      }

      const models = await api.listModels(source, apiKey, baseUrl);
      const customKey = `chat_customModels_${source}`;
      const customIds: string[] = JSON.parse(localStorage.getItem(customKey) || "[]");
      const existingIds = new Set(models.map((m) => m.id));
      const provider = source === "codex" ? "openai" : source === "omp" ? "omp" : "anthropic";
      const customModels: ModelInfo[] = customIds
        .filter((id) => !existingIds.has(id))
        .map((id) => ({ id, name: id, provider, group: t("自定义"), created: null }));
      const allModels = [...customModels, ...models];
      set((currentState) => {
        const nextPaneModelList = createChatPaneModelListState({
          modelList: allModels,
        });
        return {
          paneModelLists: {
            ...currentState.paneModelLists,
            [targetPaneId]: nextPaneModelList,
          },
          ...(targetPaneId === currentState.activePaneId
            ? toLegacyModelListFields(nextPaneModelList)
            : {}),
        };
      });

      // Auto-select first model if current model is empty or not in this source's list
      const latestState = get();
      const latestPane = latestState.getPaneState(targetPaneId);
      const modelIds = new Set(allModels.map((m) => m.id));
      if (!latestPane.model || !modelIds.has(latestPane.model)) {
        const resolve = (name: string): string => {
          if (!name) return "";
          if (modelIds.has(name)) return name;
          const lower = name.toLowerCase();
          return allModels.find((m) => m.id.toLowerCase().includes(lower))?.id || "";
        };
        const candidates = [
          resolve(latestPane.model),
          resolve(latestState.defaultModel),
          resolve(activeCliConfig?.defaultModel || ""),
        ].filter(Boolean);
        const selected = candidates[0] || (allModels.length > 0 ? allModels[0].id : "");
        if (selected && selected !== latestPane.model) {
          get().setPaneModel(targetPaneId, selected);
        }
      }
    } catch (e) {
      set((currentState) => {
        const currentPaneModelList = getOrCreatePaneModelListState(
          currentState.paneModelLists,
          targetPaneId
        );
        const nextPaneModelList = {
          ...currentPaneModelList,
          modelListLoading: false,
          modelListError: e instanceof Error ? e.message : String(e),
        };
        return {
          paneModelLists: {
            ...currentState.paneModelLists,
            [targetPaneId]: nextPaneModelList,
          },
          ...(targetPaneId === currentState.activePaneId
            ? toLegacyModelListFields(nextPaneModelList)
            : {}),
        };
      });
    }
  },

  startNewChatInPane: async (paneId, projectPath, prompt, model) => {
    const state = get();
    const pane = state.getPaneState(paneId);
    const overrides = getSourceOverrides(state, pane.source);
    const pendingSessionId = generateUUID();
    const promptId = generateUUID();
    const request = Symbol();
    paneChatRequests.set(paneId, request);
    const isCurrentRequest = () => paneChatRequests.get(paneId) === request
      && get().getPaneState(paneId).streamId === pendingSessionId;
    rememberModel(pane.source, model);
    queuedDeltas.delete(paneId);
    // streamId is the stable routing key for this turn — listeners subscribe
    // by streamId, not sessionId, so the mid-stream sessionId swap (Claude
    // system init / Codex thread/start) never reroutes the live stream.
    get().setPaneState(paneId, {
      turnId: ++nextChatTurnId,
      turnPromptId: promptId,
      completion: null,
      isActive: true,
      sessionId: pendingSessionId,
      streamId: pendingSessionId,
      isStreaming: true,
      projectPath,
      model,
      error: null,
      retryNotice: null,
      messages: [
        {
          id: promptId,
          role: "user",
          content: [{ type: "text", text: prompt }],
          timestamp: new Date().toISOString(),
        },
      ],
      pendingCodexUsage: null,
      prompts: [],
      questionPrompted: false,
      contextUsage: null,
    });

    try {
      await waitForNextPaint();
      const currentPane = get().getPaneState(paneId);
      if (!currentPane.isStreaming || !isCurrentRequest()) return;
      const sessionId = await api.startChat({
        source: pane.source,
        sessionId: pendingSessionId,
        projectPath,
        prompt,
        model,
        permissionMode: state.permissionModes[pane.source],
        cliPath: state.cliPath || undefined,
        ...overrides,
      });
      if (isCurrentRequest() && sessionId !== pendingSessionId) {
        get().setPaneSessionId(paneId, sessionId);
      }
    } catch (e) {
      if (!isCurrentRequest()) return;
      get().setPaneState(paneId, {
        sessionId: null,
        streamId: null,
        isStreaming: false,
        completion: "error",
        error: e instanceof Error ? e.message : String(e),
      });
    } finally {
      if (paneChatRequests.get(paneId) === request) paneChatRequests.delete(paneId);
    }
  },

  continueExistingChatInPane: async (
    paneId,
    sessionId,
    projectPath,
    prompt,
    model
  ) => {
    get().flushStreamDeltas(paneId);
    const state = get();
    const pane = state.getPaneState(paneId);
    const overrides = getSourceOverrides(state, pane.source);
    const promptId = generateUUID();
    const request = Symbol();
    paneChatRequests.set(paneId, request);
    const isCurrentRequest = () => paneChatRequests.get(paneId) === request
      && get().getPaneState(paneId).streamId === sessionId;
    rememberModel(pane.source, model);
    // `questionPrompted` stays: questions of earlier turns are still listed.
    get().setPaneState(paneId, {
      turnId: ++nextChatTurnId,
      turnPromptId: promptId,
      completion: null,
      isActive: true,
      isStreaming: true,
      sessionId,
      streamId: sessionId,
      projectPath,
      model,
      error: null,
      retryNotice: null,
      messages: [
        ...settleStream(pane.messages),
        {
          id: promptId,
          role: "user",
          content: [{ type: "text", text: prompt }],
          timestamp: new Date().toISOString(),
        },
      ],
      pendingCodexUsage: null,
      prompts: [],
      contextUsage: null,
    });

    try {
      await waitForNextPaint();
      if (!get().getPaneState(paneId).isStreaming || !isCurrentRequest()) return;
      await api.continueChat({
        source: pane.source,
        sessionId,
        projectPath,
        prompt,
        model,
        permissionMode: state.permissionModes[pane.source],
        cliPath: state.cliPath || undefined,
        ...overrides,
      });
    } catch (e) {
      if (!isCurrentRequest()) return;
      get().setPaneState(paneId, {
        isStreaming: false,
        completion: "error",
        error: e instanceof Error ? e.message : String(e),
      });
    } finally {
      if (paneChatRequests.get(paneId) === request) paneChatRequests.delete(paneId);
    }
  },

  startNewChat: async (projectPath, prompt, model) => {
    await get().startNewChatInPane(
      DEFAULT_CHAT_PANE_ID,
      projectPath,
      prompt,
      model
    );
  },

  continueExistingChat: async (sessionId, projectPath, prompt, model) => {
    await get().continueExistingChatInPane(
      DEFAULT_CHAT_PANE_ID,
      sessionId,
      projectPath,
      prompt,
      model
    );
  },

  cancelChat: async () => {
    await get().cancelPane(DEFAULT_CHAT_PANE_ID);
  },

  clearChat: () => {
    get().clearPane(DEFAULT_CHAT_PANE_ID);
  },

  setPermissionMode: (source, mode) => {
    writePermissionMode(source, mode);
    set((state) => ({ permissionModes: { ...state.permissionModes, [source]: mode } }));
  },

  setDefaultModel: (m) => {
    localStorage.setItem("chat_defaultModel", m);
    set({ defaultModel: m });
  },

  setCliPath: (p) => {
    localStorage.setItem("chat_cliPath", p);
    set({ cliPath: p });
  },

  addCustomModel: (modelId, sourceOverride, paneId) => {
    const state = get();
    const src = sourceOverride ?? state.source;
    const customKey = `chat_customModels_${src}`;
    const existing: string[] = JSON.parse(localStorage.getItem(customKey) || "[]");
    if (!existing.includes(modelId)) {
      localStorage.setItem(customKey, JSON.stringify([...existing, modelId]));
    }
    const customModel = {
      id: modelId,
      name: modelId,
      provider: src === "codex" ? "openai" : "anthropic",
      group: t("自定义"),
      created: null,
    } satisfies ModelInfo;
    set((currentState) => {
      const targetPaneIds = paneId
        ? [paneId]
        : Array.from(new Set([
            ...Object.keys(currentState.panes),
            ...Object.keys(currentState.paneModelLists),
          ]));
      const nextPaneModelLists = { ...currentState.paneModelLists };
      let activePaneModelList: ChatPaneModelListState | null = null;

      for (const targetPaneId of targetPaneIds) {
        const targetPane = getOrCreatePaneState(
          currentState.panes,
          targetPaneId,
          getPaneFallbackFromState(currentState)
        );
        if (targetPane.source !== src) continue;

        const currentPaneModelList = getOrCreatePaneModelListState(
          nextPaneModelLists,
          targetPaneId
        );
        if (currentPaneModelList.modelList.some((m) => m.id === modelId)) continue;

        const nextPaneModelList = {
          ...currentPaneModelList,
          modelList: [customModel, ...currentPaneModelList.modelList],
        };
        nextPaneModelLists[targetPaneId] = nextPaneModelList;
        if (targetPaneId === currentState.activePaneId) {
          activePaneModelList = nextPaneModelList;
        }
      }

      return {
        paneModelLists: nextPaneModelLists,
        ...(activePaneModelList
          ? toLegacyModelListFields(activePaneModelList)
          : {}),
      };
    });
  },

  removeCustomModel: (modelId, sourceOverride, paneId) => {
    const state = get();
    const src = sourceOverride ?? state.source;
    const customKey = `chat_customModels_${src}`;
    const existing: string[] = JSON.parse(localStorage.getItem(customKey) || "[]");
    localStorage.setItem(customKey, JSON.stringify(existing.filter((id) => id !== modelId)));
    set((currentState) => {
      const targetPaneIds = paneId
        ? [paneId]
        : Array.from(new Set([
            ...Object.keys(currentState.panes),
            ...Object.keys(currentState.paneModelLists),
          ]));
      const nextPaneModelLists = { ...currentState.paneModelLists };
      let activePaneModelList: ChatPaneModelListState | null = null;

      for (const targetPaneId of targetPaneIds) {
        const targetPane = getOrCreatePaneState(
          currentState.panes,
          targetPaneId,
          getPaneFallbackFromState(currentState)
        );
        if (targetPane.source !== src) continue;

        const currentPaneModelList = getOrCreatePaneModelListState(
          nextPaneModelLists,
          targetPaneId
        );
        const nextPaneModelList = {
          ...currentPaneModelList,
          modelList: currentPaneModelList.modelList.filter((m) => m.id !== modelId),
        };
        nextPaneModelLists[targetPaneId] = nextPaneModelList;
        if (targetPaneId === currentState.activePaneId) {
          activePaneModelList = nextPaneModelList;
        }
      }

      return {
        paneModelLists: nextPaneModelLists,
        ...(activePaneModelList
          ? toLegacyModelListFields(activePaneModelList)
          : {}),
      };
    });
  },

  addStreamLineToPane: (paneId, line, options) => {
    const enqueue = (delta: StreamDelta) => {
      const queue = queuedDeltas.get(paneId) ?? [];
      queueDelta(queue, delta);
      queuedDeltas.set(paneId, queue);
      scheduleFlush(() => get().flushStreamDeltas());
    };

    const common = parseCommonLine(line);
    if (common) {
      get().flushStreamDeltas(paneId);
      get().setPaneState(paneId, (pane) => {
        switch (common.type) {
          case "prompt": {
            const { prompt } = common;
            return {
              ...pane,
              retryNotice: null,
              questionPrompted: pane.questionPrompted || prompt.kind === "questions",
              prompts: [
                ...pane.prompts.filter((entry) => entry.prompt.id !== prompt.id),
                { prompt, sending: false, error: null },
              ],
            };
          }
          case "prompt_resolved":
            return { ...pane, prompts: pane.prompts.filter((entry) => entry.prompt.id !== common.id) };
          case "notice":
            return {
              ...pane,
              messages: common.text ? [...pane.messages, systemMessage(common.text)] : pane.messages,
              // The web server reports a refused answer only this way.
              prompts: pane.prompts.map((entry) => entry.sending ? { ...entry, sending: false } : entry),
            };
        }
      });
      return;
    }

    const { source } = get().getPaneState(paneId);
    if (sourceUsesAcp(source)) {
      const parsed = parseAcpLine(line);
      if (!parsed) return;
      if (parsed.action === "delta") {
        enqueue(parsed.delta);
        return;
      }
      // Everything else must see the text that arrived before it.
      get().flushStreamDeltas(paneId);
      get().setPaneState(paneId, (pane) => {
        switch (parsed.action) {
          case "session_id": return { ...pane, sessionId: parsed.id };
          case "tool": return { ...pane, messages: applyAcpToolCall(pane.messages, parsed.call) };
          case "plan": return { ...pane, messages: applyAcpPlan(pane.messages, parsed.entries) };
          case "usage": return { ...pane, contextUsage: parsed.usage };
        }
      });
      return;
    }

    if (source === "codex") {
      const parsed = parseCodexStreamLine(line);
      if (!parsed) return;
      if (get().getPaneState(paneId).retryNotice !== null &&
        ["delta", "add", "progress", "done"].includes(parsed.action)) {
        get().setPaneState(paneId, { retryNotice: null });
      }
      if (parsed.action === "progress") return;
      if (parsed.action === "delta") {
        enqueue({ kind: "codex", itemId: parsed.itemId, text: parsed.delta });
        return;
      }
      // Everything else must see the text that arrived before it.
      get().flushStreamDeltas(paneId);
      const pane = get().getPaneState(paneId);
      if (parsed.action === "session_id") {
        get().setPaneSessionId(paneId, parsed.id);
      } else if (parsed.action === "replace_messages") {
        if (options?.historyShown) return;
        // Resume: prepend history before the user's pending prompt (which
        // was optimistically pushed by continueExistingChatInPane and is
        // always the last message in the pane at this point).
        get().setPaneState(paneId, (currentPane) => {
          const last = currentPane.messages[currentPane.messages.length - 1];
          const pending =
            last && last.role === "user" && last.content.some((c) => c.type === "text")
              ? last
              : null;
          return {
            ...currentPane,
            messages: pending ? [...parsed.messages, pending] : parsed.messages,
          };
        });
      } else if (parsed.action === "add") {
        get().setPaneState(paneId, (currentPane) => {
          const incoming = parsed.message;
          // Codex echoes the prompt as an item; the pane already shows it.
          const prompt = currentPane.messages.find((m) => m.id === currentPane.turnPromptId);
          if (incoming.role === "user" && userText(incoming) === userText(prompt)) return currentPane;
          // If we've been streaming this message via deltas, replace the
          // placeholder with the finalized version (matched by id).
          const messages = [...currentPane.messages];
          const idx = messages.findIndex((m) => m.id === incoming.id);
          if (idx >= 0) {
            messages[idx] = incoming;
          } else {
            messages.push(incoming);
          }
          return { ...currentPane, messages };
        });
      } else if (parsed.action === "retrying") {
        get().setPaneState(paneId, { retryNotice: parsed.message });
      } else if (parsed.action === "interrupted") {
        // Settle here: the completion frame only says "not successful".
        get().setPaneState(paneId, (currentPane) => ({
          ...currentPane,
          isStreaming: false,
          completion: "interrupted",
          retryNotice: null,
          pendingCodexUsage: null,
          messages: settleStream(currentPane.messages),
        }));
      } else if (parsed.action === "error") {
        get().setPaneState(paneId, (currentPane) => ({
          ...currentPane,
          isStreaming: false,
          retryNotice: null,
          error: parsed.message,
        }));
      } else if (parsed.action === "token_usage") {
        // Held for the upcoming "done" event.
        get().setPaneState(paneId, { pendingCodexUsage: parsed.usage });
      } else if (parsed.action === "done") {
        const stash = pane.pendingCodexUsage;
        if (stash) {
          const parts: string[] = [];
          if (stash.inputTokens) parts.push(t("输入: {{v0}}", { v0: stash.inputTokens.toLocaleString() }));
          if (stash.outputTokens) parts.push(t("输出: {{v0}}", { v0: stash.outputTokens.toLocaleString() }));
          if (stash.cachedInputTokens) parts.push(t("缓存命中: {{v0}}", { v0: stash.cachedInputTokens.toLocaleString() }));
          if (parts.length > 0) {
            get().setPaneState(paneId, (currentPane) => ({
              ...currentPane,
              isStreaming: false,
              pendingCodexUsage: null,
              messages: [
                ...currentPane.messages,
                {
                  id: generateUUID(),
                  role: "system",
                  content: [{ type: "text", text: t("完成 [{{v0}}]", { v0: parts.join(" · ") }) }],
                  timestamp: new Date().toISOString(),
                },
              ],
            }));
            return;
          }
        }
        get().setPaneState(paneId, { isStreaming: false, pendingCodexUsage: null });
      }
      return;
    }

    const parsed = parseClaudeStreamLine(line);
    if (parsed?.action === "delta") {
      enqueue(parsed.delta);
      return;
    }
    get().flushStreamDeltas(paneId);

    try {
      const data = JSON.parse(line);
      if (data.type === "system" && data.subtype === "init" && data.session_id) {
        get().setPaneSessionId(paneId, data.session_id);
      }
      if (data.type === "result") {
        const extras: Partial<ChatPaneState> = { isStreaming: false };
        if (data.is_error || data.error) {
          extras.error = data.error || data.result || t("聊天未成功完成，请重试。");
        }
        get().setPaneState(paneId, extras);
      }
    } catch {
      // ignore non-JSON
    }

    if (!parsed) return;

    get().setPaneState(paneId, (currentPane) => {
      const { messages } = currentPane;
      const apply = (): ChatMessage[] => {
        switch (parsed.action) {
          case "add": return [...messages, parsed.message];
          case "result": {
            // The CLI repeats the last reply here; show it once.
            const shown = parsed.reply !== "" && messages.some((message) => message.role === "assistant" &&
              message.content.some((block) => block.type === "text" && block.text.trim() === parsed.reply));
            return [...messages, shown
              ? { ...parsed.message, content: [{ type: "text", text: parsed.summary }] }
              : parsed.message];
          }
          case "message_start": return openStreamMessage(messages, parsed.message);
          case "message_stop": return closeStreamMessage(messages);
          case "block_start": return startStreamBlock(messages, parsed.blockIndex, parsed.blockType);
          case "usage": return applyStreamUsage(messages, parsed.usage);
          case "assistant": return mergeAssistantMessage(messages, parsed.message);
        }
      };
      return { ...currentPane, messages: apply() };
    });
  },

  addStreamLine: (line) => {
    get().addStreamLineToPane(DEFAULT_CHAT_PANE_ID, line);
  },

  setClaudeApiKeyOverride: (v) => { localStorage.setItem("chat_claudeApiKey", v); set({ claudeApiKeyOverride: v }); },
  setClaudeBaseUrlOverride: (v) => { localStorage.setItem("chat_claudeBaseUrl", v); set({ claudeBaseUrlOverride: v }); },
  setCodexApiKeyOverride: (v) => { localStorage.setItem("chat_codexApiKey", v); set({ codexApiKeyOverride: v }); },
  setCodexBaseUrlOverride: (v) => { localStorage.setItem("chat_codexBaseUrl", v); set({ codexBaseUrlOverride: v }); },

  setPaneStreaming: (paneId, value) => {
    get().setPaneState(paneId, { isStreaming: value });
  },
  setPaneSessionId: (paneId, id) => {
    get().setPaneState(paneId, { sessionId: id });
  },
  setPaneError: (paneId, error) => {
    get().setPaneState(paneId, { error });
  },
  setPaneProjectPath: (paneId, path) => {
    get().setPaneState(paneId, { projectPath: path });
  },
  setPaneModel: (paneId, model) => {
    rememberModel(get().getPaneState(paneId).source, model);
    get().setPaneState(paneId, { model });
  },
  setPaneSource: (paneId, source) => {
    const pane = get().getPaneState(paneId);
    if (pane.source === source) return;
    // Cancel any in-flight turn first — the new source uses a different
    // stream parser, so leftover events from the old turn would be parsed
    // wrong (e.g. Codex notifications fed to the Claude parser produce
    // garbled messages).
    if (pane.streamId && pane.completion === null) {
      void get().cancelPane(paneId);
    }
    queuedDeltas.delete(paneId);
    // Reset the chat history along with the source change. Previous messages
    // were produced by the old CLI and don't belong to the new one's view.
    set((state) => {
      const updates = applyPaneStateUpdate(state, paneId, () =>
        createChatPaneState({
          projectPath: pane.projectPath,
          model: "",
          source,
        })
      );
      const nextPaneModelList = createChatPaneModelListState();
      return {
        ...updates,
        paneModelLists: {
          ...state.paneModelLists,
          [paneId]: nextPaneModelList,
        },
        ...(paneId === state.activePaneId
          ? toLegacyModelListFields(nextPaneModelList)
          : {}),
      };
    });
  },

  setStreaming: (v) => {
    get().setPaneStreaming(DEFAULT_CHAT_PANE_ID, v);
  },
  setSessionId: (id) => {
    get().setPaneSessionId(DEFAULT_CHAT_PANE_ID, id);
  },
  setError: (e) => {
    get().setPaneError(DEFAULT_CHAT_PANE_ID, e);
  },
  setProjectPath: (p) => {
    get().setPaneProjectPath(DEFAULT_CHAT_PANE_ID, p);
  },
  setModel: (m) => {
    get().setPaneModel(DEFAULT_CHAT_PANE_ID, m);
  },
  setSource: (s) => {
    get().setPaneSource(DEFAULT_CHAT_PANE_ID, s);
  },
  };
});
