import { useEffect, useLayoutEffect, useRef } from "react";
import { useChatStore, type ChatPaneState } from "../stores/chatStore";
import {
  historyContinuedElsewhere, historyHasCompletedTurn, liveHistoryStart, messageText, updateBaseline,
  type ChatHistorySnapshot, type LiveBaseline,
} from "../services/chatLifecycle";

const MAX_CATCH_UPS = 3;

/**
 * A completed reply stays visible until the historical message window owns it.
 *
 * Returns the first history index the pane already shows (null when it shows
 * nothing); callers must not render history from there on. `pane` is only read
 * once a turn has ended, so callers may omit it while streaming.
 *
 * `catchUp(from)` extends a window that fell behind the session's end, unless
 * it ends before `from`. It resolves to true when it loaded up to the end.
 */
export function useChatHistoryHandoff(
  paneId: string,
  pane: ChatPaneState | undefined,
  history: ChatHistorySnapshot,
  refresh: () => Promise<void>,
  catchUp?: (from: number, signal: AbortSignal) => Promise<boolean>,
): number | null {
  const historyRef = useRef(history);
  historyRef.current = history;
  const baselineRef = useRef<LiveBaseline | null>(null);
  const syncRef = useRef({ turnId: 0, runs: 0, busy: false, stoppedAt: -1 });
  const abortRef = useRef<AbortController | null>(null);

  useLayoutEffect(() => {
    const rememberTurn = () => {
      const current = useChatStore.getState().getPaneState(paneId);
      const previous = baselineRef.current;
      if (!current.turnId || current.messages.length === 0) {
        baselineRef.current = null;
        return;
      }
      if (previous?.turnId === current.turnId) return;
      const { total: known, source, filePath } = historyRef.current;
      // 0 also means "not loaded yet" or "failed to load": taking it as the
      // real size would hide the whole history once it arrives.
      const total = known === 0 ? null : known;
      const kept = previous && previous.source === source && previous.filePath === filePath ? previous : null;
      baselineRef.current = {
        turnId: current.turnId, source, filePath, total,
        liveTotal: kept ? kept.liveTotal : total,
        firstPrompt: kept?.firstPrompt ?? messageText(current.messages[0]),
        startedAt: kept?.startedAt ?? current.messages[0].timestamp,
      };
    };
    rememberTurn();
    const unsubscribe = useChatStore.subscribe(rememberTurn);
    return () => {
      unsubscribe();
      abortRef.current?.abort();
    };
  }, [paneId]);

  let baseline = baselineRef.current;
  if (baseline && (baseline.source !== history.source || baseline.filePath !== history.filePath)) baseline = null;
  if (baseline) baseline = baselineRef.current = updateBaseline(baseline, history);

  useEffect(() => {
    const baseline = baselineRef.current;
    if (!pane || pane.completion === null || !baseline || baseline.turnId !== pane.turnId) return;
    if (baseline.source !== history.source || baseline.filePath !== history.filePath) return;

    if (pane.completion === "success") {
      if (syncRef.current.turnId !== pane.turnId) {
        syncRef.current = { turnId: pane.turnId, runs: 0, busy: false, stoppedAt: -1 };
      }
      const sync = syncRef.current;
      const end = history.loadedStart + history.messages.length;
      const behind = end < history.total && baseline.total !== null && end >= baseline.total;
      if (!sync.busy && (sync.runs === 0 || (behind && sync.runs < MAX_CATCH_UPS && sync.stoppedAt !== end))) {
        const first = sync.runs === 0;
        sync.runs++;
        sync.busy = true;
        const controller = new AbortController();
        abortRef.current?.abort();
        abortRef.current = controller;
        // A turn longer than a background refresh may append leaves the window
        // behind the end. Any failure keeps the live content.
        void (async () => {
          try {
            if (first) await refresh();
            for (let run = 0; catchUp && run < MAX_CATCH_UPS && !controller.signal.aborted; run++) {
              const from = baselineRef.current?.total;
              if (from == null || !await catchUp(from, controller.signal) || controller.signal.aborted) break;
              await refresh();
            }
          } catch { /* the page shows failed requests itself */ }
          sync.busy = false;
          sync.stoppedAt = historyRef.current.loadedStart + historyRef.current.messages.length;
        })();
      }
    }

    const total = baseline.total;
    if (total === null || (!historyHasCompletedTurn(pane, history, total) &&
      !historyContinuedElsewhere(pane, history, total))) return;
    const current = useChatStore.getState().getPaneState(paneId);
    if (current.turnId === pane.turnId && current.completion === pane.completion) {
      useChatStore.getState().clearPane(paneId);
    }
  }, [paneId, pane, history.messages, history.total, history.loadedStart, history.loading, history.source, history.filePath, refresh, catchUp]);

  return baseline ? liveHistoryStart(history, baseline, pane) : null;
}
