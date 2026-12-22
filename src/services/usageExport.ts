import { t } from "../i18n/index.js";
import type { DailyTokenEntry, ProjectCostEntry, RequestLogPage, RequestRecord } from "../types";
import { formatDateTime } from "../utils/dateTime";

/** Excel only detects UTF-8 in a CSV file when it starts with this mark. */
export const CSV_BOM = "\ufeff";
/** Records per request while exporting the request log. */
export const EXPORT_PAGE_SIZE = 5000;
/** Attempts at a paged read before the log is fetched in one request. */
const MAX_PAGED_ATTEMPTS = 3;

export type CsvValue = string | number | null;
export type UsageFormat = "csv" | "json";

/** Numbers stay numbers. Text that a spreadsheet would run as a formula gets a
 *  leading apostrophe; quotes and line breaks are escaped as in RFC 4180. */
export function csvCell(value: CsvValue): string {
  if (value === null) return "";
  if (typeof value === "number") return Number.isFinite(value) ? String(value) : "";
  const text = /^[=+\-@\t\r]/.test(value) ? `'${value}` : value;
  return /[",\r\n]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
}

function csvRow(values: CsvValue[]): string {
  return values.map(csvCell).join(",") + "\r\n";
}

function csvFile(rows: CsvValue[][]): string {
  return CSV_BOM + rows.map(csvRow).join("");
}

/** Cost of the priced part, or null when no model in `costs` has a price. */
function pricedCost(costs: Record<string, number>, unpriced: string[], total: number): number | null {
  const models = Object.keys(costs);
  if (unpriced.length > 0 && models.every((model) => unpriced.includes(model))) return null;
  return total;
}

function dailyRows(days: DailyTokenEntry[]) {
  return days.map((day) => {
    const deletedCost = day.deletedCostUsd ?? 0;
    // Without a per-model split, 0 on a day with unpriced models is unknown.
    const deletedCostUnknown = deletedCost === 0 && (day.deletedMessageCount ?? 0) > 0 && day.unpricedModels.length > 0;
    return {
      date: day.date,
      requests: day.messageCount,
      inputTokens: day.inputTokens,
      cacheReadTokens: day.cacheReadTokens,
      cacheCreationTokens: day.cacheCreationTokens,
      outputTokens: day.outputTokens,
      totalTokens: day.totalTokens,
      costUsd: pricedCost(day.costByModel, day.unpricedModels, day.costUsd),
      unpricedModels: day.unpricedModels,
      // The part whose session files are gone.
      deletedRequests: day.deletedMessageCount ?? 0,
      deletedTokens: day.deletedTotalTokens ?? 0,
      deletedCostUsd: deletedCostUnknown ? null : deletedCost,
    };
  });
}

function modelRows(days: DailyTokenEntry[]) {
  const models = new Map<string, { model: string; totalTokens: number; costUsd: number | null }>();
  for (const day of days) {
    for (const [model, tokens] of Object.entries(day.tokensByModel)) {
      const row = models.get(model) ?? { model, totalTokens: 0, costUsd: 0 };
      row.totalTokens += tokens;
      if (day.unpricedModels.includes(model)) row.costUsd = null;
      else if (row.costUsd !== null) row.costUsd += day.costByModel[model] ?? 0;
      models.set(model, row);
    }
  }
  return [...models.values()].sort((a, b) => b.totalTokens - a.totalTokens);
}

function projectRows(projects: ProjectCostEntry[]) {
  return projects.map((project) => ({
    projectId: project.projectId,
    project: project.displayName,
    requests: project.requestCount,
    totalTokens: project.totalTokens,
    cacheReadTokens: project.cacheReadTokens,
    // The summary has no per-model split here: 0 with unpriced usage is unknown.
    costUsd: project.hasUnpricedUsage && project.costUsd === 0 ? null : project.costUsd,
    hasUnpricedUsage: project.hasUnpricedUsage,
    deletedRequests: project.deletedRequestCount ?? 0,
  }));
}

export function dailyCsv(days: DailyTokenEntry[], timeZone: string): string {
  return csvFile([
    [
      t("日期（{{zone}}）", { zone: timeZone }), t("请求数"), t("输入 Token"), t("缓存读取 Token"), t("缓存写入 Token"),
      t("输出 Token"), t("总 Token"), t("已定价部分花费 (USD)"), t("未定价模型"),
      t("源文件已删除：请求数"), t("源文件已删除：总 Token"), t("源文件已删除：已定价部分花费 (USD)"),
    ],
    ...dailyRows(days).map((day) => [
      day.date, day.requests, day.inputTokens, day.cacheReadTokens, day.cacheCreationTokens,
      day.outputTokens, day.totalTokens, day.costUsd, day.unpricedModels.join("; "),
      day.deletedRequests, day.deletedTokens, day.deletedCostUsd,
    ]),
  ]);
}

export function modelsCsv(days: DailyTokenEntry[]): string {
  return csvFile([
    [t("模型"), t("总 Token"), t("花费 (USD)"), t("定价状态")],
    ...modelRows(days).map((row) => [
      row.model, row.totalTokens, row.costUsd, row.costUsd === null ? t("未定价") : t("已定价"),
    ]),
  ]);
}

export function projectsCsv(projects: ProjectCostEntry[]): string {
  return csvFile([
    [
      t("项目"), t("项目 ID"), t("请求数"), t("总 Token"), t("缓存读取 Token"),
      t("已定价部分花费 (USD)"), t("定价状态"), t("源文件已删除：请求数"),
    ],
    ...projectRows(projects).map((row) => [
      row.project, row.projectId, row.requests, row.totalTokens, row.cacheReadTokens,
      row.costUsd, row.hasUnpricedUsage ? t("含未定价用量") : t("已定价"), row.deletedRequests,
    ]),
  ]);
}

export function summaryJson(options: {
  source: string;
  timeZone: string;
  startDate: string;
  endDate: string;
  days: DailyTokenEntry[];
  /** null when the project totals could not be loaded. */
  projects: ProjectCostEntry[] | null;
}): string {
  return JSON.stringify({
    source: options.source,
    timeZone: options.timeZone,
    startDate: options.startDate || null,
    endDate: options.endDate || null,
    exportedAt: new Date().toISOString(),
    daily: dailyRows(options.days),
    models: modelRows(options.days),
    // Project totals always cover the whole history, whatever the date range.
    projectsAllTime: options.projects && projectRows(options.projects),
  }, null, 2);
}

export interface RequestExportOptions {
  format: UsageFormat;
  source: string;
  timeZone: string;
  /** Filter in effect, written into the JSON file. */
  filter: Record<string, string | boolean | null | undefined>;
  projectName: (projectId: string) => string;
  fetchPage: (page: number, pageSize: number) => Promise<RequestLogPage>;
  onProgress: (loaded: number, total: number) => void;
  signal: AbortSignal;
}

function requestCsvRow(record: RequestRecord, options: RequestExportOptions): string {
  return csvRow([
    record.timestamp ? formatDateTime(record.timestamp, options.timeZone) : "",
    options.projectName(record.projectId), record.model,
    record.inputTokens, record.cacheReadTokens, record.cacheCreationTokens, record.outputTokens, record.totalTokens,
    record.durationMs, record.isPriced ? record.costUsd : null, record.isPriced ? t("已定价") : t("未定价"),
    record.sessionId, record.projectId, record.filePath, record.messageUuid,
    record.sourceDeleted ? t("已删除") : t("仍存在"),
  ]);
}

function requestJsonRow(record: RequestRecord, options: RequestExportOptions): string {
  return JSON.stringify({
    ...record,
    sourceDeleted: record.sourceDeleted ?? false,
    localTime: record.timestamp ? formatDateTime(record.timestamp, options.timeZone) : null,
    project: options.projectName(record.projectId),
    costUsd: record.isPriced ? record.costUsd : null,
  });
}

/**
 * Read every record that matches the filter, page by page, and return the file
 * content, or null when `signal` aborts. Pages are turned into text as they
 * arrive. Requests logged meanwhile shift later pages, so a changed total
 * starts over; if that keeps happening, everything is read in one request.
 */
export async function buildRequestExport(options: RequestExportOptions): Promise<string | null> {
  const { format, fetchPage, onProgress, signal } = options;
  const toRow = format === "csv" ? requestCsvRow : requestJsonRow;
  let total = 0;

  for (let attempt = 1; ; attempt++) {
    const paged = attempt <= MAX_PAGED_ATTEMPTS;
    // Room for records added since the last attempt; the check below still applies.
    const pageSize = paged ? EXPORT_PAGE_SIZE : total + EXPORT_PAGE_SIZE;
    const parts: string[] = [];
    let loaded = 0;
    let complete = false;
    for (let page = 0; ; page++) {
      const result = await fetchPage(page, pageSize);
      if (signal.aborted) return null;
      if (page === 0) total = result.total;
      else if (result.total !== total) break;
      if (result.records.length > 0) {
        parts.push(result.records.map((record) => toRow(record, options)).join(format === "csv" ? "" : ",\n"));
      }
      loaded += result.records.length;
      onProgress(loaded, total);
      if (!result.hasMore) {
        complete = loaded === total;
        break;
      }
      if (result.records.length === 0) break;
    }
    if (!complete) {
      if (paged) continue;
      throw new Error(t("导出期间记录不断变化，请稍后重试。"));
    }

    if (format === "csv") {
      return CSV_BOM + csvRow([
        t("时间（{{zone}}）", { zone: options.timeZone }), t("项目"), t("模型"),
        t("输入 Token"), t("缓存读取 Token"), t("缓存写入 Token"), t("输出 Token"), t("总 Token"),
        t("耗时 (ms)"), t("花费 (USD)"), t("定价状态"),
        t("会话 ID"), t("项目 ID"), t("会话文件"), t("消息 ID"), t("源文件"),
      ]) + parts.join("");
    }
    const head = JSON.stringify({
      source: options.source,
      timeZone: options.timeZone,
      filter: options.filter,
      exportedAt: new Date().toISOString(),
      total,
    });
    return `${head.slice(0, -1)},"records":[\n${parts.join(",\n")}\n]}\n`;
  }
}
