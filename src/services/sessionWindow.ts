import type { DisplayMessage, RangeMessages } from "../types";

/** A contiguous part of a session, addressed by absolute message index. */
export interface SessionWindow {
  messages: DisplayMessage[];
  loadedStart: number;
  total: number;
}

export type ReadRange = (start: number, end: number) => Promise<RangeMessages>;

const TAIL_PAGE_SIZE = 300;
const MAX_TAIL_PAGES = 10;

/** Prepend up to `size` messages. An unexpected range is an error, never a gap. */
export async function extendOlder(window: SessionWindow, read: ReadRange, size: number): Promise<SessionWindow> {
  if (window.loadedStart === 0) return window;
  const start = Math.max(0, window.loadedStart - size);
  const range = await read(start, window.loadedStart);
  if (range.start !== start || range.end !== window.loadedStart || range.messages.length !== range.end - start) {
    throw new Error("The session changed while loading earlier messages");
  }
  return { messages: [...range.messages, ...window.messages], loadedStart: start, total: range.total };
}

/**
 * Append what was recorded since the window was read. Returns the same object
 * when nothing changed, and null when the session was rewritten, in which case
 * the caller has to read its end again.
 */
export async function extendToTail(window: SessionWindow, read: ReadRange): Promise<SessionWindow | null> {
  if (window.messages.length === 0) return null;
  let current = window;
  for (let page = 0; page < MAX_TAIL_PAGES; page++) {
    // Read the last known message again to notice a rewritten file.
    const end = current.loadedStart + current.messages.length;
    const range = await read(end - 1, end + TAIL_PAGE_SIZE);
    const last = current.messages[current.messages.length - 1];
    if (range.total < end || range.start !== end - 1 ||
      JSON.stringify(range.messages[0]) !== JSON.stringify(last)) return null;
    const added = range.messages.slice(1);
    if (added.length > 0 || range.total !== current.total) {
      current = { messages: [...current.messages, ...added], loadedStart: current.loadedStart, total: range.total };
    }
    if (added.length === 0 || end + added.length >= range.total) break;
  }
  return current;
}
