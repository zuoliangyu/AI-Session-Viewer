import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { AlertCircle, ChevronDown, ChevronRight, Clock, FolderClock, FolderGit2, FolderOpen, GitBranch, Hash, MoreHorizontal } from "lucide-react";
import { groupMembers, projectName, type WorktreeGroup } from "../../services/projectGroups";
import type { ProjectEntry } from "../../types";
import { DIRECT_GROUP_ID } from "../../utils/directChat";

const cardClass = (selected: boolean) =>
  `project-card relative bg-card border rounded-lg p-3 text-left hover:border-primary/50 hover:bg-accent/30 transition-colors group ${
    selected ? "border-primary bg-primary/5" : "border-border"
  }`;
const cardButtonClass = "absolute inset-0 h-full w-full cursor-pointer rounded-lg disabled:cursor-not-allowed";

interface ProjectCardProps {
  project: ProjectEntry;
  tags?: string[];
  /** Relative time of the last activity. */
  modified?: string;
  selectMode: boolean;
  selected: boolean;
  onOpen: () => void;
  onToggleSelected: () => void;
  onOpenMenu: (anchor: DOMRect) => void;
  /** Names the repository on a worktree shown outside its group. */
  repository?: string;
  /** Worktree summary of a repository. */
  children?: ReactNode;
}

export function ProjectCard({
  project, tags, modified, selectMode, selected, onOpen, onToggleSelected, onOpenMenu, repository, children,
}: ProjectCardProps) {
  const { t } = useTranslation();
  const isDirectGroup = project.id === DIRECT_GROUP_ID;
  return (
    <article className={cardClass(selected)}>
      {/* The whole card is one button behind the content; the menu and
          the checkbox sit above it as separate controls. */}
      <button
        type="button"
        aria-label={projectName(project)}
        aria-pressed={selectMode ? selected : undefined}
        disabled={selectMode && isDirectGroup}
        onClick={onOpen}
        title={
          project.isVirtual
            ? t("{{v0}}（按日期合成的虚拟项目）", { v0: project.displayPath })
            : project.displayPath + (project.pathExists === false ? t(" (路径不存在，解码可能不准确)") : "")
        }
        className={cardButtonClass}
      />
      {/* 多选 checkbox（CSS 显隐，避免切换模式时整列表挂卸）；键盘操作由卡片按钮承担 */}
      <input
        type="checkbox"
        tabIndex={-1}
        aria-hidden
        checked={selected}
        onChange={onToggleSelected}
        className={`absolute top-2 right-2 accent-primary w-4 h-4 ${selectMode && !isDirectGroup ? "" : "hidden"}`}
      />
      {/* ⋯ 操作按钮（聚合卡不显示——它不是真项目，不能删/改名） */}
      {!isDirectGroup && (
        <button
          type="button"
          onClick={(e) => onOpenMenu(e.currentTarget.getBoundingClientRect())}
          className={`absolute top-2 right-2 p-1.5 rounded transition-opacity text-muted-foreground hover:bg-accent/50 ${
            selectMode ? "hidden" : "opacity-0 group-hover:opacity-100"
          }`}
          title={t("操作")}
          aria-label={t("操作")}
          aria-haspopup="menu"
        >
          <MoreHorizontal className="w-3.5 h-3.5" />
        </button>
      )}
      <div className="project-card-content flex items-start gap-3">
        {project.isVirtual ? (
          <FolderClock className="w-5 h-5 text-muted-foreground mt-0.5 shrink-0" />
        ) : project.worktreeOf ? (
          <GitBranch className="w-5 h-5 text-primary mt-0.5 shrink-0" />
        ) : (
          <FolderOpen className="w-5 h-5 text-primary mt-0.5 shrink-0" />
        )}
        <div className="project-card-details min-w-0 flex-1">
          <h3 className="font-medium text-foreground truncate">{projectName(project)}</h3>
          {project.alias && (
            <p className="text-[10px] text-muted-foreground/60 truncate">{project.shortName}</p>
          )}
          <p
            className={`text-xs truncate mt-1 ${
              project.isVirtual
                ? "text-muted-foreground italic"
                : project.pathExists === false
                  ? "text-warning"
                  : "text-muted-foreground"
            }`}
          >
            {project.displayPath}
            {!project.isVirtual && project.pathExists === false && (
              <AlertCircle className="w-3 h-3 inline ml-1 -mt-0.5" />
            )}
          </p>
          {tags && tags.length > 0 && (
            <div className="project-card-tags flex items-center gap-1.5 mt-2 flex-wrap">
              {tags.map((tag) => (
                <span key={tag} className="inline-block px-2 py-0.5 text-xs rounded-full bg-primary/15 text-primary">
                  {tag}
                </span>
              ))}
            </div>
          )}
          <div className="project-card-meta flex flex-wrap items-center gap-x-4 gap-y-1 mt-2 text-xs text-muted-foreground">
            <span className="flex items-center gap-1">
              <Hash className="w-3 h-3" />
              {project.sessionCount} {t("个会话")}</span>
            {modified && (
              <span className="flex items-center gap-1">
                <Clock className="w-3 h-3" />
                {modified}
              </span>
            )}
            {project.modelProvider && (
              <span className="inline-block text-xs px-2 py-0.5 bg-muted rounded">{project.modelProvider}</span>
            )}
            {/* A session folder inside the worktree has a name of its own. */}
            {project.worktreeName && project.worktreeName !== projectName(project) && (
              <span className="flex min-w-0 items-center gap-1">
                <GitBranch className="w-3 h-3 shrink-0" />
                <span className="truncate">{project.worktreeName}</span>
              </span>
            )}
            {repository && (
              <span className="min-w-0 truncate" title={project.worktreeOf ?? undefined}>
                {t("{{name}} 的工作树", { name: repository })}
              </span>
            )}
          </div>
        </div>
      </div>
      {children}
    </article>
  );
}

interface WorktreeSummaryProps {
  group: WorktreeGroup;
  modified?: string;
  expanded: boolean;
  /** Set while the worktrees have to stay visible. */
  locked: boolean;
  onToggle: () => void;
  selectMode: boolean;
  selected: ReadonlySet<string>;
  onToggleGroup: () => void;
}

/** The line on a repository's card that opens and selects its worktrees. */
export function WorktreeSummary({
  group, modified, expanded, locked, onToggle, selectMode, selected, onToggleGroup,
}: WorktreeSummaryProps) {
  const { t } = useTranslation();
  const members = groupMembers(group);
  const Chevron = expanded ? ChevronDown : ChevronRight;
  return (
    // Above the card's own button.
    <div className="relative mt-2 flex flex-wrap items-center gap-x-2 gap-y-1 border-t border-border/60 pt-2 text-xs text-muted-foreground">
      <button
        type="button"
        aria-expanded={expanded}
        aria-label={`${t("{{name}} 的工作树", { name: group.title })} (${group.worktrees.length})`}
        disabled={locked}
        onClick={onToggle}
        className="flex min-w-0 items-center gap-1 rounded px-1 py-0.5 hover:bg-accent hover:text-foreground disabled:hover:bg-transparent"
      >
        <Chevron className="h-3.5 w-3.5 shrink-0" />
        <span>{t("{{n}} 个工作树", { n: group.worktrees.length })}</span>
        <span className="truncate">· {group.worktreeSessions} {t("个会话")}{modified && ` · ${modified}`}</span>
      </button>
      {selectMode && (
        <button type="button" onClick={onToggleGroup} className="ml-auto rounded px-1 py-0.5 text-primary hover:bg-accent">
          {members.every((project) => selected.has(project.id))
            ? t("取消选择整组")
            : t("选择整组（{{n}} 个工程）", { n: members.length })}
        </button>
      )}
    </div>
  );
}

/** Heads the worktrees of a repository that has no project of its own here. */
export function RepositoryCard(props: WorktreeSummaryProps) {
  const { t } = useTranslation();
  const { group, selectMode, selected, locked, expanded, onToggle, onToggleGroup } = props;
  const allSelected = selectMode && groupMembers(group).every((project) => selected.has(project.id));
  return (
    <article className={cardClass(allSelected)}>
      <button
        type="button"
        aria-label={group.title}
        aria-pressed={selectMode ? allSelected : undefined}
        aria-expanded={expanded}
        disabled={!selectMode && locked}
        onClick={selectMode ? onToggleGroup : onToggle}
        title={group.key}
        className={cardButtonClass}
      />
      <div className="project-card-content flex items-start gap-3">
        <FolderGit2 className="w-5 h-5 text-primary mt-0.5 shrink-0" />
        <div className="project-card-details min-w-0 flex-1">
          <h3 className="font-medium text-foreground truncate">{group.title}</h3>
          <p className="text-xs truncate mt-1 text-muted-foreground">{group.key}</p>
          <div className="project-card-meta mt-2 text-xs text-muted-foreground">
            {group.mainFilteredOut ? t("主仓库不符合筛选条件") : t("主仓库没有会话")}
          </div>
        </div>
      </div>
      <WorktreeSummary {...props} />
    </article>
  );
}
