import { useMemo, useRef } from "react";
import { useShallow } from "zustand/react/shallow";
import { useChatStore } from "../stores/chatStore";
import { latestReply, messageText } from "../services/chatLifecycle";
import type { DisplayMessage } from "../types";

interface LatestReply {
  key: string;
  preview: string;
}

/** Newest finished reply on a session page, live or from history. */
export function useLatestReply(paneId: string, history: DisplayMessage[]): LatestReply | null {
  const { id, preview } = useChatStore(useShallow((state) => {
    const reply = latestReply(state.panes[paneId]?.messages ?? []);
    return { id: reply?.id ?? null, preview: reply?.preview ?? "" };
  }));
  const recorded = useMemo(() => {
    for (let index = history.length - 1; index >= 0; index--) {
      const message = history[index];
      if (message.role !== "assistant") continue;
      return { key: `${message.uuid ?? ""}:${message.timestamp}`, preview: messageText(message).slice(0, 80) };
    }
    return null;
  }, [history]);

  // Once history takes over a live reply it has another id, but is not new.
  const liveRef = useRef<LatestReply | null>(null);
  if (id !== null) {
    if (liveRef.current?.key !== id) liveRef.current = { key: id, preview };
    return liveRef.current;
  }
  return recorded && liveRef.current?.preview === recorded.preview ? liveRef.current : recorded;
}
