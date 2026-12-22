import { useCallback, useSyncExternalStore } from "react";

const STORAGE_KEY = "asv.groupWorktrees";
const listeners = new Set<() => void>();

function read(): boolean {
  try {
    return localStorage.getItem(STORAGE_KEY) !== "0";
  } catch {
    return true;
  }
}

let enabled = read();

function update(next: boolean) {
  enabled = next;
  listeners.forEach((listener) => listener());
}

function onStorage(event: StorageEvent) {
  if (event.key === STORAGE_KEY) update(read());
}

function subscribe(listener: () => void) {
  if (listeners.size === 0) window.addEventListener("storage", onStorage);
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
    if (listeners.size === 0) window.removeEventListener("storage", onStorage);
  };
}

const snapshot = () => enabled;

/** Whether worktrees are shown under their repository (project page and
 *  sidebar alike). On by default; the choice is remembered. */
export function useWorktreeGrouping(): [boolean, (next: boolean) => void] {
  const value = useSyncExternalStore(subscribe, snapshot, snapshot);
  const setValue = useCallback((next: boolean) => {
    try {
      localStorage.setItem(STORAGE_KEY, next ? "1" : "0");
    } catch {
      // storage unavailable: the choice lasts for this window only
    }
    update(next);
  }, []);
  return [value, setValue];
}
