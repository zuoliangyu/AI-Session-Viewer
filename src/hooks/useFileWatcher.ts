import { useEffect } from "react";
import { useAppStore } from "../stores/appStore";
import { createChangeBatcher, notifyFileChanges } from "../services/fileChanges";
import { isRemoteNodeActive } from "../services/nodeConfig";
import { recordPerfDiagnostic } from "../utils/perfDiagnostics";

declare const __IS_TAURI__: boolean;
const FILE_CHANGE_DEBOUNCE_MS = 2_000;
const FILE_CHANGE_MAX_WAIT_MS = 4_000;
const RECONNECT_DELAY_MS = 5_000;

/**
 * In Tauri mode: use Tauri's event system (already handled by existing watcher).
 * In Web mode: connect to WebSocket at /ws for file change notifications.
 *
 * Debounces rapid file changes (e.g. multiple session deletions) to avoid
 * triggering excessive reloads.
 */
export function useFileWatcher() {
  const refreshInBackground = useAppStore((state) => state.refreshInBackground);

  useEffect(() => {
    const batcher = createChangeBatcher((changedPaths) => {
      recordPerfDiagnostic("watcher.refresh_dispatched", undefined, {
        knownPaths: changedPaths != null,
        changedPaths: changedPaths?.length ?? null,
      });
      void refreshInBackground(false, false, { reason: "file-watcher", changedPaths });
      notifyFileChanges(changedPaths);
    }, FILE_CHANGE_DEBOUNCE_MS, FILE_CHANGE_MAX_WAIT_MS);

    if (__IS_TAURI__ && !isRemoteNodeActive()) {
      let unlisten: (() => void) | undefined;
      let cancelled = false;
      import("@tauri-apps/api/event").then(({ listen }) => {
        listen<string[]>("fs-change", (event) => batcher.add(event.payload)).then((fn) => {
          if (cancelled) {
            fn();
            return;
          }
          unlisten = fn;
        });
      });
      return () => {
        cancelled = true;
        unlisten?.();
        batcher.cancel();
      };
    }

    let closing = false;
    let socket: WebSocket | null = null;
    let reconnectTimer: ReturnType<typeof setTimeout> | undefined;
    // Changes made while disconnected were never announced.
    let missedChanges = false;
    const reconnect = () => {
      missedChanges = true;
      reconnectTimer = setTimeout(connect, RECONNECT_DELAY_MS);
    };

    // Web mode: connect to WebSocket
    function connect() {
      import("../services/webApi")
        .then(async ({ connectFileWatcherWebSocket }) => {
          if (closing) return;
          const ws = await connectFileWatcherWebSocket();
          if (closing) {
            ws.close();
            return;
          }
          socket = ws;

          ws.onopen = () => {
            if (!missedChanges) return;
            missedChanges = false;
            void refreshInBackground(true, false, { reason: "file-watcher" });
            notifyFileChanges(undefined);
          };

          ws.onmessage = (event) => {
            try {
              const payload = JSON.parse(String(event.data)) as {
                type?: string;
                paths?: unknown;
              };
              batcher.add(Array.isArray(payload.paths)
                ? payload.paths.filter((path): path is string => typeof path === "string")
                : undefined);
            } catch {
              batcher.add(undefined);
            }
          };

          ws.onclose = () => {
            if (!closing) reconnect();
          };

          ws.onerror = () => {
            ws.close();
          };
        })
        .catch((error: unknown) => {
          if (closing) return;
          if (error instanceof Error && error.message === "Authentication required") return;
          reconnect();
        });
    }

    connect();

    return () => {
      closing = true;
      clearTimeout(reconnectTimer);
      batcher.cancel();
      socket?.close();
    };
  }, [refreshInBackground]);
}
