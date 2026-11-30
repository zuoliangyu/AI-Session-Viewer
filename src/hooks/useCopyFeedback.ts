import { useCallback, useEffect, useRef, useState } from "react";
import { copyTextToClipboard } from "../components/message/utils";

/**
 * Transient "copied" feedback for copy buttons that track which item was
 * copied (e.g. one row in a list). `markCopied(key)` shows the feedback for
 * `durationMs`; a repeated copy restarts the timer.
 */
export function useKeyedCopyFeedback<K>(durationMs = 2000) {
  const [copiedKey, setCopiedKey] = useState<K | null>(null);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => () => {
    if (timerRef.current) clearTimeout(timerRef.current);
  }, []);

  const markCopied = useCallback((key: K) => {
    setCopiedKey(key);
    if (timerRef.current) clearTimeout(timerRef.current);
    timerRef.current = setTimeout(() => {
      timerRef.current = null;
      setCopiedKey(null);
    }, durationMs);
  }, [durationMs]);

  return { copiedKey, markCopied };
}

/**
 * Transient "copied" feedback for a single copy button.
 * - `markCopied()` shows the feedback after the caller copied by itself.
 * - `copy(text)` copies via `copyTextToClipboard` and shows the feedback only
 *   when copying succeeded.
 */
export function useCopyFeedback(durationMs = 2000) {
  const { copiedKey, markCopied: markKey } = useKeyedCopyFeedback<true>(durationMs);
  const markCopied = useCallback(() => markKey(true), [markKey]);
  const copy = useCallback(async (text: string) => {
    const ok = await copyTextToClipboard(text);
    if (ok) markCopied();
    return ok;
  }, [markCopied]);

  return { copied: copiedKey === true, markCopied, copy };
}
