import { diffArrays } from "diff";

interface DiffLine {
  type: "added" | "removed" | "context";
  text: string;
  oldNum?: number;
  newNum?: number;
}

// Bound both algorithm work and rendered rows. null shows the original texts.
export function computeDiff(before: string, after: string): DiffLine[] | null {
  if (before.length + after.length > 256_000) return null;
  const split = (text: string) => text ? text.split("\n", 1501) : [];
  const oldLines = split(before);
  const newLines = split(after);
  if (oldLines.length + newLines.length > 1500) return null;
  const changes = diffArrays(oldLines, newLines, { maxEditLength: 300, timeout: 25 });
  if (!changes) return null;

  const lines: DiffLine[] = [];
  let oldNum = 0;
  let newNum = 0;
  for (const change of changes) {
    for (const text of change.value) {
      if (change.added) lines.push({ type: "added", text, newNum: ++newNum });
      else if (change.removed) lines.push({ type: "removed", text, oldNum: ++oldNum });
      else lines.push({ type: "context", text, oldNum: ++oldNum, newNum: ++newNum });
    }
  }
  return lines;
}
