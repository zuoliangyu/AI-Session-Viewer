import { t, getDateLocale } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { SessionCard, type SessionAction } from "./SessionCard";
import { useEffect, useMemo, useRef, useState } from "react";
import { useParams, useNavigate } from "react-router-dom";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useAppStore } from "../../stores/appStore";
import {
  Archive,
  MessageSquare,
  Check,
  Clock,
  GitBranch,
  Play,
  Trash2,
  Loader2,
  Tag,
  Copy,
  CopyPlus,
  Star,
  AlertTriangle,
  Download,
  CheckSquare,
  X,
  Wrench,
  FileOutput,
} from "lucide-react";
import { formatDistanceToNow } from "date-fns";

import { api } from "../../services/api";
import { SessionMetaEditor } from "./SessionMetaEditor";
import { CloneToProviderDialog } from "./CloneToProviderDialog";
import { RepairThinkingDialog } from "./RepairThinkingDialog";
import { HandoffContextDialog } from "./HandoffContextDialog";
import { ExportFormatMenu } from "./ExportFormatMenu";
import { ScanProgressView } from "../common/ScanProgressView";
import { ProjectSkillsPanel } from "../skills/ProjectSkillsPanel";
import { saveExport, saveExportMany } from "../../services/exportHelpers";
import type { ExportContent, ExportFormat, SessionIndexEntry } from "../../types";
import { errorText } from "../../utils/errors";
import { formatDateOnly, formatDateTime } from "../../utils/dateTime";
import { getResumeCommand } from "../../utils/resumeCommand";
import { isRemoteNodeActive } from "../../services/nodeConfig";
import { copyTextToClipboard } from "../message/utils";
import { EmptyState, ErrorState } from "../common/StateViews";
import { useShallow } from "zustand/react/shallow";
import { PageHeader } from "../common/PageHeader";
import { EscapeToClose } from "../common/EscapeToClose";
import { isAntigravityFtsSession, isAntigravityIdeSession, sessionSupportsDelete, sessionSupportsResume, sourceDeletesPermanently, sourceSupportsDelete } from "../layout/sourceOptions";
import { antigravityGeminiDir } from "../../utils/sources";
import { useKeyedCopyFeedback } from "../../hooks/useCopyFeedback";

declare const __IS_TAURI__: boolean;
// Remote-node mode routes the API to a web server, where resume_session is a
// no-op, so only a local desktop session can open a terminal.
const USE_TAURI_TRANSPORT = __IS_TAURI__ && !isRemoteNodeActive();

function sessionFilenameBase(s: SessionIndexEntry): string {
  return s.alias || s.threadName || s.firstPrompt || s.sessionId;
}

export function SessionsPage() {
  const { t } = useTranslation();
  const { projectId: rawProjectId } = useParams<{ projectId: string }>();
  const projectId = rawProjectId || "";
  const navigate = useNavigate();
  const {
    source,
    sessions,
    invalidSessions,
    sessionsLoading,
    sessionsError,
    selectProject,
    deleteSession,
    projects,
    allTags,
    tagFilter,
    setTagFilter,
    addBookmark,
    removeBookmark,
    isBookmarked,
    bookmarks,
    timeZone,
  } = useAppStore(
    useShallow((state) => ({ source: state.source, sessions: state.sessions, invalidSessions: state.invalidSessions, sessionsLoading: state.sessionsLoading, sessionsError: state.sessionsError, selectProject: state.selectProject, deleteSession: state.deleteSession, projects: state.projects, allTags: state.allTags, tagFilter: state.tagFilter, setTagFilter: state.setTagFilter, addBookmark: state.addBookmark, removeBookmark: state.removeBookmark, isBookmarked: state.isBookmarked, bookmarks: state.bookmarks, timeZone: state.timeZone })),
  );

  const project = projects.find((p) => p.id === projectId);
  // Recycle-bin deletes (empty-session clean-up, corrupt-session page) are
  // not available for Antigravity.
  const canDelete = sourceSupportsDelete(source);
  // Per session: Antigravity only resumes / deletes conversations its CLI
  // created; IDE conversations show both actions disabled with a hint.
  const canResume = (session: { filePath: string }) => sessionSupportsResume(source, session.filePath);
  const canDeleteSession = (session: { filePath: string }) => sessionSupportsDelete(source, session.filePath);
  const isFtsSession = (session: { filePath: string; ftsRecovered?: boolean }) =>
    Boolean(session.ftsRecovered) || isAntigravityFtsSession(source, session.filePath);
  const isIdeSession = (session: { filePath: string; ftsRecovered?: boolean }) =>
    isAntigravityIdeSession(source, session.filePath) && !isFtsSession(session);
  const permanentDelete = sourceDeletesPermanently(source);
  const supportsBatchDelete = canDelete || permanentDelete;
  const [deleteTarget, setDeleteTarget] = useState<string | null>(null);
  const [deleteTargetSessionId, setDeleteTargetSessionId] = useState<string | null>(null);
  const [deleteError, setDeleteError] = useState<string | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [editingSession, setEditingSession] = useState<string | null>(null);
  const [cloningSession, setCloningSession] = useState<SessionIndexEntry | null>(null);
  const [repairingSession, setRepairingSession] = useState<SessionIndexEntry | null>(null);
  const [handoffSession, setHandoffSession] = useState<SessionIndexEntry | null>(null);

  const [showCleanDialog, setShowCleanDialog] = useState(false);
  const [cleanSelected, setCleanSelected] = useState<Set<string>>(new Set());
  const [cleanFailures, setCleanFailures] = useState<{ filePath: string; name: string; reason: string }[]>([]);
  const [cleaning, setCleaning] = useState(false);
  const [archivedOnly, setArchivedOnly] = useState(false);

  // 多选模式（批量导出 / 批量删除）
  const [selectMode, setSelectMode] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(new Set()); // by filePath
  const [batchBusy, setBatchBusy] = useState(false);
  const [batchDeleteOpen, setBatchDeleteOpen] = useState(false);
  const [batchDeleteError, setBatchDeleteError] = useState<string | null>(null);
  // 单会话导出格式浮层
  const [exportMenu, setExportMenu] = useState<{ session: SessionIndexEntry; rect: DOMRect } | null>(null);
  // 批量导出格式浮层
  const [batchExportRect, setBatchExportRect] = useState<DOMRect | null>(null);
  const [exportError, setExportError] = useState<string | null>(null);

  const toggleSelected = (filePath: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(filePath)) next.delete(filePath);
      else next.add(filePath);
      return next;
    });
  };

  const exitSelectMode = () => {
    setSelectMode(false);
    setSelected(new Set());
  };

  // invalidSessions 由 store 在 selectProject 时从同一次 getSessions 响应拆分而来 ——
  // 不再单独 RPC 拉取，避免冷缓存下两个调用各自启动一次完整扫描。
  // 兼容老 API：status 缺失视为 empty（getInvalidSessions 旧版只返回空会话）。
  const emptySessions = invalidSessions.filter(
    (s) => (s.status ?? "empty") === "empty",
  );
  const corruptSessions = invalidSessions.filter((s) => s.status === "corrupt");

  useEffect(() => {
    setArchivedOnly(false);
    if (projectId) {
      selectProject(projectId);
    }
  }, [projectId, source]);

  const handleDelete = async () => {
    if (!deleteTarget) return;
    setDeleting(true);
    setDeleteError(null);
    try {
      await deleteSession(deleteTarget, deleteTargetSessionId || undefined);
      setDeleteTarget(null);
      setDeleteTargetSessionId(null);
    } catch (err) {
      console.error("Failed to delete session:", err);
      setDeleteError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeleting(false);
    }
  };

  const { copiedKey: copiedId, markCopied: markIdCopied } = useKeyedCopyFeedback<string>(2000);

  const handleCopyCommand = async (e: React.MouseEvent, sessionId: string, filePath?: string) => {
    e.preventDefault();
    e.stopPropagation();
    const command = getResumeCommand(source, sessionId, filePath);
    if (!(await copyTextToClipboard(command))) {
      setResumeError(t("复制失败，请手动复制：{{v0}}", { v0: command }));
      setTimeout(() => setResumeError(null), 5000);
      return;
    }
    markIdCopied(sessionId);
  };

  const { terminalShell } = useAppStore(
    useShallow((state) => ({ terminalShell: state.terminalShell })),
  );

  const [resumeError, setResumeError] = useState<string | null>(null);

  const handleResume = async (
    e: React.MouseEvent,
    sessionId: string,
    projectPath: string | null,
    filePath?: string
  ) => {
    e.stopPropagation();
    setResumeError(null);
    if (USE_TAURI_TRANSPORT) {
      if (!projectPath) {
        setResumeError(t("找不到会话所在的项目目录，无法在终端中恢复"));
        setTimeout(() => setResumeError(null), 5000);
        return;
      }
      try {
        await api.resumeSession(source, sessionId, projectPath, filePath, terminalShell);
      } catch (err) {
        const msg = typeof err === "string" ? err : String(err);
        setResumeError(msg);
        setTimeout(() => setResumeError(null), 5000);
      }
    } else {
      await handleCopyCommand(e, sessionId, filePath);
    }
  };

  const sessionActions = (session: SessionIndexEntry): SessionAction[] => {
    const { sessionId, filePath } = session;
    const starred = isBookmarked(sessionId);
    const copied = copiedId === sessionId;
    const actions: SessionAction[] = [
      {
        label: starred ? t("取消收藏") : t("收藏会话"), icon: Star, quick: true, pressed: starred,
        run: () => {
          if (starred) {
            const bookmark = bookmarks.find((item) => item.sessionId === sessionId && item.messageId === null);
            if (bookmark) removeBookmark(bookmark.id);
          } else {
            addBookmark({
              source, projectId, sessionId, filePath, messageId: null, preview: "",
              sessionTitle: sessionFilenameBase(session), projectName: project?.shortName || projectId,
            });
          }
        },
      },
      { label: t("编辑标签和别名"), icon: Tag, quick: true, run: () => setEditingSession(sessionId) },
      {
        label: t("导出会话"), icon: Download, quick: true,
        run: (event) => setExportMenu({ session, rect: event.currentTarget.getBoundingClientRect() }),
      },
      {
        label: t("提取交接上下文"),
        title: t("只读提取纯净脱敏上下文、产物文档与交接提炼提示词"),
        icon: FileOutput,
        run: () => setHandoffSession(session),
      },
    ];
    if (canResume(session)) {
      // Codex refuses to resume an archived thread until it is unarchived.
      const blocked = session.archived
        ? t("已归档的 Codex 会话需先执行 codex unarchive {{id}} 取消归档，才能续聊", { id: sessionId })
        : null;
      const hint = source === "antigravity" && antigravityGeminiDir(filePath)
        ? "\n" + t("cc-switch API Key 供应商的会话：续聊前需在终端环境中设置该供应商的 GEMINI_API_KEY") : "";
      if (USE_TAURI_TRANSPORT) actions.push({
        label: t("终端续聊"), title: blocked ?? t("在终端中恢复此会话") + hint, icon: Play, quick: true,
        run: blocked ? undefined : (event) => handleResume(event, sessionId, session.projectPath || session.cwd || project?.displayPath || null, filePath),
      });
      actions.push({
        label: copied ? t("已复制") : t("复制命令"), title: blocked ?? t("复制恢复命令") + hint,
        icon: copied ? Check : Copy, quick: !USE_TAURI_TRANSPORT,
        run: blocked ? undefined : (event) => handleCopyCommand(event, sessionId, filePath),
      });
    }
    if (source === "codex") actions.push({
      label: t("克隆到其他 Provider"), title: t("克隆到其他 Provider（非破坏式）"),
      icon: CopyPlus, run: () => setCloningSession(session),
    });
    if (source === "claude") actions.push({
      label: t("修复 thinking 块"), title: t("切换供应商后续聊报 thinking 相关 400 错误时使用"),
      icon: Wrench, run: () => setRepairingSession(session),
    });
    if (isIdeSession(session)) actions.push(
      { label: t("IDE 会话，无法终端续聊"), icon: Play, title: t("这是 Antigravity IDE 创建的会话，agy CLI 无法续聊，请在 Antigravity IDE 中打开") },
      { label: t("IDE 会话，请在 IDE 中删除"), icon: Trash2, title: t("这是 Antigravity IDE 创建的会话，只能在 Antigravity IDE 中删除") },
    );
    if (isFtsSession(session) && !canResume(session)) actions.push(
      { label: t("FTS 索引恢复，只读会话"), icon: AlertTriangle, title: t("原始转录文件缺失或损坏，当前内容从 conversation_summaries.db 只读恢复，无法续聊或删除") },
    );
    if (canDeleteSession(session)) actions.push({
      label: t("删除会话"), icon: Trash2, destructive: true,
      run: () => {
        setDeleteTarget(filePath);
        setDeleteTargetSessionId(sessionId);
        setDeleteError(null);
      },
    });
    return actions;
  };

  const toggleTagFilter = (tag: string) => {
    if (tagFilter.includes(tag)) {
      setTagFilter(tagFilter.filter((t) => t !== tag));
    } else {
      setTagFilter([...tagFilter, tag]);
    }
  };

  // Filter sessions by tags and archive state. The archive filter only applies
  // while there is something archived, or its button would vanish while active.
  const archivedCount = sessions.filter((s) => s.archived).length;
  const showArchivedOnly = archivedOnly && archivedCount > 0;
  const filteredSessions = useMemo(
    () =>
      tagFilter.length > 0 || showArchivedOnly
        ? sessions.filter(
            (s) => (!showArchivedOnly || s.archived) && tagFilter.every((tag) => s.tags?.includes(tag)),
          )
        : sessions,
    [sessions, tagFilter, showArchivedOnly],
  );

  // 预计算每个会话的日期文案：date-fns 较重，几百行 × 每行两次会在切换选择
  // 模式（整列表重渲染）时造成明显卡顿。按 sessions 缓存，仅在会话列表变化时重算。
  const dateMap = useMemo(() => {
    const m = new Map<string, { rel: string | null; created: string | null }>();
    for (const s of sessions) {
      m.set(s.sessionId, {
        rel: s.modified
          ? formatDistanceToNow(new Date(s.modified), { addSuffix: true, locale: getDateLocale() })
          : null,
        created: s.created
          ? formatDateTime(s.created, timeZone, "minute")
          : null,
      });
    }
    return m;
  }, [sessions, timeZone, t]);

  const editSession = editingSession
    ? sessions.find((s) => s.sessionId === editingSession)
    : null;

  const selectedSessions = filteredSessions.filter((s) => selected.has(s.filePath));

  // 列表虚拟化：只渲染可见行，几百/上千会话也能秒切、流畅滚动。卡片变高，用
  // measureElement 动态测量。滚动容器是下方 flex-1 区域。
  const scrollRef = useRef<HTMLDivElement>(null);
  const [sessionView, setSessionView] = useState(() => localStorage.getItem("sessionLayout") === "list" ? "list" : "grid");
  const [cols, setCols] = useState(3);
  useEffect(() => {
    const container = scrollRef.current;
    if (!container) return;
    const update = () => setCols(sessionView === "list" ? 1 : Math.min(4, Math.max(1, Math.floor((container.clientWidth - 48) / 280))));
    update();
    const observer = new ResizeObserver(update);
    observer.observe(container);
    return () => observer.disconnect();
  }, [sessionView]);
  const sessionRows = useMemo(() => {
    const rows: SessionIndexEntry[][] = [];
    for (let i = 0; i < filteredSessions.length; i += cols) rows.push(filteredSessions.slice(i, i + cols));
    return rows;
  }, [filteredSessions, cols]);
  const rowVirtualizer = useVirtualizer({
    count: sessionRows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => sessionView === "grid" ? 132 : 112,
    overscan: 8,
  });

  // 单会话导出
  const handleExportSingle = async (s: SessionIndexEntry, fmt: ExportFormat, scope: ExportContent) => {
    setExportError(null);
    try {
      const content = await api.exportSession(source, s.filePath, fmt, scope);
      await saveExport(content, sessionFilenameBase(s), fmt);
    } catch (err) {
      setExportError(typeof err === "string" ? err : String(err));
      setTimeout(() => setExportError(null), 5000);
    }
  };

  // 批量导出：逐个取内容再一次性保存到目录（Tauri）或逐个下载（Web）
  const handleBatchExport = async (fmt: ExportFormat, scope: ExportContent) => {
    if (selectedSessions.length === 0) return;
    setBatchBusy(true);
    setExportError(null);
    try {
      const items = [];
      for (const s of selectedSessions) {
        const content = await api.exportSession(source, s.filePath, fmt, scope);
        items.push({ content, filenameBase: sessionFilenameBase(s) });
      }
      await saveExportMany(items, fmt);
    } catch (err) {
      setExportError(typeof err === "string" ? err : String(err));
      setTimeout(() => setExportError(null), 5000);
    } finally {
      setBatchBusy(false);
    }
  };

  // 批量删除（移入回收站，可还原；Antigravity 经 agy 永久删除，跳过 IDE 会话）
  const deletableSelected = selectedSessions.filter(canDeleteSession);
  const handleBatchDelete = async () => {
    if (deletableSelected.length === 0) return;
    setBatchBusy(true);
    setBatchDeleteError(null);
    try {
      let firstError: unknown = null;
      if (permanentDelete) {
        // One `agy conversations clean` at a time: concurrent runs would
        // race on agy's own conversation index.
        for (const s of deletableSelected) {
          try {
            await deleteSession(s.filePath, s.sessionId);
          } catch (err) {
            firstError ??= err;
          }
        }
      } else {
        const results = await Promise.allSettled(
          deletableSelected.map((s) => deleteSession(s.filePath, s.sessionId)),
        );
        const failed = results.find((result) => result.status === "rejected");
        if (failed?.status === "rejected") firstError = failed.reason;
      }
      if (firstError) throw firstError;
      exitSelectMode();
      setBatchDeleteOpen(false);
    } catch (err) {
      console.error("Failed to batch delete sessions:", err);
      setBatchDeleteError(err instanceof Error ? err.message : String(err));
    } finally {
      setBatchBusy(false);
    }
  };

  // 清理空会话：后端逐个重新读取，确认为空才移入回收站。
  const handleClean = async () => {
    const targets = emptySessions.filter((s) => cleanSelected.has(s.filePath));
    if (targets.length === 0) return;
    setCleaning(true);
    setCleanFailures([]);
    try {
      const results = await Promise.allSettled(
        targets.map((s) => deleteSession(s.filePath, s.sessionId, true)),
      );
      const failures = results.flatMap((result, index) =>
        result.status === "rejected"
          ? [{
              filePath: targets[index].filePath,
              name: sessionFilenameBase(targets[index]),
              reason: errorText(result.reason),
            }]
          : [],
      );
      // selectProject 会重读全分类并自动重填 sessions + invalidSessions
      await selectProject(projectId);
      setCleanFailures(failures);
      setCleanSelected(new Set());
      if (failures.length === 0) setShowCleanDialog(false);
    } finally {
      setCleaning(false);
    }
  };

  return (
    <div className="flex flex-col h-full">
      <div className="workspace-list-header">
      {/* Header */}
      <PageHeader
        breadcrumbs={[
          projectId.startsWith("<codex-direct>/")
            ? { label: t("Codex 直连对话"), to: "/direct-chat" }
            : { label: t("所有项目"), to: "/projects" },
          { label: project?.shortName || projectId },
        ]}
        title={project?.shortName || projectId}
        description={project?.displayPath}
        actions={<>
          <select aria-label={t("会话显示方式")} className="toolbar-button" value={sessionView} onChange={(event) => { setSessionView(event.target.value); localStorage.setItem("sessionLayout", event.target.value); }}><option value="grid">{t("网格")}</option><option value="list">{t("列表")}</option></select>
          {archivedCount > 0 && (
            <button
              type="button"
              aria-pressed={showArchivedOnly}
              onClick={() => setArchivedOnly(!showArchivedOnly)}
              title={t("只看已归档的会话")}
              className={`toolbar-button ${showArchivedOnly ? "border-primary text-primary" : ""}`}
            >
              <Archive className="w-3.5 h-3.5" />
              {t("已归档")} ({archivedCount})
            </button>
          )}
          {canDelete && emptySessions.length > 0 && (
            <button
              onClick={() => {
                setCleanSelected(new Set(emptySessions.map((s) => s.filePath)));
                setCleanFailures([]);
                setShowCleanDialog(true);
              }}
              className="toolbar-button hover:text-destructive"
            >
              <Trash2 className="w-3.5 h-3.5" />
              {t("清理空会话 (")}{emptySessions.length})
            </button>
          )}
          {sessions.length > 0 && (
            selectMode ? (
              <button
                onClick={exitSelectMode}
                className="toolbar-button"
              >
                <X className="w-3.5 h-3.5" />
                {t("退出选择")}</button>
            ) : (
              <button
                onClick={() => setSelectMode(true)}
                className="toolbar-button"
              >
                <CheckSquare className="w-3.5 h-3.5" />
                {t("选择")}</button>
            )
          )}
        </>}
      />

      {/* 损坏会话提示：has_messages 但 JSONL 中部解析失败，正常列表会过滤掉，
          但仍可在 /cleanup 里查看残存内容或清理。 */}
      {corruptSessions.length > 0 && (
        <div className="mb-4 px-4 py-3 rounded-lg border border-warning/30 bg-warning/10 text-sm text-warning flex items-center justify-between gap-3 flex-wrap">
          <span className="flex items-center gap-2 min-w-0">
            <AlertTriangle className="w-4 h-4 shrink-0" />
            <span className="truncate">
              {t("本项目有{{v0}} 个会话因文件损坏被隐藏，未出现在下方列表中。", { v0: corruptSessions.length })}</span>
          </span>
          {canDelete && (
          <button
            onClick={() => navigate("/cleanup")}
            className="text-xs underline hover:text-warning transition-colors shrink-0"
          >
            {t("查看并清理 →")}</button>
          )}
        </div>
      )}

      {/* Tag filter bar */}
      {allTags.length > 0 && (
        <details className="workspace-filter"><summary>{t("标签筛选")}{tagFilter.length > 0 ? t(" · 已选 ") + tagFilter.length : ""}</summary>
        <div className="flex flex-wrap items-center gap-2">
          <Tag className="w-3.5 h-3.5 text-muted-foreground shrink-0" />
          {allTags.map((tag) => (
            <button
              key={tag}
              onClick={() => toggleTagFilter(tag)}
              className={`px-2.5 py-1 text-xs rounded-full border transition-colors ${
                tagFilter.includes(tag)
                  ? "bg-primary text-primary-foreground border-primary"
                  : "bg-muted/50 text-muted-foreground border-border hover:border-primary/50"
              }`}
            >
              {tag}
            </button>
          ))}
          {tagFilter.length > 0 && (
            <button
              onClick={() => setTagFilter([])}
              className="px-2 py-1 text-xs text-muted-foreground hover:text-foreground transition-colors"
            >
              {t("清除筛选")}</button>
          )}
        </div></details>
      )}

      {/* Resume error toast */}
      {resumeError && (
        <div className="mb-3 px-4 py-2 bg-destructive/10 border border-destructive/30 rounded-lg text-sm text-destructive">
          {resumeError}
        </div>
      )}

      {/* Claude 项目 / 全局 Skills（折叠，展开时才扫描；项目级 skills 是 Claude Code 的功能） */}
      {source === "claude" && (
        <ProjectSkillsPanel
          projectPath={project && !project.isVirtual ? project.displayPath : null}
        />
      )}

      </div>

      {/* Sessions list（虚拟化滚动容器） */}
      <div ref={scrollRef} className="workspace-list-body">
      {sessionsLoading ? (
        <ScanProgressView label={t("加载会话列表")} />
      ) : sessionsError && sessions.length === 0 ? (
        <ErrorState
          title={t("会话列表加载失败")}
          message={sessionsError}
          onRetry={() => selectProject(projectId)}
        />
      ) : filteredSessions.length === 0 ? (
        <EmptyState
          title={tagFilter.length > 0 || showArchivedOnly ? t("没有匹配筛选条件的会话。") : t("此项目没有会话记录。")}
        />
      ) : (
        <div style={{ height: rowVirtualizer.getTotalSize(), position: "relative", width: "100%" }}>
          {rowVirtualizer.getVirtualItems().map((virtualRow) => {
            return (
            <div
              key={virtualRow.index}
              className="focus-within:z-30"
              data-index={virtualRow.index}
              ref={rowVirtualizer.measureElement}
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                width: "100%",
                transform: `translateY(${virtualRow.start}px)`,
                paddingBottom: "0.75rem",
              }}
            >
            <div className={"grid gap-3 " + (sessionView === "grid" ? "session-card-grid" : "")} style={{ gridTemplateColumns: "repeat(" + cols + ", minmax(0, 1fr))" }}>
            {sessionRows[virtualRow.index].map((session) => (
            <SessionCard
              key={session.filePath}
              title={sessionFilenameBase(session) || t("（无标题）")}
              selecting={selectMode}
              selected={selected.has(session.filePath)}
              actions={selectMode ? [] : sessionActions(session)}
              onOpen={() => {
                if (selectMode) toggleSelected(session.filePath);
                else navigate(`/projects/${encodeURIComponent(projectId)}/session/${encodeURIComponent(session.filePath)}`);
              }}
            >
              <div className="session-card-content flex h-full items-start gap-3">
                <input
                  type="checkbox"
                  aria-label={sessionFilenameBase(session)}
                  checked={selected.has(session.filePath)}
                  onChange={() => toggleSelected(session.filePath)}
                  onClick={(e) => e.stopPropagation()}
                  className={`relative accent-primary w-4 h-4 shrink-0 ${selectMode ? "" : "hidden"}`}
                />
                <div className="flex h-full min-w-0 flex-1 flex-col">
                  {/* Tags */}
                  {session.tags && session.tags.length > 0 && (
                    <div className="mb-1.5 flex flex-wrap items-center gap-1.5">
                      {session.tags.map((tag) => (
                        <span
                          key={tag}
                          className="inline-block px-2 py-0.5 text-xs rounded-full bg-primary/15 text-primary"
                        >
                          {tag}
                        </span>
                      ))}
                    </div>
                  )}
                  {/* Title: alias > Codex thread title > firstPrompt */}
                  <p className="text-sm font-medium text-foreground line-clamp-2">
                    {session.alias || session.threadName || session.firstPrompt || t("（无标题）")}
                  </p>
                  {/* Show original firstPrompt as subtitle when a generated
                      title (alias or Codex thread name) replaced it */}
                  {(session.alias || session.threadName) &&
                    session.firstPrompt &&
                    session.firstPrompt !== (session.alias || session.threadName) && (
                      <p className="text-xs text-muted-foreground/60 mt-0.5 line-clamp-1">
                        {session.firstPrompt}
                      </p>
                    )}
                  <div className="session-metadata mt-auto flex items-center gap-x-3 gap-y-1 pt-2 text-xs text-muted-foreground">
                    {session.messageCount != null && (
                      <span className="flex items-center gap-1" title={session.messageCountPending ? t("正在后台统计消息数量") : undefined}>
                        <MessageSquare className="w-3 h-3" />
                        {!session.messageCountPending
                          ? <>{session.messageCount} {t("条消息")}</>
                          : session.messageCount > 0
                            ? t("{{count}}+ 条消息（统计中）", { count: session.messageCount })
                            : t("消息统计中")}</span>
                    )}
                    {session.archived && (
                      <span className="rounded bg-warning/15 px-1.5 py-0.5 text-warning" title={t("此会话已在 Codex 中归档")}>
                        {t("已归档")}
                      </span>
                    )}
                    {session.compressed && (
                      <span className="rounded bg-muted px-1.5 py-0.5" title={t("Codex 已把这个闲置会话压缩为 .jsonl.zst，查看、搜索和导出不受影响")}>
                        {t("已压缩")}
                      </span>
                    )}
                    {isFtsSession(session) && (
                      <span className="rounded bg-warning/15 px-1.5 py-0.5 text-warning" title={t("原始转录文件缺失或损坏，当前内容从 conversation_summaries.db 的 FTS 索引只读恢复")}>
                        {t("FTS 索引恢复")}
                      </span>
                    )}
                    <div className="session-secondary">
                    {session.gitBranch && (
                      <span className="flex items-center gap-1">
                        <GitBranch className="w-3 h-3" />
                        {session.gitBranch}
                      </span>
                    )}
                    {session.modified && (
                      <span className="flex items-center gap-1">
                        <Clock className="w-3 h-3" />
                        {dateMap.get(session.sessionId)?.rel}
                      </span>
                    )}
                    {session.created && (
                      <span className="session-created-date text-muted-foreground/60">
                        {t("创建于")}{dateMap.get(session.sessionId)?.created}
                      </span>
                    )}
                    {session.modelProvider && (
                      <span className="px-1.5 py-0.5 bg-muted rounded text-xs">
                        {session.modelProvider}
                      </span>
                    )}
                    </div>
                  </div>
                </div>
              </div>
            </SessionCard>
            ))}
            </div>
            </div>
            );
          })}
        </div>
      )}
      </div>

      {/* Delete confirmation dialog */}
      {deleteTarget && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50" role="dialog" aria-modal="true">
          <EscapeToClose onClose={() => { setDeleteTarget(null); setDeleteTargetSessionId(null); }} disabled={deleting} />
          <div className="bg-card border border-border rounded-lg p-6 max-w-sm w-full mx-4 shadow-lg">
            <h3 className="text-lg font-semibold mb-2">{t("确认删除")}</h3>
            <p className="text-sm text-muted-foreground mb-4">
              {permanentDelete
                ? t("确定要删除此会话吗？将通过 agy 永久删除，不进入回收站，无法恢复。")
                : t("确定要删除此会话吗？会话将移入回收站，可在回收站中恢复。")}</p>
            {deleteError && <p className="mb-4 text-sm text-destructive">{deleteError}</p>}
            <div className="flex justify-end gap-2">
              <button
                onClick={() => {
                  setDeleteTarget(null);
                  setDeleteTargetSessionId(null);
                  setDeleteError(null);
                }}
                disabled={deleting}
                className="px-4 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors"
              >
                {t("取消")}</button>
              <button
                onClick={handleDelete}
                disabled={deleting}
                className="px-4 py-2 text-sm rounded-md bg-destructive text-destructive-foreground hover:bg-destructive/90 transition-colors flex items-center gap-1.5"
              >
                {deleting && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
                {deleting ? t("删除中...") : t("删除")}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Meta editor modal */}
      {editingSession && editSession && (
        <SessionMetaEditor
          sessionId={editingSession}
          currentAlias={editSession.alias}
          currentTags={editSession.tags}
          onClose={() => setEditingSession(null)}
        />
      )}

      {/* Clone-to-provider modal (codex only) */}
      {cloningSession && (
        <CloneToProviderDialog
          session={cloningSession}
          onClose={() => setCloningSession(null)}
          onCloned={() => {
            void selectProject(projectId);
          }}
        />
      )}

      {/* Thinking-block repair (claude only) */}
      {repairingSession && (
        <RepairThinkingDialog
          source={source}
          filePath={repairingSession.filePath}
          title={sessionFilenameBase(repairingSession)}
          onClose={() => setRepairingSession(null)}
        />
      )}

      {/* Read-only handoff context extraction */}
      {handoffSession && (
        <HandoffContextDialog
          source={source}
          filePath={handoffSession.filePath}
          title={sessionFilenameBase(handoffSession)}
          onClose={() => setHandoffSession(null)}
        />
      )}

      {/* 清理空会话对话框 */}
      {showCleanDialog && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50" role="dialog" aria-modal="true">
          <EscapeToClose onClose={() => setShowCleanDialog(false)} disabled={cleaning} />
          <div className="bg-card border border-border rounded-lg p-6 max-w-md w-full mx-4 shadow-lg">
            <h3 className="text-lg font-semibold mb-1">{t("清理空会话")}</h3>
            <p className="text-sm text-muted-foreground mb-4">
              {t("以下会话没有消息记录，选择后点击删除。")}</p>
            {cleanFailures.length > 0 && (
              <div role="alert" className="mb-4 max-h-40 overflow-y-auto rounded-md border border-destructive/40 bg-destructive/10 p-3 text-xs text-destructive">
                <p className="mb-1 font-medium">{t("{{count}} 个会话未清理：", { count: cleanFailures.length })}</p>
                <ul className="space-y-1">
                  {cleanFailures.map((failure) => (
                    <li key={failure.filePath} className="break-words" title={failure.filePath}>
                      <span className="font-mono">{failure.name}</span>{" · "}{failure.reason}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <div className="space-y-1 max-h-60 overflow-y-auto mb-4">
              {emptySessions.map((s) => (
                <label
                  key={s.filePath}
                  className="flex items-center gap-2 px-2 py-1.5 rounded hover:bg-accent cursor-pointer"
                >
                  <input
                    type="checkbox"
                    checked={cleanSelected.has(s.filePath)}
                    onChange={(e) => {
                      const next = new Set(cleanSelected);
                      if (e.target.checked) next.add(s.filePath);
                      else next.delete(s.filePath);
                      setCleanSelected(next);
                    }}
                    className="rounded"
                  />
                  <span className="text-xs text-muted-foreground font-mono truncate flex-1">
                    {s.sessionId.slice(0, 8)}...
                  </span>
                  {s.modified && (
                    <span className="text-xs text-muted-foreground/60 shrink-0">
                      {formatDateOnly(s.modified, timeZone)}
                    </span>
                  )}
                </label>
              ))}
            </div>
            <div className="flex justify-between items-center">
              <button
                onClick={() => {
                  if (cleanSelected.size === emptySessions.length) {
                    setCleanSelected(new Set());
                  } else {
                    setCleanSelected(new Set(emptySessions.map((s) => s.filePath)));
                  }
                }}
                className="text-xs text-muted-foreground hover:text-foreground transition-colors"
              >
                {cleanSelected.size === emptySessions.length ? t("取消全选") : t("全选")}
              </button>
              <div className="flex gap-2">
                <button
                  onClick={() => {
                    setShowCleanDialog(false);
                    setCleanFailures([]);
                  }}
                  disabled={cleaning}
                  className="px-4 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors"
                >
                  {t("取消")}</button>
                <button
                  onClick={() => void handleClean()}
                  disabled={cleaning || cleanSelected.size === 0}
                  className="px-4 py-2 text-sm rounded-md bg-destructive text-destructive-foreground hover:bg-destructive/90 transition-colors"
                >
                  {cleaning ? t("删除中...") : t("删除已选 {{v0}} 个", { v0: cleanSelected.size })}
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 多选底部浮动操作条 */}
      {selectMode && (
        <div className="fixed bottom-4 left-1/2 -translate-x-1/2 z-40 flex items-center gap-3 bg-card border border-border rounded-xl shadow-lg px-4 py-2.5">
          <button
            onClick={() => {
              if (selectedSessions.length === filteredSessions.length) {
                setSelected(new Set());
              } else {
                setSelected(new Set(filteredSessions.map((s) => s.filePath)));
              }
            }}
            className="text-xs text-muted-foreground hover:text-foreground transition-colors"
          >
            {selectedSessions.length === filteredSessions.length ? t("取消全选") : t("全选")}
          </button>
          <span className="text-sm text-foreground">{t("已选")}{selectedSessions.length}</span>
          <button
            onClick={(e) => setBatchExportRect(e.currentTarget.getBoundingClientRect())}
            disabled={batchBusy || selectedSessions.length === 0}
            className="text-xs px-3 py-1.5 rounded-md border border-border text-foreground hover:bg-accent transition-colors flex items-center gap-1.5 disabled:opacity-50"
          >
            <Download className="w-3.5 h-3.5" />
            {t("导出")}</button>
          {supportsBatchDelete && (
          <button
            onClick={() => {
              setBatchDeleteError(null);
              setBatchDeleteOpen(true);
            }}
            disabled={batchBusy || deletableSelected.length === 0}
            className="text-xs px-3 py-1.5 rounded-md bg-destructive text-destructive-foreground hover:bg-destructive/90 transition-colors flex items-center gap-1.5 disabled:opacity-50"
          >
            {batchBusy ? <Loader2 className="w-3.5 h-3.5 animate-spin" /> : <Trash2 className="w-3.5 h-3.5" />}
            {t("删除选中")}</button>
          )}
          <button
            onClick={exitSelectMode}
            className="text-xs text-muted-foreground hover:text-foreground transition-colors"
          >
            {t("退出")}</button>
        </div>
      )}

      {/* 单会话导出格式浮层 */}
      {exportMenu && (
        <ExportFormatMenu
          anchorRect={exportMenu.rect}
          onClose={() => setExportMenu(null)}
          onPick={(fmt, scope) => handleExportSingle(exportMenu.session, fmt, scope)}
        />
      )}

      {/* 批量导出格式浮层 */}
      {batchExportRect && (
        <ExportFormatMenu
          anchorRect={batchExportRect}
          title={t("导出选中 {{v0}} 个", { v0: selectedSessions.length })}
          onClose={() => setBatchExportRect(null)}
          onPick={(fmt, scope) => handleBatchExport(fmt, scope)}
        />
      )}

      {/* 批量删除确认 */}
      {batchDeleteOpen && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50" role="dialog" aria-modal="true">
          <EscapeToClose onClose={() => setBatchDeleteOpen(false)} disabled={batchBusy} />
          <div className="bg-card border border-border rounded-lg p-6 max-w-sm w-full mx-4 shadow-lg">
            <h3 className="text-lg font-semibold mb-2">{t("批量删除会话")}</h3>
            <p className="text-sm text-muted-foreground mb-4">
              {permanentDelete
                ? t("将通过 agy 永久删除选中的 {{n}} 个 CLI 会话，不进入回收站，无法恢复。", { n: deletableSelected.length })
                : t("将删除选中的{{v0}} 个会话（移入回收站，可在回收站还原）。", { v0: deletableSelected.length })}
              {selectedSessions.length > deletableSelected.length &&
                t("另有 {{n}} 个 IDE 会话将被跳过，请在 Antigravity IDE 中删除。", { n: selectedSessions.length - deletableSelected.length })}</p>
            {batchDeleteError && <p className="mb-4 text-sm text-destructive">{batchDeleteError}</p>}
            <div className="flex justify-end gap-2">
              <button
                onClick={() => {
                  setBatchDeleteOpen(false);
                  setBatchDeleteError(null);
                }}
                disabled={batchBusy}
                className="px-4 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors"
              >
                {t("取消")}</button>
              <button
                onClick={handleBatchDelete}
                disabled={batchBusy}
                className="px-4 py-2 text-sm rounded-md bg-destructive text-destructive-foreground hover:bg-destructive/90 transition-colors flex items-center gap-1.5 disabled:opacity-50"
              >
                {batchBusy && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
                {batchBusy ? t("删除中...") : t("删除")}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 导出错误提示 */}
      {exportError && (
        <div className="fixed bottom-20 left-1/2 -translate-x-1/2 z-50 px-4 py-2 bg-destructive/10 border border-destructive/30 rounded-lg text-sm text-destructive shadow-lg max-w-md">
          {exportError}
        </div>
      )}
    </div>
  );
}
