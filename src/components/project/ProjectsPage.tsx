import { t, getDateLocale } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useAppStore } from "../../stores/appStore";
import type { ProjectEntry } from "../../types";
import {
  FolderGit2,
  Tag,
  CheckSquare,
  X,
  Trash2,
  Loader2,
  RefreshCw,
} from "lucide-react";
import { formatDistanceToNow } from "date-fns";

import { ProjectActionsMenu } from "./ProjectActionsMenu";
import { ProjectCard, RepositoryCard, WorktreeSummary } from "./ProjectCard";
import { CleanConfigOption, DeleteProjectDialog, projectDeleteScope } from "./DeleteProjectDialog";
import { ScanProgressView } from "../common/ScanProgressView";
import { collapseDirectBuckets, DIRECT_GROUP_ID } from "../../utils/directChat";
import { errorText } from "../../utils/errors";
import { useShallow } from "zustand/react/shallow";
import { EmptyState, ErrorState, RefreshErrorNotice } from "../common/StateViews";
import { PageHeader } from "../common/PageHeader";
import { EscapeToClose } from "../common/EscapeToClose";
import { TagLoadError } from "../common/TagLoadError";
import { sourceSupportsDelete, type SessionSource } from "../layout/sourceOptions";
import { useWorktreeGrouping } from "../../hooks/useWorktreeGrouping";
import {
  buildProjectRows,
  groupWorktrees,
  hasSelectedWorktree,
  projectName,
  repositoryName,
  toggleGroupSelection,
  type ProjectListItem,
  type WorktreeGroup,
} from "../../services/projectGroups";

/** Opened groups, kept while the user visits a project and comes back. */
let openedGroups: ReadonlySet<string> = new Set();

/** Empty project list hint per source (functions so the active language is used). */
const EMPTY_PROJECTS_TEXT: Record<SessionSource, () => string> = {
  claude: () => t("未找到任何 Claude 项目。请确认 ~/.claude/projects/ 目录存在。"),
  codex: () => t("未找到任何 Codex 项目。请确认 ~/.codex/sessions/ 目录存在。"),
  grok: () => t("未找到任何 Grok 项目。请确认 ~/.grok/sessions/ 目录存在。"),
  omp: () => t("未找到任何 Oh My Pi 项目。请确认 ~/.omp/agent/sessions/ 目录存在。"),
  gemini: () => t("未找到任何 Gemini CLI 项目。请确认 ~/.gemini/tmp/ 目录存在。"),
  antigravity: () => t("未找到任何 Antigravity 会话。请确认 ~/.gemini/antigravity/brain/ 或 ~/.gemini/antigravity-cli/brain/ 目录存在。"),
};

export function ProjectsPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const {
    source,
    projects,
    loadProjects,
    projectsLoading,
    projectsError,
    refreshInBackground,
    crossProjectTags,
    globalTagFilter,
    loadCrossProjectTags,
    setGlobalTagFilter,
    deleteProject,
    setProjectDeleteNotice,
    setProjectAlias,
  } = useAppStore(
    useShallow((state) => ({ source: state.source, projects: state.projects, loadProjects: state.loadProjects, projectsLoading: state.projectsLoading, projectsError: state.projectsError, refreshInBackground: state.refreshInBackground, crossProjectTags: state.crossProjectTags, globalTagFilter: state.globalTagFilter, loadCrossProjectTags: state.loadCrossProjectTags, setGlobalTagFilter: state.setGlobalTagFilter, deleteProject: state.deleteProject, setProjectDeleteNotice: state.setProjectDeleteNotice, setProjectAlias: state.setProjectAlias })),
  );

  // ⋯ 操作菜单状态
  const [actionsMenu, setActionsMenu] = useState<{
    project: ProjectEntry;
    anchorRect: DOMRect;
  } | null>(null);

  // 删除确认对话框状态
  const [deleteTarget, setDeleteTarget] = useState<ProjectEntry | null>(null);

  // 重命名（别名）对话框状态
  const [renameTarget, setRenameTarget] = useState<ProjectEntry | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [renameError, setRenameError] = useState<string | null>(null);
  const [renameLoading, setRenameLoading] = useState(false);

  // 多选批量删除
  const [selectMode, setSelectMode] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(new Set()); // by project id
  const [batchBusy, setBatchBusy] = useState(false);
  const [batchDeleteOpen, setBatchDeleteOpen] = useState(false);
  const [batchWithCcConfig, setBatchWithCcConfig] = useState(false);
  const [batchResult, setBatchResult] = useState<{ deleted: number; failures: { id: string; name: string; reason: string }[] } | null>(null);
  const [refreshing, setRefreshing] = useState(false);

  const handleRefresh = async () => {
    setRefreshing(true);
    try {
      await Promise.all([refreshInBackground(true, true), loadCrossProjectTags(true)]);
    } finally {
      setRefreshing(false);
    }
  };

  const toggleSelected = (id: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const exitSelectMode = () => {
    setSelectMode(false);
    setSelected(new Set());
  };

  useEffect(() => {
    // Project ids are per-source; drop any selection when the source changes.
    setSelectMode(false);
    setSelected(new Set());
    loadProjects();
    // Cross-project tags only feed the optional tag-filter chips and aren't
    // needed for the first paint of the project list — defer off the critical
    // path so the list shows as soon as projects resolve.
    const t = setTimeout(() => loadCrossProjectTags(), 0);
    return () => clearTimeout(t);
  }, [source]);

  // Deduplicated sorted list of all tags across projects
  const allGlobalTags = useMemo(() => {
    const tagSet = new Set<string>(globalTagFilter); // a selected tag may be gone; it must stay removable
    for (const tags of Object.values(crossProjectTags)) {
      for (const tag of tags) {
        tagSet.add(tag);
      }
    }
    return Array.from(tagSet).sort();
  }, [crossProjectTags, globalTagFilter]);

  const toggleGlobalTag = (tag: string) => {
    if (globalTagFilter.includes(tag)) {
      setGlobalTagFilter(globalTagFilter.filter((t) => t !== tag));
    } else {
      setGlobalTagFilter([...globalTagFilter, tag]);
    }
  };

  // Filter projects by global tag filter. Without one, Codex Desktop
  // direct-chat date buckets are collapsed into one pinned aggregate card (the
  // synthetic group carries no tags, and per-date buckets shouldn't surface
  // tag-matched anyway).
  const filteredProjects = useMemo(
    () => globalTagFilter.length > 0
      ? projects.filter((p) => {
          const projectTags = crossProjectTags[p.id] || [];
          return globalTagFilter.every((tag) => projectTags.includes(tag));
        })
      : collapseDirectBuckets(projects),
    [projects, globalTagFilter, crossProjectTags, t],
  );

  const emptyText = EMPTY_PROJECTS_TEXT[source]();
  // Antigravity is view-only: no project deletion, hence no batch-select mode.
  const canDelete = sourceSupportsDelete(source);

  const selectableProjects = filteredProjects.filter((p) => p.id !== DIRECT_GROUP_ID);
  const selectedProjects = selectableProjects.filter((p) => selected.has(p.id));

  // 网格虚拟化：按容器宽度算列数（1~3），把项目分块成「行」，只渲染可见行。
  const scrollRef = useRef<HTMLDivElement>(null);
  const [projectView, setProjectView] = useState(() => localStorage.getItem("projectLayout") === "list" ? "list" : "grid");
  const [cols, setCols] = useState(3);
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const update = () => {
      const w = el.clientWidth;
      setCols(projectView === "list" ? 1 : Math.min(4, Math.max(1, Math.floor((w - 48) / 280))));
    };
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, [projectView]);

  const [grouped, setGrouped] = useWorktreeGrouping();
  const hasWorktrees = projects.some((project) => project.worktreeOf);
  const items = useMemo<ProjectListItem[]>(
    () => grouped
      ? groupWorktrees(filteredProjects, projects)
      : filteredProjects.map((project) => ({ kind: "project", project })),
    [grouped, filteredProjects, projects],
  );
  const [opened, setOpened] = useState(openedGroups);
  const toggleOpened = (key: string) => {
    const next = new Set(opened);
    if (!next.delete(key)) next.add(key);
    openedGroups = next;
    setOpened(next);
  };
  // Matches of a filter and selected worktrees must not be folded away.
  const mustStayOpen = useCallback(
    (group: WorktreeGroup) => globalTagFilter.length > 0 || (selectMode && hasSelectedWorktree(selected, group)),
    [globalTagFilter, selectMode, selected],
  );
  const isExpanded = useCallback(
    (group: WorktreeGroup) => mustStayOpen(group) || opened.has(group.key),
    [mustStayOpen, opened],
  );
  const rows = useMemo(() => buildProjectRows(items, cols, isExpanded), [items, cols, isExpanded]);
  const getItemKey = useCallback((index: number) => rows[index]?.key ?? index, [rows]);

  const rowVirtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => projectView === "list" ? 112 : 156,
    getItemKey,
    overscan: 4,
  });

  // 预计算 lastModified 相对时间，避免切换选择模式（整列表重渲染）时重跑 date-fns。
  // 用 filteredProjects 而非 projects，以覆盖合成的「直连对话」聚合卡。
  const lastModifiedMap = useMemo(() => {
    const m = new Map<string, string>();
    for (const p of filteredProjects) {
      if (p.lastModified) {
        m.set(p.id, formatDistanceToNow(new Date(p.lastModified), { addSuffix: true, locale: getDateLocale() }));
      }
    }
    return m;
  }, [filteredProjects, t]);

  const closeBatchDelete = () => {
    setBatchDeleteOpen(false);
    setBatchWithCcConfig(false);
    setBatchResult(null);
  };

  // Every project is tried. Failed ones stay selected, so confirming again
  // retries just those.
  const handleBatchDelete = async () => {
    if (selectedProjects.length === 0) return;
    setBatchBusy(true);
    setBatchResult(null);
    const level =
      source === "claude" && batchWithCcConfig ? "withCcConfig" : "sessionOnly";
    const results = await Promise.allSettled(selectedProjects.map((p) => deleteProject(p.id, level)));
    const failures = results.flatMap((result, index) => {
      if (result.status === "fulfilled") return [];
      const project = selectedProjects[index];
      return [{ id: project.id, name: project.alias ?? project.shortName, reason: errorText(result.reason) }];
    });
    setBatchBusy(false);
    const deleted = results.flatMap((result) => result.status === "fulfilled" ? [result.value] : []);
    if (deleted.length > 0) setProjectDeleteNotice({ results: deleted, withCleanup: level === "withCcConfig" });
    if (failures.length === 0) {
      exitSelectMode();
      closeBatchDelete();
      return;
    }
    console.error("Failed to batch delete projects:", failures);
    setSelected(new Set(failures.map(({ id }) => id)));
    setBatchResult({ deleted: results.length - failures.length, failures });
  };

  const openProject = (project: ProjectEntry) => {
    if (selectMode) toggleSelected(project.id);
    else navigate(project.id === DIRECT_GROUP_ID ? "/direct-chat" : `/projects/${encodeURIComponent(project.id)}`);
  };

  const renderProject = (project: ProjectEntry, group?: WorktreeGroup) => (
    <ProjectCard
      key={project.id}
      project={project}
      tags={crossProjectTags[project.id]}
      modified={lastModifiedMap.get(project.id)}
      selectMode={selectMode}
      selected={selected.has(project.id)}
      onOpen={() => openProject(project)}
      onToggleSelected={() => toggleSelected(project.id)}
      onOpenMenu={(anchorRect) => setActionsMenu({ project, anchorRect })}
      repository={!group && project.worktreeOf ? repositoryName(project.worktreeOf, projects) : undefined}
    >
      {group && group.main === project && <WorktreeSummary {...summaryProps(group)} />}
    </ProjectCard>
  );
  const summaryProps = (group: WorktreeGroup) => ({
    group,
    modified: group.lastModified
      ? formatDistanceToNow(new Date(group.lastModified), { addSuffix: true, locale: getDateLocale() })
      : undefined,
    expanded: isExpanded(group),
    locked: mustStayOpen(group),
    onToggle: () => toggleOpened(group.key),
    selectMode,
    selected,
    onToggleGroup: () => setSelected((previous) => toggleGroupSelection(previous, group)),
  });
  const renderItem = (item: ProjectListItem) => {
    if (item.kind === "project") return renderProject(item.project);
    const { group } = item;
    return group.main
      ? renderProject(group.main, group)
      : <RepositoryCard key={`group:${group.key}`} {...summaryProps(group)} />;
  };
  const selectedWorktrees = selectedProjects.filter((project) => project.worktreeOf).length;

  return (
    <>
    <div className="flex flex-col h-full">
      <div className="workspace-list-header">
      <PageHeader
        breadcrumbs={[{ label: t("所有项目") }]}
        title={t("所有项目")}
        description={<>{filteredProjects.length} {t("个项目 · 选择项目查看会话")}</>}
        actions={<>
          <select aria-label={t("项目显示方式")} className="toolbar-button" value={projectView} onChange={(event) => { setProjectView(event.target.value); localStorage.setItem("projectLayout", event.target.value); }}><option value="list">{t("列表")}</option><option value="grid">{t("网格")}</option></select>
          {hasWorktrees && (
            <button
              type="button"
              aria-pressed={grouped}
              onClick={() => setGrouped(!grouped)}
              title={t("把同一仓库的 Git 工作树折叠在主仓库下，只影响显示")}
              className={`toolbar-button ${grouped ? "border-primary/50 bg-primary/10 text-foreground" : ""}`}
            >
              <FolderGit2 className="w-3.5 h-3.5" />
              {t("按仓库归组")}</button>
          )}
          <button
            onClick={handleRefresh}
            disabled={refreshing || projectsLoading || selectMode}
            className="toolbar-button"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${refreshing ? "animate-spin" : ""}`} />
            {t("刷新缓存")}</button>
          {projects.length > 0 && canDelete &&
            (selectMode ? (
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
            ))}
        </>}
      />

      {/* Global tag filter bar */}
      <TagLoadError />
      {projectsError && projects.length > 0 && (
        <RefreshErrorNotice className="mb-3" message={projectsError} retrying={projectsLoading} onRetry={() => void loadProjects()} />
      )}
      {allGlobalTags.length > 0 && (
        <details className="workspace-filter"><summary>{t("标签筛选")}{globalTagFilter.length > 0 ? t(" · 已选 ") + globalTagFilter.length : ""}</summary>
        <div className="flex flex-wrap items-center gap-2">
          <Tag className="w-3.5 h-3.5 text-muted-foreground shrink-0" />
          {allGlobalTags.map((tag) => (
            <button
              key={tag}
              onClick={() => toggleGlobalTag(tag)}
              className={`px-2.5 py-1 text-xs rounded-full border transition-colors ${
                globalTagFilter.includes(tag)
                  ? "bg-primary text-primary-foreground border-primary"
                  : "bg-muted/50 text-muted-foreground border-border hover:border-primary/50"
              }`}
            >
              {tag}
            </button>
          ))}
          {globalTagFilter.length > 0 && (
            <button
              onClick={() => setGlobalTagFilter([])}
              className="px-2 py-1 text-xs text-muted-foreground hover:text-foreground transition-colors"
            >
              {t("清除筛选")}</button>
          )}
        </div></details>
      )}

      </div>

      {/* 项目网格（行分块虚拟化滚动容器） */}
      <div ref={scrollRef} className={"workspace-list-body " + (projectView === "list" ? "project-list-view" : "")}>
      {projectsLoading && projects.length === 0 ? (
        <ScanProgressView label={t("加载项目列表")} />
      ) : projectsError && projects.length === 0 ? (
        <ErrorState title={t("项目列表加载失败")} message={projectsError} onRetry={() => void loadProjects()} />
      ) : filteredProjects.length === 0 ? (
        <EmptyState
          title={globalTagFilter.length > 0 ? t("没有匹配筛选条件的项目。") : emptyText}
        />
      ) : (
        <div style={{ height: rowVirtualizer.getTotalSize(), position: "relative", width: "100%" }}>
          {rowVirtualizer.getVirtualItems().map((virtualRow) => (
            <div
              key={virtualRow.key}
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
              {(() => {
                const row = rows[virtualRow.index];
                const style = { gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))` };
                if (row.kind === "items") {
                  return <div className="grid gap-3" style={style}>{row.items.map(renderItem)}</div>;
                }
                return (
                  <div role="group" aria-label={t("{{name}} 的工作树", { name: row.group.title })} className="ml-2 border-l-2 border-primary/30 pl-3">
                    {row.first && (
                      <p className="mb-2 flex items-center gap-1.5 text-xs text-muted-foreground">
                        <FolderGit2 className="h-3.5 w-3.5 shrink-0" />
                        <span className="truncate">{t("{{name}} 的工作树", { name: row.group.title })}</span>
                      </p>
                    )}
                    <div className="grid gap-3" style={style}>
                      {row.projects.map((project) => renderProject(project, row.group))}
                    </div>
                  </div>
                );
              })()}
            </div>
          ))}
        </div>
      )}
      </div>
    </div>

    {/* ⋯ 操作菜单（portal） */}
    {actionsMenu && (
      <ProjectActionsMenu
        project={actionsMenu.project}
        source={source}
        anchorRect={actionsMenu.anchorRect}
        onClose={() => setActionsMenu(null)}
        onRename={(p) => {
          setRenameTarget(p);
          setRenameValue(p.alias ?? "");
          setRenameError(null);
        }}
        onDelete={(p) => { setDeleteTarget(p); }}
      />
    )}

    {/* 删除确认对话框 */}
    {deleteTarget && (
      <DeleteProjectDialog
        project={deleteTarget}
        source={source}
        worktreeCount={projects.filter((project) => project.worktreeOf === deleteTarget.displayPath).length}
        onConfirm={async (level) => {
          const result = await deleteProject(deleteTarget.id, level);
          setProjectDeleteNotice({ results: [result], withCleanup: level === "withCcConfig" });
          setDeleteTarget(null);
          navigate("/projects");
        }}
        onCancel={() => { setDeleteTarget(null); }}
      />
    )}

    {/* 别名重命名对话框 */}
    {renameTarget && (
      <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50" role="dialog" aria-modal="true">
        <EscapeToClose onClose={() => { setRenameTarget(null); setRenameError(null); }} disabled={renameLoading} />
        <div className="bg-card border border-border rounded-lg p-6 max-w-sm w-full mx-4 shadow-lg">
          <h3 className="text-lg font-semibold mb-1">{t("设置工程别名")}</h3>
          <p className="text-xs text-muted-foreground mb-3">
            {t("别名仅影响显示名称，不修改磁盘目录")}</p>
          <input
            type="text"
            value={renameValue}
            onChange={(e) => setRenameValue(e.target.value)}
            placeholder={renameTarget.shortName}
            autoFocus
            className="w-full bg-muted border border-border rounded px-3 py-2 text-sm text-foreground placeholder:text-muted-foreground focus:outline-none focus:ring-1 focus:ring-primary"
          />
          {renameError && (
            <p className="text-xs text-destructive mt-1">{renameError}</p>
          )}
          <div className="flex justify-between items-center mt-4">
            <div>
              {renameTarget.alias && (
                <button
                  onClick={async () => {
                    setRenameLoading(true);
                    try {
                      await setProjectAlias(renameTarget.id, null);
                      setRenameTarget(null);
                      setRenameError(null);
                    } catch (e) {
                      setRenameError(e instanceof Error ? e.message : String(e));
                    } finally {
                      setRenameLoading(false);
                    }
                  }}
                  disabled={renameLoading}
                  className="px-3 py-2 text-sm text-muted-foreground hover:text-foreground transition-colors"
                >
                  {t("清除别名")}</button>
              )}
            </div>
            <div className="flex gap-2">
              <button
                onClick={() => { setRenameTarget(null); setRenameError(null); }}
                disabled={renameLoading}
                className="px-4 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors"
              >
                {t("取消")}</button>
              <button
                onClick={async () => {
                  setRenameLoading(true);
                  setRenameError(null);
                  try {
                    await setProjectAlias(renameTarget.id, renameValue.trim() || null);
                    setRenameTarget(null);
                  } catch (e) {
                    setRenameError(e instanceof Error ? e.message : String(e));
                  } finally {
                    setRenameLoading(false);
                  }
                }}
                disabled={renameLoading}
                className="px-4 py-2 text-sm rounded-md bg-primary text-primary-foreground hover:bg-primary/90 transition-colors"
              >
                {renameLoading ? t("保存中...") : t("确认")}
              </button>
            </div>
          </div>
        </div>
      </div>
    )}

    {/* 多选底部浮动操作条 */}
    {selectMode && canDelete && (
      <div className="fixed bottom-4 left-1/2 -translate-x-1/2 z-40 flex items-center gap-3 bg-card border border-border rounded-xl shadow-lg px-4 py-2.5">
        <button
          onClick={() => {
            if (selectedProjects.length === selectableProjects.length) {
              setSelected(new Set());
            } else {
              setSelected(new Set(selectableProjects.map((p) => p.id)));
            }
          }}
          className="text-xs text-muted-foreground hover:text-foreground transition-colors"
        >
          {selectedProjects.length === selectableProjects.length ? t("取消全选") : t("全选")}
        </button>
        <span className="text-sm text-foreground">
          {t("已选")}{selectedProjects.length}
          {selectedWorktrees > 0 && <span className="text-muted-foreground">{t("（含 {{n}} 个工作树）", { n: selectedWorktrees })}</span>}
        </span>
        <button
          onClick={() => setBatchDeleteOpen(true)}
          disabled={batchBusy || selectedProjects.length === 0}
          className="text-xs px-3 py-1.5 rounded-md bg-destructive text-destructive-foreground hover:bg-destructive/90 transition-colors flex items-center gap-1.5 disabled:opacity-50"
        >
          {batchBusy ? <Loader2 className="w-3.5 h-3.5 animate-spin" /> : <Trash2 className="w-3.5 h-3.5" />}
          {t("删除选中")}</button>
        <button
          onClick={exitSelectMode}
          className="text-xs text-muted-foreground hover:text-foreground transition-colors"
        >
          {t("退出")}</button>
      </div>
    )}

    {/* 批量删除项目确认 */}
    {batchDeleteOpen && (
      <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50" role="dialog" aria-modal="true" aria-label={t("批量删除工程")}>
        <EscapeToClose onClose={closeBatchDelete} disabled={batchBusy} />
        <div className="bg-card border border-border rounded-lg p-6 max-w-sm w-full mx-4 shadow-lg">
          <h3 className="text-lg font-semibold mb-2">{t("批量删除工程")}</h3>
          <p className="text-sm text-muted-foreground mb-3">
            {t("将删除选中的 {{n}} 个工程。", { n: selectedProjects.length })}{projectDeleteScope(source)}</p>
          <p className="mb-1 text-xs text-foreground">
            {selectedWorktrees > 0
              ? t("将删除以下工程（其中 {{n}} 个是工作树）：", { n: selectedWorktrees })
              : t("将删除以下工程：")}</p>
          <ul tabIndex={0} aria-label={t("将删除以下工程：")} className="mb-4 max-h-48 space-y-1.5 overflow-y-auto rounded-md border border-border p-2 text-xs">
            {selectedProjects.map((project) => (
              <li key={project.id}>
                <span className="font-medium text-foreground">{projectName(project)}</span>
                <span className="text-muted-foreground">
                  {" · "}{project.sessionCount} {t("个会话")}
                  {project.worktreeOf && ` · ${t("{{name}} 的工作树", { name: repositoryName(project.worktreeOf, projects) })}`}
                </span>
                <span className="block break-all text-muted-foreground">{project.displayPath}</span>
              </li>
            ))}
          </ul>

          {batchResult && (
            <div role="alert" className="mb-4 rounded-md border border-destructive/30 bg-destructive/5 p-3 text-xs">
              <p className="text-destructive">
                {t("已删除 {{deleted}} 个，{{failed}} 个失败并保持选中，可重试。", { deleted: batchResult.deleted, failed: batchResult.failures.length })}</p>
              <ul className="mt-2 max-h-40 space-y-1 overflow-y-auto">
                {batchResult.failures.map(({ id, name, reason }) => (
                  <li key={id} className="break-words">
                    <span className="font-medium text-foreground">{name}</span>
                    <span className="block text-muted-foreground">{reason}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {source === "claude" && (
            <CleanConfigOption checked={batchWithCcConfig} disabled={batchBusy} onChange={setBatchWithCcConfig} />
          )}

          <div className="flex justify-end gap-2">
            <button
              autoFocus
              onClick={closeBatchDelete}
              disabled={batchBusy}
              className="px-4 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors"
            >
              {t("取消")}</button>
            <button
              onClick={handleBatchDelete}
              disabled={batchBusy || selectedProjects.length === 0}
              className="px-4 py-2 text-sm rounded-md bg-destructive text-destructive-foreground hover:bg-destructive/90 transition-colors flex items-center gap-1.5 disabled:opacity-50"
            >
              {batchBusy && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
              {batchBusy ? t("删除中...") : batchResult ? t("重试") : t("删除")}
            </button>
          </div>
        </div>
      </div>
    )}
    </>
  );
}
