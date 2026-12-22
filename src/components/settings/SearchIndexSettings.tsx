import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2 } from "lucide-react";
import { api } from "../../services/api";
import type { SearchIndexStatus } from "../../types";
import { errorText } from "../../utils/errors";

const buttonClass =
  "px-2 py-1 text-xs rounded border border-border bg-muted text-foreground hover:bg-accent/50 transition-colors disabled:opacity-50";

const formatMegabytes = (bytes: number) => `${(bytes / 1024 / 1024).toFixed(1)} MB`;

/** The optional full-text index behind the global search. */
export function SearchIndexSettings() {
  const { t } = useTranslation();
  const [status, setStatus] = useState<SearchIndexStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  // Kept until the next action: polling must not wipe a failure.
  const [actionError, setActionError] = useState<string | null>(null);
  // Raised by every action, so a poll sent before it can't restore old state.
  const versionRef = useRef(0);

  const loadStatus = useCallback(async () => {
    const version = versionRef.current;
    try {
      const next = await api.getSearchIndexStatus();
      if (version !== versionRef.current) return;
      setStatus(next);
      setLoadError(null);
    } catch (e) {
      if (version === versionRef.current) setLoadError(errorText(e));
    }
  }, []);

  useEffect(() => {
    void loadStatus();
  }, [loadStatus]);

  const enabled = status?.enabled ?? false;
  const building = status?.building ?? false;

  // The index is built in the background, by this or another process.
  useEffect(() => {
    if (!enabled || busy) return;
    const timer = window.setInterval(() => void loadStatus(), building ? 2000 : 10000);
    return () => window.clearInterval(timer);
  }, [enabled, busy, building, loadStatus]);

  const run = async (action: () => Promise<SearchIndexStatus>) => {
    versionRef.current += 1;
    setBusy(true);
    setActionError(null);
    try {
      setStatus(await action());
      setLoadError(null);
    } catch (e) {
      setActionError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const message = actionError ?? loadError ?? status?.lastError ?? null;

  return (
    <div className="p-4 space-y-4 text-sm">
      <section className="space-y-2 border-b border-border pb-4">
        <label className="flex items-center justify-between gap-3">
          <span className="font-medium text-foreground">{t("搜索索引")}</span>
          <input
            type="checkbox"
            className="accent-primary"
            checked={enabled}
            disabled={!status || busy}
            onChange={(event) => {
              const next = event.target.checked;
              void run(() => api.setSearchIndexEnabled(next));
            }}
          />
        </label>
        <p className="text-xs text-muted-foreground">
          {t("开启后在后台为所有会话建立全文索引，全局搜索不必再逐个读取文件。搜索结果与不开启时相同，索引完成前也可以正常搜索。")}
        </p>
        <p className="text-xs text-muted-foreground">
          {t("索引保存在本机的应用数据目录，包含会话文字的片段，体积约为会话文字量的 10%～25%。关闭后删除索引文件。")}
        </p>
      </section>

      {status?.enabled && (
        <section className="space-y-2">
          <div className="rounded-md border border-border bg-muted/40 px-3 py-2 text-xs space-y-1">
            <div className="flex items-center gap-1.5">
              {building && <Loader2 className="h-3 w-3 shrink-0 animate-spin" />}
              {status.paused
                ? t("索引已清除，点击「重建索引」重新建立")
                : building
                  ? t("正在建立索引…")
                  : t("索引已就绪")}
            </div>
            {!status.paused && (
              <div className="text-muted-foreground">
                {t("已索引 {{indexed}} / {{total}} 个会话", {
                  indexed: status.indexedSessions,
                  total: status.totalSessions,
                })}
              </div>
            )}
            {status.partialSessions > 0 && (
              <div className="text-muted-foreground">
                {t("其中 {{n}} 个会话只索引了一部分（内容过多或文件损坏），搜索时仍会读取原文件", {
                  n: status.partialSessions,
                })}
              </div>
            )}
            <div className="text-muted-foreground">
              {t("占用空间：{{size}}", { size: formatMegabytes(status.sizeBytes) })}
            </div>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <button type="button" className={buttonClass} disabled={busy} onClick={() => void run(api.rebuildSearchIndex)}>
              {t("重建索引")}
            </button>
            <button
              type="button"
              className={buttonClass}
              disabled={busy || status.paused}
              onClick={() => void run(api.clearSearchIndex)}
            >
              {t("清除索引")}
            </button>
          </div>
        </section>
      )}

      {message && (
        <p role="alert" className="text-xs text-destructive break-all">
          {message}
          {!status && (
            <button type="button" className="ml-2 underline" onClick={() => void loadStatus()}>{t("重试")}</button>
          )}
        </p>
      )}
    </div>
  );
}
