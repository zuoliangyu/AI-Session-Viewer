import { useTranslation } from "react-i18next";
import { useEffect, useState } from "react";
import { X, Wrench, Loader2, CheckCircle2, AlertTriangle } from "lucide-react";
import { api } from "../../services/api";
import type { ThinkingRepairMode, ThinkingRepairReport } from "../../types";
import { EscapeToClose } from "../common/EscapeToClose";

interface Props {
  source: string;
  filePath: string;
  title: string;
  onClose: () => void;
  /** Called after the transcript was rewritten. */
  onRepaired?: (report: ThinkingRepairReport) => void;
}

/**
 * Removes thinking blocks that make relays reject a resumed Claude session
 * ("each thinking block must contain thinking" / "Invalid signature in
 * thinking block"). Rewrites the transcript in place after a backup copy.
 */
export function RepairThinkingDialog({ source, filePath, title, onClose, onRepaired }: Props) {
  const { t } = useTranslation();
  const [mode, setMode] = useState<ThinkingRepairMode>("empty");
  const [preview, setPreview] = useState<ThinkingRepairReport | null>(null);
  const [loading, setLoading] = useState(true);
  const [applying, setApplying] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<ThinkingRepairReport | null>(null);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    setError(null);
    api.repairSessionThinking(source, filePath, mode, false)
      .then((report) => { if (alive) setPreview(report); })
      .catch((cause) => { if (alive) setError(cause instanceof Error ? cause.message : String(cause)); })
      .finally(() => { if (alive) setLoading(false); });
    return () => { alive = false; };
  }, [source, filePath, mode]);

  const handleApply = async () => {
    setApplying(true);
    setError(null);
    try {
      const report = await api.repairSessionThinking(source, filePath, mode, true);
      setResult(report);
      if (report.applied) onRepaired?.(report);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setApplying(false);
    }
  };

  const nothingToDo = !!preview && preview.blocksRemoved === 0;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50"
      onClick={(e) => { if (e.target === e.currentTarget && !applying) onClose(); }}
      role="dialog"
      aria-modal="true"
    >
      <EscapeToClose onClose={onClose} disabled={applying} />
      <div className="bg-card border border-border rounded-lg p-6 max-w-lg w-full mx-4 shadow-lg">
        <div className="flex items-center justify-between mb-4">
          <h3 className="text-lg font-semibold flex items-center gap-2">
            <Wrench className="w-4 h-4" />
            {t("修复 thinking 块")}</h3>
          <button aria-label={t("关闭")} onClick={onClose} disabled={applying} className="p-1 rounded hover:bg-accent transition-colors">
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="mb-4 text-sm">
          <p className="text-muted-foreground mb-1">{t("会话")}</p>
          <p className="font-medium line-clamp-2">{title}</p>
        </div>

        {result ? (
          <div className="mb-4 text-sm space-y-2">
            {result.applied ? (
              <>
                <div className="flex items-center gap-2 text-success">
                  <CheckCircle2 className="w-4 h-4" />
                  {t("已删除 {{blocks}} 个 thinking 块，现在可以重新续聊。", { blocks: result.blocksRemoved })}
                </div>
                {result.backupPath && (
                  <div className="text-xs text-muted-foreground">
                    <div>{t("原文件已备份到：")}</div>
                    <code className="block select-all break-all font-mono">{result.backupPath}</code>
                  </div>
                )}
              </>
            ) : (
              <div className="text-muted-foreground">{t("会话没有需要删除的 thinking 块，未做修改。")}</div>
            )}
          </div>
        ) : (
          <div className="mb-4 space-y-3 text-sm">
            <p className="text-xs text-muted-foreground">
              {t("切换供应商或中转站后续聊报 400（each thinking block must contain thinking、Invalid signature in thinking block）时使用。历史轮次的 thinking 不进入模型上下文，删除后对话内容不变。")}</p>
            <div className="space-y-1.5">
              <label className="flex items-start gap-2 cursor-pointer">
                <input type="radio" className="mt-1" checked={mode === "empty"} onChange={() => setMode("empty")} disabled={applying} />
                <span>
                  <span className="font-medium">{t("只删除空 thinking（推荐）")}</span>
                  <span className="block text-xs text-muted-foreground">{t("解决 each thinking block must contain thinking")}</span>
                </span>
              </label>
              <label className="flex items-start gap-2 cursor-pointer">
                <input type="radio" className="mt-1" checked={mode === "all"} onChange={() => setMode("all")} disabled={applying} />
                <span>
                  <span className="font-medium">{t("删除全部 thinking")}</span>
                  <span className="block text-xs text-muted-foreground">{t("解决 Invalid signature in thinking block；会话中的思考内容将不再显示")}</span>
                </span>
              </label>
            </div>
            <div className="rounded-md bg-muted/40 px-3 py-2 text-xs">
              {loading ? (
                <span className="flex items-center gap-2 text-muted-foreground"><Loader2 className="w-3.5 h-3.5 animate-spin" />{t("正在检查会话…")}</span>
              ) : preview ? (
                <div className="space-y-0.5">
                  <div>{t("空 thinking 块：{{empty}} 个；有内容的 thinking 块：{{other}} 个", { empty: preview.emptyThinkingBlocks, other: preview.otherThinkingBlocks })}</div>
                  <div className="text-muted-foreground">
                    {nothingToDo
                      ? t("当前模式下没有需要删除的块。")
                      : t("将删除 {{blocks}} 个块：移除 {{removed}} 行，修改 {{modified}} 行，重连 {{links}} 处父子关系。", {
                        blocks: preview.blocksRemoved,
                        removed: preview.linesRemoved,
                        modified: preview.linesModified,
                        links: preview.linksUpdated,
                      })}
                  </div>
                </div>
              ) : null}
            </div>
            <p className="flex items-start gap-1.5 text-xs text-warning">
              <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
              <span>{t("修复会直接改写会话文件，请先退出正在使用此会话的 Claude Code。原文件会先备份到应用数据目录的 repair-backups 文件夹。")}</span>
            </p>
          </div>
        )}

        {error && (
          <div className="mb-4 text-xs text-destructive bg-destructive/10 rounded-md p-2 break-all">{error}</div>
        )}

        <div className="flex justify-end gap-2">
          <button
            onClick={onClose}
            disabled={applying}
            className="px-4 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors"
          >
            {result ? t("关闭") : t("取消")}
          </button>
          {!result && (
            <button
              onClick={handleApply}
              disabled={applying || loading || !preview || nothingToDo}
              className="px-4 py-2 text-sm rounded-md bg-primary text-primary-foreground hover:bg-primary/90 transition-colors flex items-center gap-1.5 disabled:opacity-50"
            >
              {applying && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
              {applying ? t("修复中...") : t("备份并修复")}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
