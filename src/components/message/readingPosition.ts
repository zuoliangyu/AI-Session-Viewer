import type { ReadingPosition } from "../../services/reading";

function rowIndex(row: HTMLElement) {
  return Number(row.dataset.messageIndex ?? row.dataset.readingStart);
}

// The thread children are ordered by absolute message index. Use binary search
// so "load all" doesn't turn every scroll event into a full layout scan.
function findRow(viewport: HTMLElement, before: (row: HTMLElement) => boolean) {
  const rows = viewport.querySelector(".reading-thread")?.children;
  if (!rows?.length) return null;
  let lo = 0, hi = rows.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (before(rows[mid] as HTMLElement)) lo = mid + 1;
    else hi = mid;
  }
  return rows[Math.min(lo, rows.length - 1)] as HTMLElement;
}

export function visiblePosition(viewport: HTMLElement, tail: boolean): ReadingPosition | null {
  const top = viewport.getBoundingClientRect().top;
  const row = findRow(viewport, (item) => item.getBoundingClientRect().bottom <= top + 12);
  if (!row || !Number.isFinite(rowIndex(row))) return null;
  return {
    index: rowIndex(row),
    offset: row.getBoundingClientRect().top - top,
    bottom: tail && viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop < 6,
  };
}

export function alignPosition(viewport: HTMLElement, position: ReadingPosition) {
  if (position.bottom) {
    viewport.scrollTop = viewport.scrollHeight;
    return;
  }
  const row = findRow(viewport, (item) => Number(item.dataset.readingEnd ?? rowIndex(item) + 1) <= position.index);
  if (!row) return;
  const offset = Math.max(1 - row.offsetHeight, Math.min(position.offset, viewport.clientHeight / 2));
  viewport.scrollTop += row.getBoundingClientRect().top - viewport.getBoundingClientRect().top - offset;
}
