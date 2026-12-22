import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router-dom";
import { AlertCircle, CheckCircle2, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { useAppStore } from "../../stores/appStore";

function Notice({ error, onDismiss, children }: { error: boolean; onDismiss: () => void; children: ReactNode }) {
  const { t } = useTranslation();
  const Icon = error ? AlertCircle : CheckCircle2;
  return (
    <div role={error ? "alert" : "status"} className="flex items-start gap-2 border-b border-border bg-card px-4 py-2 text-xs text-foreground">
      <Icon className={`mt-0.5 h-3.5 w-3.5 shrink-0 ${error ? "text-destructive" : "text-success"}`} aria-hidden />
      <div className="min-w-0 flex-1 break-words">{children}</div>
      <button type="button" onClick={onDismiss} aria-label={t("关闭提示")} title={t("关闭提示")} className="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground">
        <X className="h-3.5 w-3.5" />
      </button>
    </div>
  );
}

/** Results of actions that can be started from several pages, kept above the
 *  page until dismissed. */
export function ActionNotices() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { bookmarkActionError, dismissBookmarkActionError, projectDeleteNotice, setProjectDeleteNotice } = useAppStore(
    useShallow((state) => ({
      bookmarkActionError: state.bookmarkActionError,
      dismissBookmarkActionError: state.dismissBookmarkActionError,
      projectDeleteNotice: state.projectDeleteNotice,
      setProjectDeleteNotice: state.setProjectDeleteNotice,
    })),
  );
  const results = projectDeleteNotice?.results ?? [];
  const warnings = results.flatMap((result) => result.cleanupWarnings ?? []);
  return (
    <>
      {bookmarkActionError && (
        <Notice error onDismiss={dismissBookmarkActionError}>
          {bookmarkActionError.action === "add"
            ? t("添加收藏失败：{{message}}", { message: bookmarkActionError.message })
            : t("取消收藏失败：{{message}}", { message: bookmarkActionError.message })}
        </Notice>
      )}
      {projectDeleteNotice && (
        <Notice error={warnings.length > 0} onDismiss={() => setProjectDeleteNotice(null)}>
          {t("已将 {{projects}} 个工程（{{sessions}} 个会话）移入回收站。", {
            projects: results.length,
            sessions: results.reduce((sum, result) => sum + result.sessionsDeleted, 0),
          })}{" "}
          <button type="button" className="underline" onClick={() => navigate("/recyclebin")}>{t("打开回收站")}</button>
          {projectDeleteNotice.withCleanup && (
            <p className="mt-0.5 text-muted-foreground">
              {t("额外清理：移除 {{config}} 个项目配置、{{bookmarks}} 条收藏。", {
                config: results.filter((result) => result.configCleaned).length,
                bookmarks: results.reduce((sum, result) => sum + result.bookmarksRemoved, 0),
              })}
              {/* An older remote node reports 0 without saying why. */}
              {results.some((result) => !result.cleanupWarnings && (!result.configCleaned || result.bookmarksRemoved === 0)) &&
                t("未移除的部分可能本来就没有记录，也可能清理未成功。")}
            </p>
          )}
          {warnings.length > 0 && (
            <ul className="mt-1 max-h-24 overflow-y-auto text-destructive">
              {warnings.map((warning, index) => <li key={index}>{warning}</li>)}
            </ul>
          )}
        </Notice>
      )}
    </>
  );
}
