import type { DailyTokenEntry, DeletedUsage, RequestRecord } from "../types";

// Requests of sessions whose files are gone come from the usage ledger. They
// count like any other request, but there is no session left to open.

/** Values of the "session file" filter of the request log. */
export type SourceFileFilter = "" | "existing" | "deleted";

export function parseSourceFileFilter(value: string | null): SourceFileFilter {
  return value === "existing" || value === "deleted" ? value : "";
}

/** The filter as the backend takes it; null means both. */
export function sourceDeletedOf(filter: SourceFileFilter): boolean | null {
  return filter === "" ? null : filter === "deleted";
}

export function canOpenRequest(record: Pick<RequestRecord, "projectId" | "filePath" | "sourceDeleted">): boolean {
  return Boolean(record.projectId && record.filePath) && !record.sourceDeleted;
}

/** The deleted part of the days on screen, or null when there is none. */
export function deletedUsageOf(days: DailyTokenEntry[]): Omit<DeletedUsage, "sessionCount"> | null {
  const sum = { requestCount: 0, totalTokens: 0, costUsd: 0 };
  for (const day of days) {
    sum.requestCount += day.deletedMessageCount ?? 0;
    sum.totalTokens += day.deletedTotalTokens ?? 0;
    sum.costUsd += day.deletedCostUsd ?? 0;
  }
  return sum.requestCount > 0 ? sum : null;
}
