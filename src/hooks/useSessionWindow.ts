import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../services/api";
import { changesInclude, subscribeToFileChanges } from "../services/fileChanges";
import { extendOlder, extendToTail, type SessionWindow } from "../services/sessionWindow";
import { errorText } from "../utils/errors";

const PAGE_SIZE = 50;
const EMPTY: SessionWindow = { messages: [], loadedStart: 0, total: 0 };

/** Messages of a session shown outside the main view, kept up to date. */
export function useSessionWindow(source: string, filePath: string) {
  const [window, setWindow] = useState(EMPTY);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [olderFailed, setOlderFailed] = useState(false);
  const windowRef = useRef(EMPTY);
  const versionRef = useRef(0);
  // One request at a time: each one extends the result of the previous one.
  const queueRef = useRef<Promise<void>>(Promise.resolve());

  const enqueue = useCallback((task: (isCurrent: () => boolean) => Promise<void>) => {
    const version = versionRef.current;
    const isCurrent = () => versionRef.current === version;
    const run = queueRef.current.then(async () => {
      if (isCurrent()) await task(isCurrent);
    });
    queueRef.current = run.catch(() => {});
    return run;
  }, []);
  const apply = useCallback((next: SessionWindow) => {
    windowRef.current = next;
    setWindow(next);
  }, []);
  const readRange = useCallback(
    (start: number, end: number) => api.getMessagesRange(source, filePath, start, end),
    [source, filePath],
  );
  const readTail = useCallback(async (): Promise<SessionWindow> => {
    const page = await api.getMessages(source, filePath, 0, PAGE_SIZE, true);
    return { messages: page.messages, loadedStart: Math.max(0, page.total - page.messages.length), total: page.total };
  }, [source, filePath]);

  const reload = useCallback(() => {
    setLoading(true);
    setError(null);
    return enqueue(async (isCurrent) => {
      try {
        const next = await readTail();
        if (isCurrent()) apply(next);
      } catch (reason) {
        if (isCurrent()) setError(errorText(reason));
      } finally {
        if (isCurrent()) setLoading(false);
      }
    });
  }, [apply, enqueue, readTail]);

  const loadOlder = useCallback(() => {
    setLoading(true);
    setOlderFailed(false);
    return enqueue(async (isCurrent) => {
      try {
        const next = await extendOlder(windowRef.current, readRange, PAGE_SIZE);
        if (isCurrent()) apply(next);
      } catch {
        if (isCurrent()) setOlderFailed(true);
      } finally {
        if (isCurrent()) setLoading(false);
      }
    });
  }, [apply, enqueue, readRange]);

  /** Read what was appended. Rejects when that fails; the window is kept. */
  const refresh = useCallback(() => enqueue(async (isCurrent) => {
    const next = await extendToTail(windowRef.current, readRange) ?? await readTail();
    if (!isCurrent()) return;
    if (next !== windowRef.current) apply(next);
    setError(null);
  }), [apply, enqueue, readRange, readTail]);

  useEffect(() => {
    versionRef.current++;
    apply(EMPTY);
    setOlderFailed(false);
    void reload();
    return () => { versionRef.current++; };
  }, [apply, reload]);

  useEffect(() => subscribeToFileChanges((paths) => {
    if (changesInclude(paths, filePath)) void refresh().catch(() => {});
  }), [filePath, refresh]);

  return { ...window, loading, error, olderFailed, reload, loadOlder, refresh };
}
