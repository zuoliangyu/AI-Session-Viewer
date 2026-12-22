import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { useEffect, useMemo, useRef, useState } from "react";
import { useSearchParams, useNavigate } from "react-router-dom";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ArrowLeft,
  Loader2,
  Receipt,
  X,
  ExternalLink,
  Clock,
} from "lucide-react";
import { useAppStore } from "../../stores/appStore";
import { getSourceLabel } from "../layout/sourceOptions";
import type { RequestLogFilter, RequestRecord } from "../../types";
import { formatShortDateTime, getSystemTimeZone } from "../../utils/dateTime";
import { RequestLogExport } from "./RequestLogExport";
import { useShallow } from "zustand/react/shallow";
import { buildSessionMessageUrl } from "../../services/messageNavigation";
import { canOpenRequest, parseSourceFileFilter, sourceDeletedOf } from "../../services/deletedUsage";
import { formatCost, formatDuration, formatTokens } from "../../utils/format";

/** Truncate the middle of a path so the "interesting" tail is preserved. */
function truncatePath(p: string, max = 32): string {
  if (p.length <= max) return p;
  const head = Math.floor((max - 1) / 2);
  const tail = max - 1 - head;
  return `${p.slice(0, head)}…${p.slice(-tail)}`;
}

export function RequestLogPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const {
    source,
    requestLog,
    requestLogTotal,
    requestLogTotalCost,
    requestLogHasUnpricedUsage,
    requestLogPage,
    requestLogPageSize,
    requestLogHasMore,
    requestLogLoading,
    requestLogError,
    requestLogFilter,
    loadRequestLog,
    projects,
    loadProjects,
    timeZone,
  } = useAppStore(
    useShallow((state) => ({ source: state.source, requestLog: state.requestLog, requestLogTotal: state.requestLogTotal, requestLogTotalCost: state.requestLogTotalCost, requestLogHasUnpricedUsage: state.requestLogHasUnpricedUsage, requestLogPage: state.requestLogPage, requestLogPageSize: state.requestLogPageSize, requestLogHasMore: state.requestLogHasMore, requestLogLoading: state.requestLogLoading, requestLogError: state.requestLogError, requestLogFilter: state.requestLogFilter, loadRequestLog: state.loadRequestLog, projects: state.projects, loadProjects: state.loadProjects, timeZone: state.timeZone })),
  );
  const initialFilter: RequestLogFilter = useMemo(() => ({
    projectId: searchParams.get("projectId"),
    sessionId: searchParams.get("sessionId"),
    startDate: searchParams.get("startDate"),
    endDate: searchParams.get("endDate"),
    model: searchParams.get("model"),
    sourceDeleted: sourceDeletedOf(parseSourceFileFilter(searchParams.get("sourceFile"))),
    page: 0,
    pageSize: 500,
  }), [searchParams]);
  const appliedSourceFile = parseSourceFileFilter(searchParams.get("sourceFile"));

  const [projectId, setProjectId] = useState(initialFilter.projectId ?? "");
  const [modelFilter, setModelFilter] = useState(initialFilter.model ?? "");
  const [sourceFile, setSourceFile] = useState(appliedSourceFile);
  const [startDate, setStartDate] = useState(initialFilter.startDate ?? "");
  const [endDate, setEndDate] = useState(initialFilter.endDate ?? "");

  useEffect(() => {
    if (useAppStore.getState().projects.length === 0) void loadProjects();
  }, [source, loadProjects]);

  useEffect(() => {
    setProjectId(initialFilter.projectId ?? "");
    setModelFilter(initialFilter.model ?? "");
    setSourceFile(appliedSourceFile);
    setStartDate(initialFilter.startDate ?? "");
    setEndDate(initialFilter.endDate ?? "");
    void loadRequestLog(initialFilter);
  }, [source, timeZone, initialFilter, appliedSourceFile, loadRequestLog]);

  const applyFilterParams = (params: URLSearchParams) => {
    if (params.toString() === searchParams.toString()) {
      void loadRequestLog(initialFilter);
    } else {
      setSearchParams(params, { replace: true });
    }
  };

  const applyFilters = () => {
    // Reflect filters in the URL for shareability / back-nav.
    const params = new URLSearchParams();
    if (projectId) params.set("projectId", projectId);
    if (modelFilter) params.set("model", modelFilter);
    if (sourceFile) params.set("sourceFile", sourceFile);
    if (startDate) params.set("startDate", startDate);
    if (endDate) params.set("endDate", endDate);
    applyFilterParams(params);
  };

  const resetFilters = () => {
    setProjectId("");
    setModelFilter("");
    setSourceFile("");
    setStartDate("");
    setEndDate("");
    applyFilterParams(new URLSearchParams());
  };

  // Discover model options actually present in the log so the filter
  // dropdown only shows real values.
  const modelOptions = useMemo(() => {
    const set = new Set<string>();
    if (modelFilter) set.add(modelFilter);
    for (const r of requestLog) set.add(r.model);
    return Array.from(set).sort();
  }, [requestLog, modelFilter]);

  // Virtualize the current page; changing pages does not retain earlier rows.
  const scrollRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: requestLog.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 36,
    overscan: 12,
  });
  useEffect(() => {
    if (scrollRef.current) scrollRef.current.scrollTop = 0;
  }, [requestLog]);

  const rangeStart = requestLog.length ? requestLogPage * requestLogPageSize + 1 : 0;
  const rangeEnd = requestLog.length ? rangeStart + requestLog.length - 1 : 0;

  const handleRowClick = (record: RequestRecord) => {
    if (!canOpenRequest(record)) return;
    navigate(buildSessionMessageUrl(record.projectId, record.filePath, record.messageUuid));
  };

  return (
    <div className="flex flex-col h-full">
      {/* Header */}
      <div className="border-b border-border bg-card px-4 py-3 flex flex-wrap items-center gap-3">
        <button
          onClick={() => navigate("/stats")}
          className="p-1.5 rounded text-muted-foreground hover:text-foreground hover:bg-accent/50 transition-colors"
          title={t("返回统计")}
        >
          <ArrowLeft className="w-4 h-4" />
        </button>
        <Receipt className="w-5 h-5 text-muted-foreground" />
        <h1 className="workspace-page-title">{t("逐请求账单")}</h1>
        <span className="text-xs text-muted-foreground">
          ({getSourceLabel(source)})
        </span>
        <div className="ml-auto flex items-center gap-4 text-xs text-muted-foreground">
          <span>
            {t("共")}<span className="font-semibold text-foreground">{requestLogTotal.toLocaleString()}</span> {t("条")}</span>
          <span>
            {t("累计花费")}{" "}
            <span className="font-semibold text-success">
              {requestLogHasUnpricedUsage ? t("未定价") : formatCost(requestLogTotalCost)}
            </span>
          </span>
          {/* The URL holds the applied filter; the form may have unapplied edits. */}
          <RequestLogExport
            source={source}
            timeZone={timeZone || getSystemTimeZone()}
            filter={initialFilter}
            projectName={(id) => {
              const project = projects.find((item) => item.id === id);
              return project ? project.alias ?? project.shortName : id;
            }}
            disabled={requestLogTotal === 0}
          />
        </div>
      </div>

      {/* Filter row */}
      <div className="border-b border-border bg-card px-6 py-3 flex flex-wrap items-center gap-2 text-xs">
        <label className="flex items-center gap-1.5">
          <span className="text-muted-foreground">{t("项目：")}</span>
          <select
            value={projectId}
            onChange={(e) => setProjectId(e.target.value)}
            className="bg-background border border-border rounded px-2 py-1 text-foreground min-w-[12rem] max-w-[20rem]"
          >
            <option value="">{t("全部")}</option>
            {/* A project whose sessions are all deleted is no longer listed. */}
            {projectId && !projects.some((p) => p.id === projectId) && (
              <option value={projectId}>{truncatePath(projectId)}</option>
            )}
            {projects.map((p) => (
              <option key={p.id} value={p.id}>
                {p.alias ?? p.shortName}
              </option>
            ))}
          </select>
        </label>
        <label className="flex items-center gap-1.5">
          <span className="text-muted-foreground">{t("模型：")}</span>
          <select
            value={modelFilter}
            onChange={(e) => setModelFilter(e.target.value)}
            className="bg-background border border-border rounded px-2 py-1 text-foreground"
          >
            <option value="">{t("全部")}</option>
            {modelOptions.map((m) => (
              <option key={m} value={m}>
                {m}
              </option>
            ))}
          </select>
        </label>
        <label className="flex items-center gap-1.5">
          <span className="text-muted-foreground">{t("源文件：")}</span>
          <select
            value={sourceFile}
            onChange={(e) => setSourceFile(parseSourceFileFilter(e.target.value))}
            className="bg-background border border-border rounded px-2 py-1 text-foreground"
          >
            <option value="">{t("全部")}</option>
            <option value="existing">{t("仍存在")}</option>
            <option value="deleted">{t("已删除")}</option>
          </select>
        </label>
        <label className="flex items-center gap-1.5">
          <span className="text-muted-foreground">{t("起：")}</span>
          <input
            type="date"
            value={startDate}
            onChange={(e) => setStartDate(e.target.value)}
            className="bg-background border border-border rounded px-2 py-1 text-foreground"
          />
        </label>
        <label className="flex items-center gap-1.5">
          <span className="text-muted-foreground">{t("止：")}</span>
          <input
            type="date"
            value={endDate}
            onChange={(e) => setEndDate(e.target.value)}
            className="bg-background border border-border rounded px-2 py-1 text-foreground"
          />
        </label>
        <button
          onClick={applyFilters}
          className="px-3 py-1 rounded bg-primary text-primary-foreground hover:bg-primary/90 transition-colors"
        >
          {t("应用")}</button>
        <button
          onClick={resetFilters}
          className="px-3 py-1 rounded border border-border hover:bg-accent transition-colors flex items-center gap-1"
        >
          <X className="w-3 h-3" /> {t("重置")}</button>
      </div>

      {requestLogError && (
        <div role="alert" className="flex items-center gap-3 border-b border-border px-6 py-2 text-xs text-destructive">
          <span>{t("第 {{page}} 页加载失败：{{message}}", { page: (requestLogFilter.page ?? 0) + 1, message: requestLogError })}</span>
          <button onClick={() => void loadRequestLog()} className="shrink-0 underline">{t("重试")}</button>
        </div>
      )}

      <div className="min-h-0 flex-1 overflow-x-auto">
      <div className="flex h-full min-w-[1100px] flex-col">
      {/* Table header */}
      <div className="grid grid-cols-[10rem_1fr_10rem_8rem_5rem_5rem_5rem_5rem_4.5rem_5rem] gap-2 px-6 py-2 text-[11px] font-medium text-muted-foreground bg-muted/40 border-b border-border sticky top-0 z-10">
        <span>{t("时间")}</span>
        <span>{t("项目")}</span>
        <span>{t("模型")}</span>
        <span>{t("会话")}</span>
        <span className="text-right">input</span>
        <span className="text-right">{t("cache 读")}</span>
        <span className="text-right">{t("cache 写")}</span>
        <span className="text-right">output</span>
        <span className="text-right">{t("耗时")}</span>
        <span className="text-right">{t("花费")}</span>
      </div>

      {/* Virtual list body */}
      <div ref={scrollRef} className="flex-1 overflow-auto bg-background">
        {requestLog.length === 0 && !requestLogLoading && !requestLogError ? (
          <div className="p-8 text-center text-sm text-muted-foreground">
            {projectId || modelFilter || sourceFile || startDate || endDate
              ? t("当前筛选下没有匹配的请求。")
              : t("暂无请求记录。")}
          </div>
        ) : (
          <div
            style={{
              height: virtualizer.getTotalSize(),
              position: "relative",
              width: "100%",
            }}
          >
            {virtualizer.getVirtualItems().map((virtualItem) => {
              const record = requestLog[virtualItem.index];
              return (
                <button
                  key={virtualItem.key}
                  onClick={() => handleRowClick(record)}
                  // Not `disabled`: the tooltip with the reason must still show.
                  aria-disabled={!canOpenRequest(record)}
                  className={`grid grid-cols-[10rem_1fr_10rem_8rem_5rem_5rem_5rem_5rem_4.5rem_5rem] gap-2 items-center text-xs transition-colors border-b border-border/50 w-full text-left ${canOpenRequest(record) ? "hover:bg-accent/40 cursor-pointer" : "cursor-default"}`}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    right: 0,
                    height: virtualItem.size,
                    transform: `translateY(${virtualItem.start}px)`,
                    paddingLeft: "1.5rem",
                    paddingRight: "1.5rem",
                  }}
                  title={`${record.sourceDeleted ? `${t("会话文件已删除，无法打开。用量来自本机保留的用量记录。")}\n` : ""}${record.filePath}\n${record.timestamp}`}
                >
                  <span className="text-muted-foreground font-mono">
                    {record.timestamp ? formatShortDateTime(record.timestamp, timeZone) : "—"}
                  </span>
                  <span className="truncate text-foreground">
                    {projectDisplay(projects, record.projectId)}
                  </span>
                  <span className="font-mono text-[10.5px] truncate text-foreground/80">
                    {record.model}
                  </span>
                  <span className="font-mono text-[10.5px] truncate text-muted-foreground">
                    {record.sessionId.slice(0, 8)}
                    {record.sourceDeleted && (
                      <span className="ml-1 rounded bg-muted px-1 font-sans text-[10px]">{t("已删除")}</span>
                    )}
                  </span>
                  <span className="text-right font-mono text-foreground">
                    {formatTokens(record.inputTokens)}
                  </span>
                  <span className="text-right font-mono text-teal-500">
                    {record.cacheReadTokens > 0 ? formatTokens(record.cacheReadTokens) : "—"}
                  </span>
                  <span className="text-right font-mono text-purple-500">
                    {record.cacheCreationTokens > 0 ? formatTokens(record.cacheCreationTokens) : "—"}
                  </span>
                  <span className="text-right font-mono text-warning">
                    {formatTokens(record.outputTokens)}
                  </span>
                  <span className="text-right font-mono text-muted-foreground flex items-center justify-end gap-0.5">
                    {record.durationMs !== null && <Clock className="w-2.5 h-2.5 opacity-50" />}
                    {formatDuration(record.durationMs)}
                  </span>
                  <span className="text-right font-mono text-success flex items-center justify-end gap-1">
                    {record.isPriced ? formatCost(record.costUsd) : t("未定价")}
                    {canOpenRequest(record) && <ExternalLink className="w-2.5 h-2.5 opacity-40" />}
                  </span>
                </button>
              );
            })}
          </div>
        )}
      </div>
      </div>
      </div>
      <div className="flex flex-wrap items-center gap-3 border-t border-border bg-card px-6 py-3 text-xs">
        <span className="text-muted-foreground">
          {t("显示第 {{start}}–{{end}} 条，共 {{total}} 条", { start: rangeStart.toLocaleString(), end: rangeEnd.toLocaleString(), total: requestLogTotal.toLocaleString() })}
        </span>
        {requestLogLoading && (
          <span role="status" className="flex items-center gap-1 text-muted-foreground">
            <Loader2 className="h-3 w-3 animate-spin" />
            {t("正在加载第 {{page}} 页…", { page: (requestLogFilter.page ?? 0) + 1 })}
          </span>
        )}
        <div className="ml-auto flex items-center gap-3">
          <button
            disabled={requestLogLoading || requestLogPage === 0}
            onClick={() => void loadRequestLog({ page: requestLogPage - 1 })}
            className="rounded border border-border px-3 py-1 hover:bg-accent disabled:cursor-not-allowed disabled:opacity-40"
          >{t("上一页")}</button>
          <span>{t("第 {{page}} / {{pages}} 页", { page: requestLogPage + 1, pages: Math.max(1, Math.ceil(requestLogTotal / requestLogPageSize)) })}</span>
          <button
            disabled={requestLogLoading || !requestLogHasMore}
            onClick={() => void loadRequestLog({ page: requestLogPage + 1 })}
            className="rounded border border-border px-3 py-1 hover:bg-accent disabled:cursor-not-allowed disabled:opacity-40"
          >{t("下一页")}</button>
        </div>
      </div>
    </div>
  );
}

function projectDisplay(
  projects: { id: string; shortName: string; alias: string | null }[],
  projectId: string,
): string {
  const found = projects.find((p) => p.id === projectId);
  if (found) return found.alias ?? found.shortName;
  return truncatePath(projectId);
}
