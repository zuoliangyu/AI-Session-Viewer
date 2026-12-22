import { useCallback, useEffect } from "react";
import { useChatStore } from "../stores/chatStore";
import { chatCompletionSucceeded } from "../services/chatLifecycle";
import { isRemoteNodeActive } from "../services/nodeConfig";
import { subscribeToChatWebSocketMessages } from "../services/webApi";
import { isActualChatError } from "../components/chat/chatError";

declare const __IS_TAURI__: boolean;
const USE_TAURI_TRANSPORT = __IS_TAURI__ && !isRemoteNodeActive();

function handlePaneWebChatMessage(
  paneId: string,
  targetStreamId: string | null | undefined,
  turnId: number,
  rawMessage: string,
  historyShown = false,
): void {
  const {
    addStreamLineToPane,
    getPaneState,
    setPaneError,
    setPaneStreaming,
    completePane,
  } = useChatStore.getState();

  try {
    const data = JSON.parse(rawMessage);
    const type = typeof data?.type === "string" ? data.type : "";
    const payload =
      typeof data?.data === "string"
        ? data.data
        : typeof data?.payload === "string"
          ? data.payload
          : "";
    const eventSessionId =
      typeof data?.sessionId === "string"
        ? data.sessionId
        : typeof data?.session_id === "string"
          ? data.session_id
          : null;
    const pane = getPaneState(paneId);
    if (pane.turnId !== turnId || pane.completion !== null) return;
    const routingKey = pane.streamId ?? targetStreamId ?? null;

    // Strict per-stream routing: a frame must carry our routing key (the
    // server tags every frame with sessionId) and our pane must have one to
    // compare against, so panes sharing the socket never mix.
    if (!eventSessionId || !routingKey || eventSessionId !== routingKey) return;

    if (type === "output" || type === "chunk") {
      if (payload && pane.isStreaming) addStreamLineToPane(paneId, payload, { historyShown });
      return;
    }

    // Codex resume: the earlier turns, for pages that don't list them.
    if (type === "history") {
      if (pane.isStreaming) addStreamLineToPane(paneId, rawMessage, { historyShown });
      return;
    }

    if (type === "error" || type === "auth_required") {
      if (type === "auth_required") {
        setPaneStreaming(paneId, false);
        window.dispatchEvent(new CustomEvent("asv-auth-required"));
      }
      if (payload && isActualChatError(payload)) {
        setPaneError(paneId, payload);
      }
      return;
    }

    if (type === "complete" || type === "done") {
      completePane(paneId, routingKey, turnId, chatCompletionSucceeded(data));
    }
  } catch {
    // ignore non-JSON frames
  }
}

/**
 * Feeds one pane from its chat stream. `streamIdOverride` (the URL's session
 * id) is used until a live turn sets the pane's own stream id. Set
 * `historyShown` when the page already lists the session's earlier messages.
 */
export function usePaneChatStream(
  paneId: string,
  streamIdOverride: string | null | undefined,
  historyShown = false,
) {
  const turnId = useChatStore((state) => state.panes[paneId]?.turnId ?? 0);
  const paneStreamId = useChatStore(
    useCallback((state) => state.panes[paneId]?.streamId ?? null, [paneId])
  );
  const targetStreamId = paneStreamId ?? streamIdOverride ?? null;

  useEffect(() => {
    if (!targetStreamId) return;
    if (!USE_TAURI_TRANSPORT) {
      return subscribeToChatWebSocketMessages((rawMessage) => {
        handlePaneWebChatMessage(paneId, targetStreamId, turnId, rawMessage, historyShown);
      });
    }

    let cancelled = false;
    const unlisteners: Array<() => void> = [];
    const isCurrentTurn = () => {
      const pane = useChatStore.getState().getPaneState(paneId);
      return !cancelled && pane.turnId === turnId && pane.streamId === targetStreamId && pane.completion === null;
    };
    const setup = async () => {
      const { listen } = await import("@tauri-apps/api/event");
      const subscribe = async (event: string, handle: (payload: string) => void) => {
        if (cancelled) return;
        const unlisten = await listen<string>(`${event}:${targetStreamId}`, ({ payload }) => {
          if (isCurrentTurn()) handle(payload);
        });
        if (cancelled) unlisten();
        else unlisteners.push(unlisten);
      };
      const { addStreamLineToPane, completePane, setPaneError } = useChatStore.getState();
      await subscribe("chat-output", (payload) => addStreamLineToPane(paneId, payload, { historyShown }));
      await subscribe("chat-error", (payload) => {
        if (payload && isActualChatError(payload)) setPaneError(paneId, payload);
      });
      await subscribe("chat-complete", (payload) => {
        completePane(paneId, targetStreamId, turnId, chatCompletionSucceeded(payload));
      });
    };
    void setup();

    return () => {
      cancelled = true;
      for (const unlisten of unlisteners) unlisten();
    };
  }, [paneId, targetStreamId, turnId, historyShown]);
}
