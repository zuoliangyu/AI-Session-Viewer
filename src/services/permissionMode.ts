import type { ChatSource, PermissionMode } from "../types/chat";

export const PERMISSION_MODES: readonly PermissionMode[] = ["ask", "acceptEdits", "full"];

const storageKey = (source: ChatSource) => `chat_permissionMode_${source}`;

function isPermissionMode(value: unknown): value is PermissionMode {
  return (PERMISSION_MODES as readonly unknown[]).includes(value);
}

/**
 * The stored mode of a source. The former "skip permissions" switch only ever
 * had an effect on Claude: other sources start at "ask" whatever it said, so
 * that it cannot silently turn into full access there.
 */
export function readPermissionMode(source: ChatSource): PermissionMode {
  const stored = localStorage.getItem(storageKey(source));
  if (isPermissionMode(stored)) return stored;
  return source === "claude" && localStorage.getItem("chat_skipPermissions") === "true" ? "full" : "ask";
}

export function readPermissionModes(): Record<ChatSource, PermissionMode> {
  return {
    claude: readPermissionMode("claude"),
    codex: readPermissionMode("codex"),
    omp: readPermissionMode("omp"),
    antigravity: readPermissionMode("antigravity"),
  };
}

export function writePermissionMode(source: ChatSource, mode: PermissionMode): void {
  localStorage.setItem(storageKey(source), mode);
}
