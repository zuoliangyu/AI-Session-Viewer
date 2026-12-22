import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { useState } from "react";
import { Loader2 } from "lucide-react";
import type { ProjectEntry } from "../../types";
import type { DeleteLevel } from "../../types";
import { EscapeToClose } from "../common/EscapeToClose";
import { errorText } from "../../utils/errors";

/** What deleting a project moves to the recycle bin. */
export function projectDeleteScope(source: string): string {
  return source === "claude"
    ? t("整个项目目录会移入回收站，包括会话、子代理记录、工具结果和 memory，可在回收站整体还原。")
    : t("会话会移入回收站，可在回收站还原。");
}

/** Extra clean-up for Claude Code projects; unlike the files, it is final. */
export function CleanConfigOption({ checked, disabled, onChange }: {
  checked: boolean;
  disabled: boolean;
  onChange: (checked: boolean) => void;
}) {
  const { t } = useTranslation();
  return (
    <label className="flex items-start gap-2 cursor-pointer mb-4 group">
      <input
        type="checkbox"
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
        disabled={disabled}
        className="mt-0.5 accent-destructive"
      />
      <span className="text-xs text-muted-foreground leading-relaxed">
        {t("同时清理 Claude Code 项目配置和收藏")}{checked && (
          <span className="block mt-1 text-warning">
            {t("将从 ~/.claude.json 移除项目配置，并删除相关收藏。这两项无法从回收站还原。")}</span>
        )}
      </span>
    </label>
  );
}

interface DeleteProjectDialogProps {
  project: ProjectEntry;
  /** 数据源；非 claude 时隐藏「清理 CC 配置」选项。 */
  source?: string;
  /** Listed worktrees of this repository; they are not deleted with it. */
  worktreeCount?: number;
  onConfirm: (level: DeleteLevel) => Promise<void>;
  onCancel: () => void;
}

export function DeleteProjectDialog({
  project,
  source = "claude",
  worktreeCount = 0,
  onConfirm,
  onCancel,
}: DeleteProjectDialogProps) {
  const { t } = useTranslation();
  const [deleting, setDeleting] = useState(false);
  const [withCcConfig, setWithCcConfig] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleConfirm = async () => {
    setDeleting(true);
    setError(null);
    try {
      await onConfirm(withCcConfig ? "withCcConfig" : "sessionOnly");
    } catch (err) {
      console.error("Failed to delete project:", err);
      setError(errorText(err));
    } finally {
      setDeleting(false);
    }
  };

  const displayName = project.alias ?? project.shortName;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/50" role="dialog" aria-modal="true" aria-label={t("确认删除工程")}>
      <EscapeToClose onClose={onCancel} disabled={deleting} />
      <div className="bg-card border border-border rounded-lg p-6 max-w-sm w-full mx-4 shadow-lg">
        <h3 className="text-lg font-semibold mb-2">{t("确认删除工程")}</h3>
        <p className="text-sm text-muted-foreground mb-1">
          {t("工程：")}<span className="font-medium text-foreground">{displayName}</span>
        </p>
        <p className="text-xs text-muted-foreground mb-4">
          {t("将删除{{v0}} 个会话记录", { v0: project.sessionCount })}
          <span className="mt-1 block">{projectDeleteScope(source)}</span>
          {worktreeCount > 0 && (
            <span className="mt-1 block">{t("它的 {{n}} 个工作树项目不会被删除。", { n: worktreeCount })}</span>
          )}
        </p>

        {source === "claude" && (
          <CleanConfigOption checked={withCcConfig} disabled={deleting} onChange={setWithCcConfig} />
        )}

        {error && (
          <p role="alert" className="mb-4 break-words text-xs text-destructive">{t("删除失败：{{message}}", { message: error })}</p>
        )}

        <div className="flex justify-end gap-2">
          <button
            autoFocus
            onClick={onCancel}
            disabled={deleting}
            className="px-4 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors"
          >
            {t("取消")}</button>
          <button
            onClick={handleConfirm}
            disabled={deleting}
            className="px-4 py-2 text-sm rounded-md bg-destructive text-destructive-foreground hover:bg-destructive/90 transition-colors flex items-center gap-1.5 disabled:opacity-50"
          >
            {deleting ? (
              <>
                <Loader2 className="w-3.5 h-3.5 animate-spin" />
                {t("删除中...")}</>
            ) : (
              error ? t("重试") : t("删除")
            )}
          </button>
        </div>
      </div>
    </div>
  );
}
