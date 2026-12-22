import { useMemo, useRef } from "react";
import type { DisplayMessage } from "../types";

/** History without the part the live area shows. Keeps the array while only
 *  hidden messages are appended, so the thread doesn't render again. */
export function useVisibleHistory(messages: DisplayMessage[], loadedStart: number, liveStart: number | null) {
  const previousRef = useRef(messages);
  const visible = useMemo(() => {
    if (liveStart === null || liveStart >= loadedStart + messages.length) return messages;
    const kept = messages.slice(0, Math.max(0, liveStart - loadedStart));
    const previous = previousRef.current;
    return previous.length === kept.length && kept.every((message, index) => message === previous[index])
      ? previous : kept;
  }, [messages, loadedStart, liveStart]);
  previousRef.current = visible;
  return visible;
}
