import type { DisplayContentBlock, DisplayMessage } from "../types";

export type ReadingMode = "smart" | "simple" | "full";
export interface ReadingSettings {
  mode: ReadingMode;
  size: number;
  leading: number;
  width: "narrow" | "medium" | "wide" | "full";
  spacing: "compact" | "normal" | "loose";
  code: number;
  wrap: boolean;
}

export const defaults: ReadingSettings = {
  mode: "smart", size: 16, leading: 1.8, width: "medium", spacing: "normal", code: 14, wrap: false,
};
export const preferenceKey = "asv.reading.v1";

export function readSettings(): ReadingSettings {
  try {
    const value = JSON.parse(localStorage.getItem(preferenceKey) ?? "{}");
    const number = (key: "size" | "leading" | "code", min: number, max: number) =>
      Number.isFinite(value[key]) ? Math.min(max, Math.max(min, value[key])) : defaults[key];
    return {
      mode: ["smart", "simple", "full"].includes(value.mode) ? value.mode : defaults.mode,
      size: number("size", 13, 22),
      leading: number("leading", 1.4, 2.2),
      width: ["narrow", "medium", "wide", "full"].includes(value.width) ? value.width : defaults.width,
      spacing: ["compact", "normal", "loose"].includes(value.spacing) ? value.spacing : defaults.spacing,
      code: number("code", 12, 18),
      wrap: value.wrap === true,
    };
  } catch { return defaults; }
}

export function summarize(blocks: DisplayContentBlock[]) {
  let calls = 0, thoughts = 0, outputs = 0, errors = 0;
  for (const block of blocks) {
    switch (block.type) {
      case "function_call": case "tool_use": calls++; break;
      case "thinking": case "reasoning": thoughts++; break;
      case "tool_result": outputs++; if (block.is_error) errors++; break;
      case "function_call_output":
        outputs++;
        if (/^(?:Exit code:|Process exited with code)\s*-?[1-9]\d*\b/im.test(block.output.slice(0, 512))) errors++;
        break;
    }
  }
  return { calls, thoughts, outputs, errors };
}

/** Text and images are what a message says; an image after a tool result
 *  belongs to that result. */
export function isProse(message: DisplayMessage, block: DisplayContentBlock) {
  return block.type === "text" || (block.type === "image" && message.role !== "tool");
}

// Keep absolute indices intact. Never merge through a question or a text reply.
export function readingRows(messages: DisplayMessage[], mode: ReadingMode) {
  const rows: Array<{ start: number; end: number; details: boolean; continuation: boolean }> = [];
  let reply: DisplayMessage | undefined;
  for (const [i, message] of messages.entries()) {
    const details = mode !== "full" && message.role !== "user" &&
      message.content.length > 0 && !message.content.some((block) => isProse(message, block));
    const last = rows[rows.length - 1];
    if (details && last?.details) {
      last.end = i + 1;
      continue;
    }
    // An intervening activity summary doesn't start a new answer. Keep each
    // original index addressable for search, copy, links and scroll restoration.
    const body = mode !== "full" && message.role === "assistant" && !details;
    const continuation = body && !!reply &&
      (!reply.model || !message.model || message.model === reply.model);
    rows.push({ start: i, end: i + 1, details, continuation });
    if (!details) reply = body ? message : undefined;
  }
  return rows;
}

export function questionAt(questions: { messageIndex: number }[], index: number) {
  let lo = 0, hi = questions.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (questions[mid].messageIndex <= index) lo = mid + 1;
    else hi = mid;
  }
  return lo - 1;
}

export function currentQuestionAt(
  questions: { messageIndex: number }[],
  window: { offset: number; messages: DisplayMessage[] },
  visibleIndex: number,
) {
  if (!window.messages.length) return -1;
  const index = Math.max(window.offset, Math.min(visibleIndex, window.offset + window.messages.length - 1));
  return questionAt(questions, index);
}

export interface ReadingPosition { index: number; offset: number; bottom: boolean }

// v2: image-only messages are listed now, which shifts the index of every
// message after one. Indices saved before that may point at another message.
// v3: the context Codex injects is no longer listed, which shifts them again.
const positionsKey = "asv.reading.positions.v3";
const obsoletePositionsKeys = ["asv.reading.positions.v1", "asv.reading.positions.v2"];
export function readPosition(key: string): ReadingPosition | null {
  try {
    const value = JSON.parse(localStorage.getItem(positionsKey) ?? "{}")[key];
    if (Number.isSafeInteger(value?.index) && value.index >= 0 && Number.isFinite(value.offset)
      && typeof value.bottom === "boolean") return value;
  } catch { /* Unavailable storage */ }
  return null;
}

export function savePosition(key: string, value: ReadingPosition) {
  try {
    const positions = JSON.parse(localStorage.getItem(positionsKey) ?? "{}");
    delete positions[key];
    const recent = Object.fromEntries(Object.entries(positions).slice(-99));
    localStorage.setItem(positionsKey, JSON.stringify({ ...recent, [key]: value }));
    for (const obsolete of obsoletePositionsKeys) localStorage.removeItem(obsolete);
  } catch { /* Reading still works with storage disabled. */ }
}
