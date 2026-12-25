import type { ComponentType } from "react";
import { AntigravityMark, ClaudeMark, CodexMark, GeminiMark, GrokMark, OmpMark } from "./ProviderMarks";
import { SOURCE_IDS, SOURCE_LABELS, VIEW_ONLY_SOURCES, type SessionSource } from "../../utils/sources";

// Ids, labels and capability checks live in the JSX-free utils/sources.ts;
// this module adds the provider marks for the source pickers.
export {
  VIEW_ONLY_SOURCES,
  getSourceLabel,
  sourceSupportsDelete,
  sourceSupportsFork,
  sourceSupportsResume,
  sessionSupportsResume,
  sessionSupportsDelete,
  sourceDeletesPermanently,
  isAntigravityFtsSession,
  isAntigravityIdeSession,
  sourceSupportsStats,
  type SessionSource,
} from "../../utils/sources";

// Marks carry their own brand colours; Codex and Grok are `currentColor`.
const SOURCE_ICONS: Record<SessionSource, { icon: ComponentType<{ className?: string }>; iconClass: string }> = {
  claude: { icon: ClaudeMark, iconClass: "" },
  codex: { icon: CodexMark, iconClass: "text-foreground" },
  grok: { icon: GrokMark, iconClass: "text-foreground" },
  omp: { icon: OmpMark, iconClass: "" },
  gemini: { icon: GeminiMark, iconClass: "" },
  antigravity: { icon: AntigravityMark, iconClass: "" },
};

export const SOURCE_OPTIONS = SOURCE_IDS.map((id) => ({
  id,
  label: SOURCE_LABELS[id],
  ...SOURCE_ICONS[id],
}));

/** Sources that can be exported by session transfer — all of them. */
export const TRANSFER_SOURCE_OPTIONS = SOURCE_OPTIONS;

/** Exported as a backup only: importing would need writes to the source's
 *  own database (see `ANTIGRAVITY_IMPORT_REASON` in session-core). */
export const EXPORT_ONLY_SOURCES: readonly string[] = ["antigravity"];

const HIDDEN_SOURCES_KEY = "hiddenSessionSources";
/** Fired on `window` when the hidden-source preference changes, so the sidebar
 *  and the settings page stay in sync without sharing component state. */
export const HIDDEN_SOURCES_CHANGED = "asv:hidden-sources-changed";

export function readHiddenSources(): SessionSource[] {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(HIDDEN_SOURCES_KEY) || "[]");
    const hidden = SOURCE_OPTIONS.filter((option) => Array.isArray(stored) && stored.includes(option.id)).map(
      (option) => option.id,
    );
    return hidden.length < SOURCE_OPTIONS.length ? hidden : [];
  } catch {
    return [];
  }
}

/** Persist the hidden sources. At least one source must stay visible. */
export function writeHiddenSources(next: SessionSource[]): boolean {
  if (next.length >= SOURCE_OPTIONS.length) return false;
  try {
    localStorage.setItem(HIDDEN_SOURCES_KEY, JSON.stringify(next));
  } catch {
    // storage unavailable: still notify so the current window updates
  }
  window.dispatchEvent(new Event(HIDDEN_SOURCES_CHANGED));
  return true;
}
