import type { DisplayContentBlock, SessionBlockMatch } from "../types";

export interface BlockHit extends SessionBlockMatch {
  first: number;
  query: string;
}

export interface FindSelection {
  byMessage: Map<number, Map<number, BlockHit>>;
  active: BlockHit;
  occurrence: number;
}

// Keep cumulative counts instead of expanding one entry per occurrence.
export function indexMatches(query: string, matches: SessionBlockMatch[]) {
  const byMessage = new Map<number, Map<number, BlockHit>>();
  let total = 0;
  const blocks = matches.map((match) => {
    const hit = { ...match, first: total, query };
    total += hit.count;
    let row = byMessage.get(hit.messageIndex);
    if (!row) {
      row = new Map();
      byMessage.set(hit.messageIndex, row);
    }
    row.set(hit.blockIndex, hit);
    return hit;
  });
  return {
    total,
    select(position: number): FindSelection | null {
      if (!total) return null;
      const occurrence = ((position % total) + total) % total;
      let low = 0;
      let high = blocks.length;
      while (low + 1 < high) {
        const mid = Math.floor((low + high) / 2);
        if (blocks[mid].first <= occurrence) low = mid;
        else high = mid;
      }
      return { byMessage, active: blocks[low], occurrence };
    },
  };
}

export function blockSource(block: DisplayContentBlock): string {
  switch (block.type) {
    case "text":
    case "reasoning": return block.text;
    case "thinking": return block.thinking;
    case "tool_use": return block.name + "\n" + block.input;
    case "function_call": return block.name + "\n" + block.arguments;
    case "tool_result": return block.content;
    case "function_call_output": return block.output;
    case "image": return "";
  }
}

// Match Rust's ASCII-only case folding without changing UTF-16 offsets.
function fold(value: string) {
  return value.replace(/[A-Z]+/g, (letters) => letters.toLowerCase());
}

const PAGE = 128;
const CONTEXT = 3000;

// Cache a sparse cursor for dense logs. Switching between adjacent hits never
// rescans the preceding pages or creates thousands of <mark> elements.
export function createExcerpt(source: string, query: string) {
  const needle = fold(query);
  const text = /[a-z]/.test(needle) ? fold(source) : source;
  const starts = [0];
  return (selected: number) => {
    const page = Math.floor(Math.max(0, selected) / PAGE);
    let cursor = starts[Math.min(page, starts.length - 1)];
    for (let i = (starts.length - 1) * PAGE; i < page * PAGE; i++) {
      const at = text.indexOf(needle, cursor);
      if (at < 0) break;
      cursor = at + needle.length;
      if ((i + 1) % PAGE === 0) starts.push(cursor);
    }
    const offsets: number[] = [];
    for (let i = 0; i < PAGE; i++) {
      const at = text.indexOf(needle, cursor);
      if (at < 0) break;
      offsets.push(at);
      cursor = at + needle.length;
    }
    const active = selected < 0 ? undefined : offsets[selected % PAGE];
    const center = active ?? offsets[0] ?? 0;
    const start = Math.max(0, center - CONTEXT, starts[page] ?? 0);
    const end = Math.min(source.length, center + query.length + CONTEXT,
      offsets.length === PAGE ? cursor : source.length);
    return { start, end, active, offsets: offsets.filter((at) => at >= start && at < end) };
  };
}
