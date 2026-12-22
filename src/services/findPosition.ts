import type { SessionBlockMatch } from "../types";
import type { FindSelection } from "./sessionFind";

/** The hit a reader is on: its message, block, and which occurrence in the block. */
export interface HitPlace {
  messageIndex: number;
  blockIndex: number;
  relative: number;
}

export function placeOf({ active, occurrence }: FindSelection): HitPlace {
  return { messageIndex: active.messageIndex, blockIndex: active.blockIndex, relative: occurrence - active.first };
}

/** Occurrence of the same hit in newer results of the session, or of the next hit after it. */
export function occurrenceAt(matches: SessionBlockMatch[], place: HitPlace): number {
  let first = 0;
  for (const match of matches) {
    const order = match.messageIndex - place.messageIndex || match.blockIndex - place.blockIndex;
    if (order === 0) return first + Math.min(place.relative, match.count - 1);
    if (order > 0) return first;
    first += match.count;
  }
  return Math.max(0, first - 1);
}

/** Rail positions of messages with hits. Those that would share a tick are merged. */
export function hitTicks(
  byMessage: FindSelection["byMessage"],
  total: number,
  maxTicks: number,
): Array<{ percent: number; count: number }> {
  const steps = Math.max(1, Math.floor(maxTicks) - 1);
  const counts = new Map<number, number>();
  for (const [messageIndex, blocks] of byMessage) {
    let count = 0;
    for (const hit of blocks.values()) count += hit.count;
    const step = Math.round(Math.min(1, messageIndex / Math.max(1, total - 1)) * steps);
    counts.set(step, (counts.get(step) ?? 0) + count);
  }
  return Array.from(counts, ([step, count]) => ({ percent: (step / steps) * 100, count }));
}
