import type { ProjectEntry } from "../types";

/** A repository's worktrees, shown under it. Display only. */
export interface WorktreeGroup {
  /** Path of the repository; identifies the group. */
  key: string;
  title: string;
  /** The repository's own project; null without sessions or when filtered out. */
  main: ProjectEntry | null;
  /** The repository has sessions, but the current filter leaves them out. */
  mainFilteredOut: boolean;
  /** In list order. */
  worktrees: ProjectEntry[];
  /** Sessions of the worktrees, without the repository's own. */
  worktreeSessions: number;
  /** Latest activity of the worktrees. */
  lastModified: string | null;
}

export type ProjectListItem =
  | { kind: "project"; project: ProjectEntry }
  | { kind: "group"; group: WorktreeGroup };

/** One virtualized line of the project list. */
export type ProjectRow =
  | { kind: "items"; key: string; items: ProjectListItem[] }
  | { kind: "worktrees"; key: string; group: WorktreeGroup; projects: ProjectEntry[]; first: boolean };

export function projectName(project: ProjectEntry): string {
  return project.alias ?? project.shortName;
}

function lastSegment(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() ?? path;
}

/** Name of a repository: that of its project if it has one, else its folder. */
export function repositoryName(path: string, projects: ProjectEntry[]): string {
  const project = projects.find((item) => item.displayPath === path);
  return project ? projectName(project) : lastSegment(path);
}

/**
 * Put worktrees under their repository. `visible` is the (filtered, sorted)
 * list to show, `all` the complete one. A group takes the place of its first
 * member, so a list sorted by activity stays sorted by activity. A single
 * worktree whose repository is not listed stays an ordinary entry.
 */
export function groupWorktrees(visible: ProjectEntry[], all: ProjectEntry[] = visible): ProjectListItem[] {
  const worktrees = new Map<string, ProjectEntry[]>();
  for (const project of visible) {
    if (!project.worktreeOf) continue;
    const members = worktrees.get(project.worktreeOf);
    if (members) members.push(project);
    else worktrees.set(project.worktreeOf, [project]);
  }
  if (worktrees.size === 0) return visible.map((project) => ({ kind: "project", project }));

  const mains = new Map<string, ProjectEntry>();
  for (const project of visible) {
    if (!project.worktreeOf && worktrees.has(project.displayPath) && !mains.has(project.displayPath)) {
      mains.set(project.displayPath, project);
    }
  }

  const items: ProjectListItem[] = [];
  const placed = new Set<string>();
  for (const project of visible) {
    const key = project.worktreeOf
      ?? (mains.get(project.displayPath) === project ? project.displayPath : null);
    const members = key === null ? undefined : worktrees.get(key);
    const main = key === null ? null : mains.get(key) ?? null;
    if (key === null || !members || (!main && members.length === 1)) {
      items.push({ kind: "project", project });
      continue;
    }
    if (placed.has(key)) continue;
    placed.add(key);
    items.push({
      kind: "group",
      group: {
        key,
        title: main ? projectName(main) : repositoryName(key, all),
        main,
        mainFilteredOut: !main && all.some((item) => item.displayPath === key),
        worktrees: members,
        worktreeSessions: members.reduce((sum, item) => sum + item.sessionCount, 0),
        lastModified: members.reduce<string | null>(
          (latest, { lastModified }) => (lastModified && (!latest || lastModified > latest) ? lastModified : latest),
          null,
        ),
      },
    });
  }
  return items;
}

/** Every project a group stands for, the repository first. */
export function groupMembers(group: WorktreeGroup): ProjectEntry[] {
  return group.main ? [group.main, ...group.worktrees] : group.worktrees;
}

export function itemKey(item: ProjectListItem): string {
  return item.kind === "project" ? `project:${item.project.id}` : `group:${item.group.key}`;
}

/** Lines of `columns` entries; opened worktrees follow the line of their group. */
export function buildProjectRows(
  items: ProjectListItem[],
  columns: number,
  isExpanded: (group: WorktreeGroup) => boolean,
): ProjectRow[] {
  const rows: ProjectRow[] = [];
  for (let start = 0; start < items.length; start += columns) {
    const line = items.slice(start, start + columns);
    rows.push({ kind: "items", key: itemKey(line[0]), items: line });
    for (const item of line) {
      if (item.kind !== "group" || !isExpanded(item.group)) continue;
      const { group } = item;
      for (let from = 0; from < group.worktrees.length; from += columns) {
        rows.push({
          kind: "worktrees",
          key: `worktrees:${group.key}:${from}`,
          group,
          projects: group.worktrees.slice(from, from + columns),
          first: from === 0,
        });
      }
    }
  }
  return rows;
}

/** Selecting a group selects all of it; when all of it is selected, none. */
export function toggleGroupSelection(selected: ReadonlySet<string>, group: WorktreeGroup): Set<string> {
  const ids = groupMembers(group).map((project) => project.id);
  const next = new Set(selected);
  const remove = ids.every((id) => next.has(id));
  for (const id of ids) {
    if (remove) next.delete(id);
    else next.add(id);
  }
  return next;
}

/** Selected worktrees are never folded away: what gets deleted stays visible. */
export function hasSelectedWorktree(selected: ReadonlySet<string>, group: WorktreeGroup): boolean {
  return group.worktrees.some((project) => selected.has(project.id));
}
