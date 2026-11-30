import { useTranslation } from "react-i18next";
import { useEffect, useState, useMemo, type ReactNode } from "react";
import { useNavigate, useLocation } from "react-router-dom";
import { useAppStore } from "../../stores/appStore";
import { useChatStore } from "../../stores/chatStore";
import { useTheme } from "../../hooks/useTheme";
import { useUpdateChecker } from "../../hooks/useUpdateChecker";
import { useBackgroundRefresh } from "../../hooks/useBackgroundRefresh";
import { useFileWatcher } from "../../hooks/useFileWatcher";
import { ProjectActionsMenu } from "../project/ProjectActionsMenu";
import { DeleteProjectDialog } from "../project/DeleteProjectDialog";
import { NodeSelector } from "./NodeSelector";
import { readRecentSessions, RECENT_SESSIONS_CHANGED } from "../../services/recentSessions";
import { SOURCE_OPTIONS, readHiddenSources, HIDDEN_SOURCES_CHANGED, sourceSupportsDelete, sourceSupportsStats, type SessionSource } from "./sourceOptions";
import { sourceSupportsInlineChat, SOURCE_APP_NAMES } from "../../utils/sources";
import type { ProjectEntry } from "../../types";
import { collapseDirectBuckets, DIRECT_GROUP_ID } from "../../utils/directChat";
import {
  FolderOpen,
  FolderClock,
  Search,
  BarChart3,
  MoreHorizontal,
  Settings,
  SquarePen,
  Trash2,
  Loader2,
  Star,
  FolderX,
  Repeat,
  Sparkles,
  ChevronsLeft,
  ChevronsRight,
  LayoutGrid,
  ArrowLeftRight,
  Wrench,
  type LucideIcon,
} from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { EscapeToClose } from "../common/EscapeToClose";

/*
 * Two-level sidebar:
 * - the rail (left) lists the top-level sections, each with a short label:
 *   the sources, Tools, Settings and the machine;
 * - the panel (right) is the second level of the current section — a
 *   source's pages and projects, or the tool pages. Settings has its own
 *   section list inside the page, so it shows no panel.
 * Collapsing hides the panel.
 */

const SIDEBAR_COLLAPSED_KEY = "asv.sidebarCollapsed";
const TOOL_PATHS = ["/recyclebin", "/transfer", "/apps"];

function readSidebarCollapsed(): boolean {
  try {
    return localStorage.getItem(SIDEBAR_COLLAPSED_KEY) === "1";
  } catch {
    return false;
  }
}

/** A rail entry: icon with a short label underneath. */
function RailItem({ label, active = false, onClick, children }: {
  label: string;
  active?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      title={label}
      aria-current={active ? "page" : undefined}
      onClick={onClick}
      className="group flex w-[64px] shrink-0 flex-col items-center gap-0.5 rounded-lg py-1"
    >
      <span
        className={`flex h-8 w-8 items-center justify-center rounded-lg transition-colors ${
          active ? "bg-accent text-foreground shadow-sm" : "text-muted-foreground group-hover:bg-accent/60 group-hover:text-foreground"
        }`}
      >
        {children}
      </span>
      <span className={`w-full truncate px-0.5 text-center text-[10px] leading-3 ${active ? "font-medium text-foreground" : "text-muted-foreground group-hover:text-foreground"}`}>
        {label}
      </span>
    </button>
  );
}

function RailButton({ label, icon: Icon, active, onClick }: {
  label: string;
  icon: LucideIcon;
  active?: boolean;
  onClick: () => void;
}) {
  return (
    <RailItem label={label} active={active} onClick={onClick}>
      <Icon className="h-[18px] w-[18px]" />
    </RailItem>
  );
}

const railDivider = <div className="my-1 h-px w-8 shrink-0 bg-border" />;

export function Sidebar({ canCollapse = true }: { canCollapse?: boolean }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const location = useLocation();
  const { source, setSource, projects, loadProjects, projectsLoading, bookmarks, loadBookmarks, deleteProject, setProjectAlias, recycledItems } = useAppStore(
    useShallow((state) => ({ source: state.source, setSource: state.setSource, projects: state.projects, loadProjects: state.loadProjects, projectsLoading: state.projectsLoading, bookmarks: state.bookmarks, loadBookmarks: state.loadBookmarks, deleteProject: state.deleteProject, setProjectAlias: state.setProjectAlias, recycledItems: state.recycledItems })),
  );
  // Applies the saved theme and follows the system theme; the picker is in Settings.
  useTheme();
  const { detectCli, availableClis, clearChat } = useChatStore(
    useShallow((state) => ({ detectCli: state.detectCli, availableClis: state.availableClis, clearChat: state.clearChat })),
  );
  const [projectQuery, setProjectQuery] = useState("");
  const [collapsedPref, setCollapsedPref] = useState(readSidebarCollapsed);
  const collapsed = canCollapse && collapsedPref;
  const toggleCollapsed = () => {
    const next = !collapsedPref;
    setCollapsedPref(next);
    try {
      localStorage.setItem(SIDEBAR_COLLAPSED_KEY, next ? "1" : "0");
    } catch {
      // storage unavailable: the choice lasts for this window only
    }
  };
  const [hiddenSources, setHiddenSources] = useState<SessionSource[]>(readHiddenSources);
  useEffect(() => {
    const update = () => setHiddenSources(readHiddenSources());
    window.addEventListener(HIDDEN_SOURCES_CHANGED, update);
    return () => window.removeEventListener(HIDDEN_SOURCES_CHANGED, update);
  }, []);
  useEffect(() => {
    if (hiddenSources.includes(source)) {
      const next = SOURCE_OPTIONS.find((option) => !hiddenSources.includes(option.id));
      if (next) { setSource(next.id); navigate("/projects"); }
    }
  }, [hiddenSources, source, setSource, navigate]);
  const [recentSessions, setRecentSessions] = useState(readRecentSessions);
  useEffect(() => {
    const update = () => setRecentSessions(readRecentSessions());
    window.addEventListener(RECENT_SESSIONS_CHANGED, update);
    window.addEventListener("storage", update);
    return () => {
      window.removeEventListener(RECENT_SESSIONS_CHANGED, update);
      window.removeEventListener("storage", update);
    };
  }, []);
  const [projectActionsMenu, setProjectActionsMenu] = useState<{
    project: ProjectEntry;
    anchorRect: DOMRect;
  } | null>(null);
  const [renameTarget, setRenameTarget] = useState<ProjectEntry | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [renameError, setRenameError] = useState<string | null>(null);
  const [renameLoading, setRenameLoading] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<ProjectEntry | null>(null);
  useUpdateChecker();
  useBackgroundRefresh();
  useFileWatcher();

  useEffect(() => {
    loadProjects();
    loadBookmarks();
  }, [source]);

  useEffect(() => {
    // CLI detection only matters once the user opens a chat/session; defer it
    // off the startup burst so it doesn't compete with the first project load.
    if (availableClis.length > 0) return;
    const t = setTimeout(() => {
      if (useChatStore.getState().availableClis.length === 0) {
        detectCli();
      }
    }, 0);
    return () => clearTimeout(t);
  }, []);

  const isActive = (path: string) => location.pathname === path;
  const isProjectActive = (projectId: string) =>
    location.pathname.startsWith(`/projects/${encodeURIComponent(projectId)}`);

  // Collapse Codex direct-chat date buckets into one pinned "直连对话" entry,
  // mirroring the main projects grid.
  const sidebarProjects = useMemo(() => collapseDirectBuckets(projects), [projects, t]);
  // The full, manageable list lives on /projects. The sidebar shows the most
  // recently active few (the pinned direct-chat group always stays), or every
  // match while filtering.
  const SIDEBAR_PROJECT_LIMIT = 12;
  const { visibleSidebarProjects, hiddenProjectCount } = useMemo(() => {
    const query = projectQuery.trim().toLowerCase();
    if (query) {
      const matches = sidebarProjects.filter((project) =>
        [project.alias, project.shortName, project.displayPath].some((value) => value?.toLowerCase().includes(query)),
      );
      return { visibleSidebarProjects: matches, hiddenProjectCount: 0 };
    }
    const pinned = sidebarProjects.filter((project) => project.id === DIRECT_GROUP_ID);
    const rest = sidebarProjects
      .filter((project) => project.id !== DIRECT_GROUP_ID)
      .sort((a, b) => (b.lastModified ?? "").localeCompare(a.lastModified ?? ""));
    const shown = rest.slice(0, SIDEBAR_PROJECT_LIMIT);
    return { visibleSidebarProjects: [...pinned, ...shown], hiddenProjectCount: rest.length - shown.length };
  }, [sidebarProjects, projectQuery]);
  // The aggregate entry and the date-list page are "active" together; so is any
  // drill-down into a `<codex-direct>/DATE` bucket's session list.
  const isDirectGroupActive =
    location.pathname === "/direct-chat" ||
    location.pathname.startsWith(`/projects/${encodeURIComponent("<codex-direct>/")}`);
  const recentForSource = recentSessions.filter((item) => item.source === source).slice(0, 5);

  const path = location.pathname;
  const section: "source" | "tools" | "settings" =
    path === "/settings" ? "settings" : TOOL_PATHS.includes(path) ? "tools" : "source";

  const handleSourceChange = (s: SessionSource) => {
    // From Tools / Settings, or on the current source: go to its projects.
    if (s === source || section !== "source") {
      if (s !== source) setSource(s);
      navigate("/projects");
      return;
    }
    setSource(s);
    // Pages every source has keep their place; anything tied to a
    // project/session of the old source goes back to the project list.
    const keep =
      ["/search", "/bookmarks", "/skills"].includes(path) ||
      (path === "/cleanup" && sourceSupportsDelete(s)) ||
      ((path === "/stats" || path === "/stats/requests") && sourceSupportsStats(s)) ||
      (path === "/provider-sync" && s === "codex");
    if (!keep) navigate("/projects");
  };

  const startChat = () => { clearChat(); navigate("/chat"); };
  const sourceBookmarks = bookmarks.filter((b) => b.source === source).length;
  // Second level of a source.
  const sourceLinks = [
    { path: "/projects", label: t("所有项目"), icon: FolderOpen },
    { path: "/search", label: t("搜索会话"), icon: Search },
    { path: "/bookmarks", label: t("收藏"), icon: Star, count: sourceBookmarks },
    ...(sourceSupportsStats(source) ? [{ path: "/stats", label: t("使用统计"), icon: BarChart3 }] : []),
    { path: "/skills", label: "Skills", icon: Sparkles },
    ...(sourceSupportsDelete(source) ? [{ path: "/cleanup", label: t("无效项管理"), icon: FolderX }] : []),
    ...(source === "codex" ? [{ path: "/provider-sync", label: t("Provider 同步"), icon: Repeat }] : []),
  ];
  // Second level of Tools: pages that don't depend on the source.
  const toolLinks = [
    { path: "/recyclebin", label: t("回收站"), icon: Trash2, count: recycledItems.length },
    { path: "/transfer", label: t("会话迁移"), icon: ArrowLeftRight },
    { path: "/apps", label: t("应用页"), icon: LayoutGrid },
  ];
  const visibleSources = SOURCE_OPTIONS.filter((option) => !hiddenSources.includes(option.id));
  const current = SOURCE_OPTIONS.find((option) => option.id === source);
  const CurrentIcon = current?.icon;

  const rail = (
    <div className="flex w-[72px] shrink-0 flex-col items-center gap-1 py-3">
      {collapsed && (
        <>
          <RailButton label={t("展开侧栏")} icon={ChevronsRight} onClick={toggleCollapsed} />
          {railDivider}
        </>
      )}
      <div role="group" aria-label={t("会话来源")} className="flex flex-col items-center gap-1">
        {visibleSources.map((option) => {
          const Icon = option.icon;
          return (
            <RailItem key={option.id} label={option.label} active={section === "source" && option.id === source} onClick={() => handleSourceChange(option.id)}>
              <Icon className={"h-5 w-5 shrink-0 " + option.iconClass} />
            </RailItem>
          );
        })}
      </div>
      <div className="min-h-2 flex-1" />
      <RailButton label={t("工具页")} icon={Wrench} active={section === "tools"} onClick={() => { if (section !== "tools") navigate("/recyclebin"); }} />
      <RailButton label={t("设置")} icon={Settings} active={section === "settings"} onClick={() => navigate("/settings")} />
      <NodeSelector />
    </div>
  );

  const panelHeader = (icon: ReactNode, title: string, actions?: ReactNode) => (
    <div className="flex h-14 shrink-0 items-center gap-2 pl-4 pr-2">
      {icon}
      <span className="min-w-0 flex-1 truncate text-[15px] font-semibold text-foreground">{title}</span>
      {actions}
      {canCollapse && (
        <button type="button" onClick={toggleCollapsed} aria-label={t("收起侧栏")} title={t("收起侧栏")} className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent/60 hover:text-foreground">
          <ChevronsLeft className="h-4 w-4" />
        </button>
      )}
    </div>
  );
  const panelLinks = (links: { path: string; label: string; icon: LucideIcon; count?: number }[]) => (
    <nav className="shrink-0 space-y-0.5 px-2">
      {links.map(({ path, label, icon: Icon, count }) => (
        <button key={path} onClick={() => navigate(path)} aria-current={isActive(path) ? "page" : undefined} className={"navigation-link " + (isActive(path) ? "is-active" : "")}>
          <Icon className="h-4 w-4" />{label}
          {!!count && <span className="ml-auto text-xs tabular-nums text-muted-foreground">{count}</span>}
        </button>
      ))}
    </nav>
  );

  const toolsPanel = (
    <div className="flex w-56 min-w-0 flex-col border-l border-border/60 bg-background/40">
      {panelHeader(<Wrench className="h-5 w-5 shrink-0 text-muted-foreground" />, t("工具页"))}
      {panelLinks(toolLinks)}
    </div>
  );

  const sourcePanel = (
    <div className="flex w-56 min-w-0 flex-col border-l border-border/60 bg-background/40">
      {panelHeader(
        CurrentIcon && <CurrentIcon className={"h-5 w-5 shrink-0 " + (current?.iconClass ?? "")} />,
        SOURCE_APP_NAMES[source],
        <>
          {projectsLoading && <Loader2 aria-label={t("正在加载项目")} className="h-3.5 w-3.5 shrink-0 animate-spin text-muted-foreground" />}
          {sourceSupportsInlineChat(source) && (
            <button type="button" onClick={startChat} aria-label={t("新建对话")} title={t("新建对话")} className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-accent/60 hover:text-foreground">
              <SquarePen className="h-4 w-4" />
            </button>
          )}
        </>,
      )}

      {panelLinks(sourceLinks)}

      <div className="mx-4 my-3 h-px shrink-0 bg-border" />

      <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-3">
        {recentForSource.length > 0 && (
          <section className="mb-4">
            <h2 className="px-2 pb-1 text-[11px] font-medium text-muted-foreground">{t("最近浏览")}</h2>
            {recentForSource.map((item) => (
              <button key={item.filePath} className="navigation-link py-1.5" title={item.title} onClick={() => navigate(`/projects/${encodeURIComponent(item.projectId)}/session/${encodeURIComponent(item.filePath)}`)}>
                <span className="h-1 w-1 shrink-0 rounded-full bg-muted-foreground/50" /><span className="truncate">{item.title}</span>
              </button>
            ))}
          </section>
        )}
        <section>
          <div className="flex items-center gap-2 px-2 pb-1">
            <h2 className="flex-1 text-[11px] font-medium text-muted-foreground">{t("最近项目")}</h2>
          </div>
          <input aria-label={t("筛选项目")} value={projectQuery} onChange={(event) => setProjectQuery(event.target.value)} placeholder={t("查找项目…")} className="mx-1 mb-1.5 w-[calc(100%-0.5rem)] rounded-md border border-border/70 bg-card px-2.5 py-1.5 text-xs placeholder:text-muted-foreground" />
          {projectsLoading && projects.length === 0 ? (
            <div className="px-2 py-2 text-sm text-muted-foreground">{t("加载中...")}</div>
          ) : (
            <div className="space-y-0.5">
              {visibleSidebarProjects.map((project) => {
                const isGroup = project.id === DIRECT_GROUP_ID;
                const active = isGroup ? isDirectGroupActive : isProjectActive(project.id);
                return (
                  <div
                    key={project.id}
                    className={`group relative flex items-center rounded-md text-sm transition-colors ${
                      active ? "bg-accent text-accent-foreground" : "text-muted-foreground hover:bg-accent/50 hover:text-foreground"
                    }`}
                  >
                    <button
                      onClick={() => navigate(isGroup ? "/direct-chat" : `/projects/${encodeURIComponent(project.id)}`)}
                      className="flex min-w-0 flex-1 items-center gap-2 px-2 py-1.5"
                      title={
                        project.isVirtual
                          ? t("{{v0}}（按日期归类的虚拟项目）", { v0: project.displayPath })
                          : project.displayPath + (project.pathExists === false ? t(" (路径不存在)") : "")
                      }
                    >
                      {project.isVirtual ? (
                        <FolderClock className="h-3.5 w-3.5 shrink-0 text-muted-foreground/70" />
                      ) : (
                        <FolderOpen className={`h-3.5 w-3.5 shrink-0${project.pathExists === false ? " text-warning" : ""}`} />
                      )}
                      <span className="flex-1 truncate text-left">{project.alias ?? project.shortName}</span>
                      <span className="shrink-0 text-xs text-muted-foreground group-hover:hidden">{project.sessionCount}</span>
                    </button>
                    {!isGroup && (
                      <button
                        onClick={(e) => {
                          e.stopPropagation();
                          setProjectActionsMenu({ project, anchorRect: e.currentTarget.getBoundingClientRect() });
                        }}
                        className="mr-1 hidden shrink-0 rounded p-1 text-muted-foreground hover:bg-accent/50 group-hover:block"
                        title={t("操作")}
                      >
                        <MoreHorizontal className="h-3.5 w-3.5" />
                      </button>
                    )}
                  </div>
                );
              })}
              {hiddenProjectCount > 0 && (
                <button onClick={() => navigate("/projects")} className="navigation-link py-1.5 text-xs">
                  {t("全部项目（另有 {{v0}} 个）→", { v0: hiddenProjectCount })}
                </button>
              )}
            </div>
          )}
        </section>
      </div>
    </div>
  );

  return (
    <aside className="flex h-full shrink-0 border-r border-border bg-secondary/40">
      {rail}
      {!collapsed && section === "source" && sourcePanel}
      {!collapsed && section === "tools" && toolsPanel}

      {/* ⋯ 菜单 portal */}
      {projectActionsMenu && (
        <ProjectActionsMenu
          project={projectActionsMenu.project}
          source={source}
          anchorRect={projectActionsMenu.anchorRect}
          onClose={() => setProjectActionsMenu(null)}
          onRename={(p) => {
            setRenameTarget(p);
            setRenameValue(p.alias ?? "");
            setRenameError(null);
          }}
          onDelete={(p) => { setDeleteTarget(p); }}
        />
      )}

      {/* 重命名 Modal */}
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
              onKeyDown={(e) => {
                if (e.key === "Escape") { setRenameTarget(null); setRenameError(null); }
              }}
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

      {/* 删除确认 Modal */}
      {deleteTarget && (
        <DeleteProjectDialog
          project={deleteTarget}
          source={source}
          onConfirm={async (level) => {
            await deleteProject(deleteTarget.id, level);
            setDeleteTarget(null);
            navigate("/projects");
          }}
          onCancel={() => { setDeleteTarget(null); }}
        />
      )}
    </aside>
  );
}
