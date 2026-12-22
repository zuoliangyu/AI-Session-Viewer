// File changes reported by the backend watcher. The app store refreshes the
// main session itself; other open views (split panes) subscribe here.

/** `undefined` means the changed files are unknown: treat every file as changed. */
export type ChangedPaths = string[] | undefined;

const listeners = new Set<(paths: ChangedPaths) => void>();

export function subscribeToFileChanges(listener: (paths: ChangedPaths) => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function notifyFileChanges(paths: ChangedPaths) {
  for (const listener of [...listeners]) listener(paths);
}

function normalizePath(path: string): string {
  const normalized = path.replace(/\\/g, "/").replace(/\/+$/, "");
  return /^[a-z]:/i.test(normalized) ? normalized.toLowerCase() : normalized;
}

/** A changed directory covers the files below it. */
export function changesInclude(paths: ChangedPaths, filePath: string): boolean {
  if (!paths) return true;
  const target = normalizePath(filePath);
  return paths.some((path) => {
    const changed = normalizePath(path);
    return changed !== "" && (changed === target || target.startsWith(`${changed}/`));
  });
}

/**
 * Collect rapid changes into one notification: `quietMs` after the last one,
 * but no later than `maxMs` after the first, so a file that is written to
 * without a pause still refreshes.
 */
export function createChangeBatcher(notify: (paths: ChangedPaths) => void, quietMs: number, maxMs: number) {
  const pending = new Set<string>();
  let unknown = false;
  let quiet: ReturnType<typeof setTimeout> | undefined;
  let limit: ReturnType<typeof setTimeout> | undefined;

  const reset = () => {
    clearTimeout(quiet);
    clearTimeout(limit);
    quiet = limit = undefined;
    pending.clear();
    unknown = false;
  };
  const flush = () => {
    const paths = unknown ? undefined : Array.from(pending);
    reset();
    notify(paths);
  };
  return {
    add(paths: ChangedPaths) {
      if (paths) for (const path of paths) pending.add(path);
      else unknown = true;
      clearTimeout(quiet);
      quiet = setTimeout(flush, quietMs);
      limit ??= setTimeout(flush, maxMs);
    },
    cancel: reset,
  };
}
