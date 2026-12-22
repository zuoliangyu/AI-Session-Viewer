import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { AlertTriangle, Trash2 } from "lucide-react";
import { api } from "../../services/api";
import { useAppStore } from "../../stores/appStore";
import type { UsageLedgerStatus } from "../../types";
import { formatDateTime } from "../../utils/dateTime";
import { errorText } from "../../utils/errors";
import { EscapeToClose } from "../common/EscapeToClose";

const formatMegabytes = (bytes: number) => `${(bytes / 1024 / 1024).toFixed(1)} MB`;

/** The record that keeps the usage of sessions whose files are gone. */
export function UsageLedgerSettings() {
  const { t } = useTranslation();
  const timeZone = useAppStore((state) => state.timeZone);
  const invalidateUsage = useAppStore((state) => state.invalidateUsage);
  const [status, setStatus] = useState<UsageLedgerStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = useCallback(async (action: () => Promise<UsageLedgerStatus>) => {
    setBusy(true);
    setError(null);
    try {
      setStatus(await action());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }, []);

  useEffect(() => {
    void run(() => api.getUsageLedgerStatus());
  }, [run]);

  const message = error ?? status?.error ?? null;

  return (
    <div className="p-4 space-y-4 text-sm">
      <section className="space-y-1.5 border-b border-border pb-4">
        <h3 className="font-medium text-foreground">{t("用量记录")}</h3>
        <p className="text-xs text-muted-foreground">
          {t("各 CLI 会清理旧会话。应用把统计过的用量另存一份，会话文件消失后，统计页仍计入它的请求和花费。只记录 Token 数、模型、时间、项目和会话 ID 等，不保存对话内容；费用始终按当前价格计算。")}
        </p>
        {status?.available && (
          <div className="rounded-md border border-border bg-muted/40 px-3 py-2 text-xs space-y-1">
            <div>
              {t("已记录 {{sessions}} 个会话、{{requests}} 次请求", {
                sessions: status.sessionCount.toLocaleString(),
                requests: status.requestCount.toLocaleString(),
              })}
            </div>
            <div>
              {t("其中源文件已删除：{{sessions}} 个会话、{{requests}} 次请求", {
                sessions: status.deletedSessionCount.toLocaleString(),
                requests: status.deletedRequestCount.toLocaleString(),
              })}
            </div>
            <div className="text-muted-foreground">
              {t("占用空间：{{size}}", { size: formatMegabytes(status.sizeBytes) })}
            </div>
            {status.createdAt && (
              <div className="text-muted-foreground">
                {t("记录始于 {{time}}，在此之前已删除的会话无法找回", {
                  time: formatDateTime(status.createdAt, timeZone, "minute"),
                })}
              </div>
            )}
          </div>
        )}
        {status && status.preservedFiles.length > 0 && (
          <p className="text-xs text-warning break-all">
            {t("以下损坏的旧记录已保留在应用数据目录，不再计入统计：{{files}}", { files: status.preservedFiles.join(", ") })}
          </p>
        )}
      </section>

      <section className="space-y-2 border-b border-border pb-4">
        <label className="flex items-center justify-between gap-3">
          <span className="font-medium text-foreground">{t("删除会话时同时删除用量")}</span>
          <input
            type="checkbox"
            className="accent-primary"
            checked={status?.deleteWithSession ?? false}
            disabled={!status || busy}
            onChange={(event) => {
              const enabled = event.target.checked;
              void run(() => api.setUsageLedgerDeleteWithSession(enabled));
            }}
          />
        </label>
        <p className="text-xs text-muted-foreground">
          {t("默认关闭：在应用中删除会话、永久删除或清空回收站，都不影响统计。开启后，执行这些操作时一并删除对应用量；从回收站还原会话时，用量随文件恢复。CLI 自行清理的会话始终保留用量。")}
        </p>
      </section>

      <section className="space-y-2">
        <button
          type="button"
          onClick={() => setConfirmClear(true)}
          disabled={busy || !status?.available || status.deletedRequestCount === 0}
          className="flex items-center gap-1 px-2 py-1 text-xs rounded border border-border bg-muted text-foreground hover:bg-accent/50 transition-colors disabled:opacity-50"
        >
          <Trash2 className="w-3 h-3" />
          {t("清除已删除会话的用量记录")}
        </button>
        <p className="text-xs text-muted-foreground">
          {t("只清除源文件已不存在的部分，仍在的会话不受影响。")}
        </p>
        {message && (
          <p role="alert" className="text-xs text-destructive break-all">
            {message}
            {!status && !busy && (
              <button type="button" className="ml-2 underline" onClick={() => void run(() => api.getUsageLedgerStatus())}>{t("重试")}</button>
            )}
          </p>
        )}
      </section>

      {confirmClear && status && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50"
          onClick={() => setConfirmClear(false)}
          role="dialog"
          aria-modal="true"
          aria-label={t("清除已删除会话的用量记录")}
        >
          <EscapeToClose onClose={() => setConfirmClear(false)} />
          <div
            className="bg-card border border-border rounded-lg p-6 max-w-sm w-full mx-4 shadow-lg"
            onClick={(event) => event.stopPropagation()}
          >
            <div className="flex items-center gap-2 mb-3">
              <AlertTriangle className="w-5 h-5 text-destructive shrink-0" />
              <h3 className="workspace-page-title">{t("清除已删除会话的用量记录")}</h3>
            </div>
            <p className="text-sm text-muted-foreground mb-3">
              {t("将清除 {{sessions}} 个已删除会话的 {{requests}} 次请求，统计中的历史花费会随之减少，此操作无法撤销。回收站中的会话也包括在内，还原后重新计入。", {
                sessions: status.deletedSessionCount.toLocaleString(),
                requests: status.deletedRequestCount.toLocaleString(),
              })}
            </p>
            <p className="text-sm text-muted-foreground mb-5">
              {t("如果会话存放在外接盘或网络盘，请先确认它已连接，否则其中的会话也会被当作已删除。")}
            </p>
            <div className="flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setConfirmClear(false)}
                className="px-4 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors"
              >
                {t("取消")}
              </button>
              <button
                type="button"
                onClick={() => {
                  setConfirmClear(false);
                  void run(async () => {
                    const next = await api.clearDeletedUsage();
                    invalidateUsage();
                    return next;
                  });
                }}
                className="px-4 py-2 text-sm rounded-md bg-destructive text-destructive-foreground hover:bg-destructive/90 transition-colors"
              >
                {t("清除")}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
