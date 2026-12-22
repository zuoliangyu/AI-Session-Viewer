import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../services/api";
import type { QuestionIndexEntry } from "../types";
import { errorText } from "../utils/errors";

const REFRESH_DEBOUNCE_MS = 1_000;
const NO_QUESTIONS: QuestionIndexEntry[] = [];

/**
 * Questions of a session. Loaded with it and again when the session grows; the
 * previous list stays until the new one has arrived.
 */
export function useQuestionIndex(source: string, filePath: string, total: number) {
  const key = `${source}:${filePath}`;
  const [loaded, setLoaded] = useState<{ key: string; entries: QuestionIndexEntry[] } | null>(null);
  const [failure, setFailure] = useState<{ key: string; message: string } | null>(null);
  const requestRef = useRef(0);
  const indexedTotalRef = useRef(0);

  const load = useCallback(() => {
    if (!filePath) return;
    const request = ++requestRef.current;
    api.getQuestionIndex(source, filePath).then(
      (entries) => {
        if (request !== requestRef.current) return;
        setLoaded({ key, entries });
        setFailure(null);
      },
      (error: unknown) => {
        if (request !== requestRef.current) return;
        console.error("Failed to load question index:", error);
        setFailure({ key, message: errorText(error) });
      },
    );
  }, [key, source, filePath]);

  useEffect(() => {
    indexedTotalRef.current = 0;
    load();
    return () => { requestRef.current++; };
  }, [load]);

  useEffect(() => {
    if (total === 0) {
      // Another session is loading.
      indexedTotalRef.current = 0;
      return;
    }
    if (total === indexedTotalRef.current) return;
    if (indexedTotalRef.current === 0) {
      // The first known size belongs to the request made on opening.
      indexedTotalRef.current = total;
      return;
    }
    const timer = setTimeout(() => {
      indexedTotalRef.current = total;
      load();
    }, REFRESH_DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [total, load]);

  return {
    questions: loaded?.key === key ? loaded.entries : NO_QUESTIONS,
    error: failure?.key === key ? failure.message : null,
    reload: load,
  };
}
