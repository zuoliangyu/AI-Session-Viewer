/**
 * Session source ids, labels and capability checks.
 *
 * Kept free of JSX/React so stores (appStore, chatStore) and the Node-based
 * check scripts can import it directly. Icons live in
 * `components/layout/sourceOptions.ts`, which builds on this module.
 */

/** All session sources, in display order. */
export const SOURCE_IDS = ["claude", "codex", "grok", "omp", "gemini", "antigravity"] as const;

export type SessionSource = (typeof SOURCE_IDS)[number];

/** Sources the in-app chat store knows (CLI detection, model list, chat). */
export const CHAT_SOURCE_IDS = ["claude", "codex", "omp", "antigravity"] as const;

export type ChatSource = (typeof CHAT_SOURCE_IDS)[number];

/** Sources the in-app chat can start conversations with. Whether an existing
 *  session can be continued is decided by `sessionSupportsInlineChat`. */
export const INLINE_CHAT_SOURCE_IDS = ["claude", "codex", "antigravity"] as const;

export type InlineChatSource = (typeof INLINE_CHAT_SOURCE_IDS)[number];

export const SOURCE_LABELS: Record<SessionSource, string> = {
  claude: "Claude",
  codex: "Codex",
  grok: "Grok",
  omp: "Oh My Pi",
  gemini: "Gemini",
  antigravity: "Antigravity",
};

/** Product names for the sidebar source list (brand names, not translated). */
export const SOURCE_APP_NAMES: Record<SessionSource, string> = {
  claude: "Claude Code",
  codex: "Codex",
  grok: "Grok CLI",
  omp: "Oh My Pi",
  gemini: "Gemini CLI",
  antigravity: "Antigravity",
};

/** Accent colour of the assistant avatar for each source. */
export const SOURCE_ACCENTS: Record<SessionSource, { text: string; bg: string }> = {
  claude: { text: "text-orange-500", bg: "bg-orange-500/10" },
  codex: { text: "text-green-500", bg: "bg-green-500/10" },
  grok: { text: "text-orange-500", bg: "bg-orange-500/10" },
  omp: { text: "text-fuchsia-500", bg: "bg-fuchsia-500/10" },
  gemini: { text: "text-blue-500", bg: "bg-blue-500/10" },
  antigravity: { text: "text-blue-500", bg: "bg-blue-500/10" },
};

/** Sources whose files are never written: no fork or clone-to-provider.
 *  In-app chat is separate, the CLI itself records it. */
export const VIEW_ONLY_SOURCES: readonly string[] = ["gemini", "antigravity"];

export function isSessionSource(value: unknown): value is SessionSource {
  return typeof value === "string" && (SOURCE_IDS as readonly string[]).includes(value);
}

/** Display name of a source, e.g. "Gemini". Unknown sources show their id. */
export function getSourceLabel(source: string): string {
  return isSessionSource(source) ? SOURCE_LABELS[source] : source;
}

/** Name shown next to assistant replies. Unknown sources fall back to Claude. */
export function getAssistantName(source: string): string {
  return isSessionSource(source) ? SOURCE_LABELS[source] : SOURCE_LABELS.claude;
}

/** Avatar accent classes for a source; unknown sources use Claude's. */
export function getSourceAccent(source: string): { text: string; bg: string } {
  return isSessionSource(source) ? SOURCE_ACCENTS[source] : SOURCE_ACCENTS.claude;
}

/** Whether sessions of this source can be forked from a message. */
export function sourceSupportsFork(source: string): boolean {
  return !VIEW_ONLY_SOURCES.includes(source);
}

/** Whether sessions/projects of this source can be moved to the recycle bin.
 *  Antigravity has no recoverable delete: see `sessionSupportsDelete`. */
export function sourceSupportsDelete(source: string): boolean {
  return source !== "antigravity";
}

/** Whether the source has a CLI resume command (copy command / open in terminal). */
export function sourceSupportsResume(source: string): boolean {
  return (
    source === "claude" ||
    source === "codex" ||
    source === "grok" ||
    source === "omp" ||
    source === "gemini" ||
    source === "antigravity"
  );
}

/** Whether an Antigravity transcript was written by the `agy` CLI (including
 *  cc-switch's private agy profiles under `~/.cc-switch/agy/<provider>/`). */
export function isAntigravityCliSession(filePath: string | null | undefined): boolean {
  return !!filePath && /[\\/]antigravity-cli[\\/]brain[\\/]/.test(filePath);
}

/** The private `--gemini_dir` of a cc-switch agy profile session, else null. */
export function antigravityGeminiDir(filePath: string | null | undefined): string | null {
  if (!filePath) return null;
  const match = /^(.*[\\/]\.cc-switch[\\/]agy[\\/][^\\/]+)[\\/]antigravity-cli[\\/]brain[\\/]/.exec(filePath);
  return match ? match[1].replace(/^\\\\\?\\/, "") : null;
}

/** Whether one session can be resumed from a terminal. Antigravity's `agy`
 *  only resumes conversations it created itself (stored under
 *  `antigravity-cli/brain/`); IDE conversations must be reopened in the IDE. */
export function sessionSupportsResume(source: string, filePath: string | null | undefined): boolean {
  if (source === "antigravity") {
    return isAntigravityCliSession(filePath);
  }
  return sourceSupportsResume(source);
}

/** Whether an Antigravity session was recovered read-only from
 *  `conversation_summaries.db` (`conversations_fts`) without a JSONL file. */
export function isAntigravityFtsSession(source: string, filePath: string | null | undefined): boolean {
  return source === "antigravity" && !!filePath && /[\\/]conversation_summaries\.db#[^\\/]+$/.test(filePath);
}

/** An Antigravity IDE session: shown with disabled resume / delete actions. */
export function isAntigravityIdeSession(source: string, filePath: string | null | undefined): boolean {
  return source === "antigravity" && !isAntigravityCliSession(filePath) && !isAntigravityFtsSession(source, filePath);
}

/** Whether one session can be deleted. Antigravity CLI sessions are deleted
 *  permanently through `agy conversations clean`; IDE sessions only in the IDE. */
export function sessionSupportsDelete(source: string, filePath: string | null | undefined): boolean {
  if (source === "antigravity") {
    return isAntigravityCliSession(filePath);
  }
  return sourceSupportsDelete(source);
}

/** Deletes of this source bypass the recycle bin and cannot be undone. */
export function sourceDeletesPermanently(source: string): boolean {
  return source === "antigravity";
}

/** Sources with token usage stats (overview, request log, per-session cost). */
export function sourceSupportsStats(source: string): boolean {
  return isSessionSource(source);
}

/** Whether the source's local CLI can run a chat inside the app. */
export function sourceSupportsInlineChat(source: string): source is InlineChatSource {
  return (INLINE_CHAT_SOURCE_IDS as readonly string[]).includes(source);
}

/** Whether one session can be continued inside the app. */
export function sessionSupportsInlineChat(source: string, filePath: string | null | undefined): boolean {
  // To enable IDE sessions, use `!isAntigravityFtsSession(source, filePath)`.
  if (source === "antigravity") return isAntigravityCliSession(filePath);
  return sourceSupportsInlineChat(source);
}

/** Whether a session can't be continued because its directory is unknown or
 *  gone. Only checked for Antigravity, whose conversations need none. */
export function chatDirectoryMissing(
  source: string,
  directory: string,
  project: { pathExists: boolean; isVirtual?: boolean } | null | undefined,
): boolean {
  if (source !== "antigravity") return false;
  // `<antigravity-no-workspace>` stands for "no directory" in project ids.
  return !directory || directory.startsWith("<") || (!!project && (project.isVirtual === true || !project.pathExists));
}

/** Whether the source's chat stream carries Agent Client Protocol updates. */
export function sourceUsesAcp(source: string): boolean {
  return source === "antigravity";
}

/** Sources with an API key / base URL config to load and override (Claude / Codex). */
export function sourceHasCliConfig(source: string): source is "claude" | "codex" {
  return source === "claude" || source === "codex";
}

/** Sources whose chat model list can be fetched. The others always use the
 *  default model of their CLI. */
export function sourceHasModelList(source: string): source is "claude" | "codex" | "omp" {
  return source === "claude" || source === "codex" || source === "omp";
}
