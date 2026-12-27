export interface ModelInfo {
  id: string;
  name: string;
  provider: string;
  group: string;
  created: number | null;
}

export type { ChatSource } from "../utils/sources";

export interface CliInstallation {
  path: string;
  version: string | null;
  cliType: string; // "claude" | "codex" | "omp" | "antigravity"
}

/** How much a turn may do without asking. Mirrors `PermissionMode` in
 *  crates/session-core/src/chat_prompt.rs. */
export type PermissionMode = "ask" | "acceptEdits" | "full";

export type PromptOptionKind = "allow_once" | "allow_always" | "reject_once" | "reject_always";

/** One button of an approval; an empty label is named after `kind`. */
export interface PromptOption {
  id: string;
  label: string;
  kind: PromptOptionKind;
}

export interface PromptQuestion {
  id: string;
  header: string;
  question: string;
  /** Empty for a free-text question. The label is also the answer. */
  choices: { label: string; description: string }[];
  multiSelect: boolean;
  /** Free text is accepted besides `choices`. */
  allowOther: boolean;
  secret: boolean;
}

/** An approval or questions a running turn waits for. */
export type ChatPrompt = {
  id: string;
  toolName: string;
  title: string;
  /** What would run or change; shown verbatim. */
  detail: string;
  reason: string;
} & (
  | { kind: "approval"; options: PromptOption[] }
  | { kind: "questions"; questions: PromptQuestion[] }
);

export type PromptAnswer =
  | { type: "option"; optionId: string }
  | { type: "answers"; answers: Record<string, string[]> }
  | { type: "dismissed" };

export interface StartChatParams {
  source: string;
  sessionId?: string;
  projectPath: string;
  prompt: string;
  model: string;
  permissionMode: PermissionMode;
  cliPath?: string;
  apiKey?: string;
  baseUrl?: string;
}

export interface ContinueChatParams {
  source: string;
  sessionId: string;
  projectPath: string;
  prompt: string;
  model: string;
  permissionMode: PermissionMode;
  cliPath?: string;
  apiKey?: string;
  baseUrl?: string;
}

// Unified chat message (parsed from stream)
export interface ChatMessage {
  /** Local identity, stable while the message grows (React key). */
  id: string;
  /** The CLI's own `message.id`; events sharing it describe one message. */
  cliMessageId?: string;
  /** Opened by `message_start` and still able to receive deltas. */
  open?: boolean;
  role: "system" | "user" | "assistant" | "tool";
  content: ChatContentBlock[];
  model?: string;
  timestamp: string;
  usage?: TokenUsage;
}

export interface TokenUsage {
  inputTokens: number;
  outputTokens: number;
  cacheCreationInputTokens: number;
  cacheReadInputTokens: number;
}

interface StreamedBlock {
  /** Block index in the CLI stream. Not the array position: some block types are never shown. */
  streamIndex?: number;
  /** Built from deltas; the complete block has not arrived yet. */
  streaming?: boolean;
  /** ACP `messageId` of the chunks this block was built from. */
  chunkId?: string;
}

/** What is known about an Agent Client Protocol tool call so far. Updates
 *  only carry the fields that changed. */
export interface AcpToolCall {
  id: string;
  title?: string;
  /** read, edit, delete, move, search, execute, think, fetch, other, ... */
  kind?: string;
  /** pending, in_progress, completed, failed */
  status?: string;
  texts?: string[];
  diffs?: { path: string; oldText: string | null; newText: string }[];
  path?: string;
  line?: number;
  rawInput?: unknown;
  rawOutput?: unknown;
}

export type ChatContentBlock = StreamedBlock & (
  | { type: "text"; text: string }
  | { type: "thinking"; text: string }
  | { type: "tool_use"; id: string; name: string; input: string; acpCall?: AcpToolCall }
  | { type: "tool_result"; toolUseId: string; content: string; isError: boolean }
);

export interface CliConfig {
  source: string;
  apiKeyMasked: string;
  hasApiKey: boolean;
  baseUrl: string;
  defaultModel: string;
  configPath: string;
  // Codex-specific fields (empty for Claude)
  authJsonPath: string;
  authJsonKeyMasked: string;
  authJsonHasKey: boolean;
  configTomlKeyMasked: string;
  configTomlHasKey: boolean;
  configTomlUrl: string;
  apiKeySource: string;
  baseUrlSource: string;
}
