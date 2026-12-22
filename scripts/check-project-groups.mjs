import assert from "node:assert/strict";

// Grouping of Git worktrees in the project list, on made-up projects.
const {
  buildProjectRows, groupMembers, groupWorktrees, hasSelectedWorktree, itemKey, repositoryName, toggleGroupSelection,
} = await import("../src/services/projectGroups.ts");

const project = (id, extra = {}) => ({
  source: "claude", id, displayPath: `/work/${id}`, shortName: id, sessionCount: 1, lastModified: null,
  modelProvider: null, alias: null, pathExists: true, ...extra,
});
const worktree = (id, of, extra = {}) => project(id, { worktreeOf: `/work/${of}`, worktreeName: id, ...extra });
const keys = (items) => items.map(itemKey);

// --- Grouping ----------------------------------------------------------------
const app = project("app", { alias: "My app", sessionCount: 5, lastModified: "2026-01-02T00:00:00Z" });
const fix = worktree("fix", "app", { sessionCount: 2, lastModified: "2026-01-05T00:00:00Z" });
const docs = worktree("docs", "app", { sessionCount: 3, lastModified: "2026-01-01T00:00:00Z" });
const other = project("other", { lastModified: "2026-01-03T00:00:00Z" });
const lone = worktree("lone", "elsewhere");
const list = [fix, other, app, lone, docs];

const items = groupWorktrees(list);
assert.deepEqual(keys(items), ["group:/work/app", "project:other", "project:lone"], "A group stands where its most recent member was");
const { group } = items[0];
assert.equal(group.main, app);
assert.equal(group.title, "My app");
assert.deepEqual(group.worktrees, [fix, docs]);
assert.equal(group.worktreeSessions, 5, "The repository's own sessions are not counted twice");
assert.equal(group.lastModified, "2026-01-05T00:00:00Z");
assert.deepEqual(groupMembers(group), [app, fix, docs]);

// Nothing may get lost or appear twice, whatever the order.
for (const order of [list, [...list].reverse(), [docs, app, fix, lone, other]]) {
  const shown = groupWorktrees(order).flatMap((item) => (item.kind === "group" ? groupMembers(item.group) : [item.project]));
  assert.deepEqual(shown.map(({ id }) => id).sort(), order.map(({ id }) => id).sort());
}
assert.deepEqual(keys(groupWorktrees([app, other])), ["project:app", "project:other"]);
assert.deepEqual(groupWorktrees([]), []);

// Without a project of its own the repository is named after its folder.
const [orphans] = groupWorktrees([fix, docs]);
assert.equal(orphans.kind, "group");
assert.equal(orphans.group.main, null);
assert.equal(orphans.group.title, "app");
assert.equal(orphans.group.mainFilteredOut, false);
assert.equal(repositoryName("C:\\work\\app", []), "app");

// A filter that leaves out the repository keeps its name and says so.
const [filtered] = groupWorktrees([fix, docs], list);
assert.equal(filtered.group.title, "My app");
assert.equal(filtered.group.mainFilteredOut, true);
assert.equal(filtered.group.main, null, "A filtered-out repository is not part of what gets selected");
assert.deepEqual(keys(groupWorktrees([fix], list)), ["project:fix"]);

// Two projects at the repository's path: only one heads the group.
const twin = project("app-twin", { displayPath: "/work/app" });
assert.deepEqual(keys(groupWorktrees([app, twin, fix])), ["group:/work/app", "project:app-twin"]);

// --- Rows --------------------------------------------------------------------
const many = [app, other, fix, docs, worktree("third", "app")];
const closed = buildProjectRows(groupWorktrees(many), 2, () => false);
assert.deepEqual(closed.map(({ kind }) => kind), ["items"]);
const open = buildProjectRows(groupWorktrees(many), 2, () => true);
assert.deepEqual(open.map(({ kind }) => kind), ["items", "worktrees", "worktrees"]);
assert.deepEqual(open.slice(1).map((row) => row.projects.length), [2, 1]);
assert.deepEqual(open.slice(1).map((row) => row.first), [true, false]);
assert.equal(new Set(open.map(({ key }) => key)).size, open.length, "Rows need distinct keys");
assert.deepEqual(buildProjectRows([], 3, () => true), []);

// --- Selection ---------------------------------------------------------------
const all = toggleGroupSelection(new Set(["other"]), group);
assert.deepEqual([...all].sort(), ["app", "docs", "fix", "other"]);
assert.deepEqual([...toggleGroupSelection(all, group)], ["other"]);
assert.deepEqual([...toggleGroupSelection(new Set(["fix"]), group)].sort(), ["app", "docs", "fix"], "A partial selection is completed first");
assert.equal(hasSelectedWorktree(new Set(["app"]), group), false, "Selecting just the repository hides nothing");
assert.equal(hasSelectedWorktree(new Set(["docs"]), group), true);

console.log("Project group checks passed");
