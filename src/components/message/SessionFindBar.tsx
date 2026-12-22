import { useEffect, useRef, useState, type RefObject } from "react";
import { ArrowDown, ArrowUp, Loader2, Search, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { api } from "../../services/api";
import { indexMatches, type FindSelection } from "../../services/sessionFind";
import { occurrenceAt, placeOf, type HitPlace } from "../../services/findPosition";
import { isImeKey } from "../../utils/keyboard";

interface Props {
  source: string;
  filePath: string;
  total: number;
  inputRef: RefObject<HTMLInputElement | null>;
  /** `silent`: the session grew, but the reader is still on the same hit. */
  onSelect: (selection: FindSelection | null, silent?: boolean) => void;
  onClose: () => void;
  jumpFailed: boolean;
}

const button = "rounded-md p-1.5 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-40";

export function SessionFindBar({ source, filePath, total, inputRef, onSelect, onClose, jumpFailed }: Props) {
  const { t } = useTranslation();
  const [query, setQuery] = useState("");
  const [details, setDetails] = useState(false);
  const [composing, setComposing] = useState(false);
  const [retry, setRetry] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [results, setResults] = useState<ReturnType<typeof indexMatches> | null>(null);
  const [position, setPosition] = useState(0);
  const pending = useRef<Promise<void> | null>(null);
  // The hit on screen and the size it was found in. Null until a search with
  // the current query succeeded.
  const found = useRef<{ total: number; place: HitPlace | null; unseen: boolean } | null>(null);
  const version = useRef(0);

  useEffect(() => {
    found.current = null;
    setResults(null);
    setError(null);
    setPosition(0);
    onSelect(null);
    return () => { version.current++; };
  }, [source, filePath, query, details, composing, retry, onSelect]);

  // `total` changes while the session is being written: search again without
  // clearing anything, and stay on the current hit.
  useEffect(() => {
    if (!query.trim() || composing || found.current?.total === total) return;
    let stale = false;
    const current = version.current;
    async function search() {
      try {
        const matches = await api.findInSession(source, filePath, query, details);
        // Only another query makes a result obsolete. A session that grew
        // meanwhile is searched again, but this result is worth showing.
        if (version.current !== current) return;
        const index = indexMatches(query, matches);
        const previous = found.current;
        const next = index.select(previous?.place ? occurrenceAt(matches, previous.place) : 0);
        found.current = {
          total, place: next && placeOf(next),
          unseen: previous !== null && next !== null && (previous.unseen || previous.place === null),
        };
        setResults(index);
        setError(null);
        setPosition(next?.occurrence ?? 0);
        onSelect(next, previous !== null);
      } catch (reason) {
        // Keep results that are merely incomplete.
        if (version.current === current && !found.current) setError(String(reason));
      }
    }
    // Serialize slow cold reads. Only the latest debounced query gets a turn.
    const timer = setTimeout(async () => {
      await pending.current;
      if (!stale) pending.current = search();
    }, found.current ? 1_000 : 250);
    return () => {
      stale = true;
      clearTimeout(timer);
    };
  }, [source, filePath, total, query, details, composing, retry, onSelect]);

  function move(delta: number) {
    // A first hit that turned up silently was not shown yet: go there first.
    const next = results?.select(position + (found.current?.unseen ? 0 : delta));
    if (!next) return;
    if (found.current) found.current = { ...found.current, place: placeOf(next), unseen: false };
    setPosition(next.occurrence);
    onSelect(next);
    inputRef.current?.focus();
  }

  const failed = error !== null || jumpFailed;
  return (
    <div role="search" aria-label={t("搜索当前对话")}
      className="flex shrink-0 flex-wrap items-center justify-end gap-x-3 gap-y-1 border-b border-border bg-card px-4 py-2 text-xs">
      <label className="flex cursor-pointer items-center gap-1.5 text-muted-foreground">
        <input type="checkbox" checked={details} onChange={(event) => setDetails(event.target.checked)} />
        {t("包含思考、工具调用和输出")}
      </label>
      <div className="flex min-w-0 max-w-full items-center gap-1 rounded-lg border border-border bg-background px-1 py-0.5 focus-within:border-primary">
        <Search className="ml-1 h-4 w-4 shrink-0 text-muted-foreground" />
        <input ref={inputRef} autoFocus value={query} spellCheck={false}
          placeholder={t("搜索当前对话")} aria-label={t("搜索当前对话")}
          className="min-w-0 w-48 flex-1 bg-transparent px-1 text-sm outline-none"
          onChange={(event) => setQuery(event.target.value)}
          onCompositionStart={() => setComposing(true)}
          onCompositionEnd={() => setComposing(false)}
          onKeyDown={(event) => {
            if (event.key !== "Enter" || composing || isImeKey(event.nativeEvent)) return;
            event.preventDefault();
            move(event.shiftKey ? -1 : 1);
          }}
        />
        <span aria-live="polite" className="shrink-0 whitespace-nowrap px-1 tabular-nums text-muted-foreground">
          {failed ? (
            <button className="text-destructive underline" title={error ?? t("消息定位失败")}
              onClick={() => setRetry((value) => value + 1)}>
              {error !== null ? t("搜索失败") : t("消息定位失败")} · {t("重试")}
            </button>
          ) : results ? (
            results.total ? `${position + 1} / ${results.total}` : t("无匹配")
          ) : query.trim() && !composing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : null}
        </span>
        <button type="button" className={button} disabled={!results?.total} onClick={() => move(-1)}
          title={t("上一处匹配 (Shift+Enter)")} aria-label={t("上一处匹配 (Shift+Enter)")}>
          <ArrowUp className="h-4 w-4" />
        </button>
        <button type="button" className={button} disabled={!results?.total} onClick={() => move(1)}
          title={t("下一处匹配 (Enter)")} aria-label={t("下一处匹配 (Enter)")}>
          <ArrowDown className="h-4 w-4" />
        </button>
        <button type="button" className={button} onClick={onClose}
          title={t("关闭搜索 (Esc)")} aria-label={t("关闭搜索 (Esc)")}>
          <X className="h-4 w-4" />
        </button>
      </div>
    </div>
  );
}
