import { useTranslation } from "react-i18next";
import { useEffect, useState } from "react";
import {
  X,
  FileOutput,
  Loader2,
  CheckCircle2,
  AlertTriangle,
  Info,
  Copy,
  Check,
  Download,
  FileText,
  Eye,
  EyeOff,
} from "lucide-react";
import { api } from "../../services/api";
import { saveExport } from "../../services/exportHelpers";
import { copyTextToClipboard } from "../message/utils";
import type { HandoffReport } from "../../types";
import { EscapeToClose } from "../common/EscapeToClose";

interface Props {
  source: string;
  filePath: string;
  title: string;
  onClose: () => void;
}

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  if (bytes >= 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${bytes} B`;
}

/**
 * Read-only handoff context extraction dialog.
 *
 * Inspects completeness (dual-log merge, FTS fallback, truncated/missing steps,
 * malformed lines, Antigravity Brain Markdown artifacts), lets the user toggle
 * slimming, secret redaction, distillation prompt, and artifacts, then copies
 * or saves the rendered Markdown bundle.
 */
export function HandoffContextDialog({ source, filePath, title, onClose }: Props) {
  const { t } = useTranslation();
  const [slim, setSlim] = useState(true);
  const [redactSecrets, setRedactSecrets] = useState(true);
  const [includePrompt, setIncludePrompt] = useState(true);
  const [selectedArtifacts, setSelectedArtifacts] = useState<Set<string>>(new Set());
  const [preview, setPreview] = useState<HandoffReport | null>(null);
  const [rendered, setRendered] = useState<HandoffReport | null>(null);
  const [showMarkdown, setShowMarkdown] = useState(false);
  const [loading, setLoading] = useState(true);
  const [busyAction, setBusyAction] = useState<"preview" | "copy" | "save" | null>(null);
  const [copied, setCopied] = useState(false);
  const [savedNotice, setSavedNotice] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    setError(null);
    setRendered(null);
    setShowMarkdown(false);
    api
      .extractHandoffContext({
        source,
        filePath,
        slim: true,
        redactSecrets: true,
        includePrompt: false,
        includeArtifacts: null,
        render: false,
      })
      .then((report) => {
        if (!alive) return;
        setPreview(report);
        setSelectedArtifacts(new Set(report.availableArtifacts.map((item) => item.name)));
      })
      .catch((cause) => {
        if (alive) setError(cause instanceof Error ? cause.message : String(cause));
      })
      .finally(() => {
        if (alive) setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [source, filePath]);

  const invalidateRendered = () => {
    setRendered(null);
  };

  const toggleArtifact = (name: string) => {
    setSelectedArtifacts((prev) => {
      const next = new Set(prev);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
    invalidateRendered();
  };

  const toggleAllArtifacts = () => {
    if (!preview) return;
    if (selectedArtifacts.size === preview.availableArtifacts.length) {
      setSelectedArtifacts(new Set());
    } else {
      setSelectedArtifacts(new Set(preview.availableArtifacts.map((item) => item.name)));
    }
    invalidateRendered();
  };

  const ensureRendered = async (): Promise<HandoffReport | null> => {
    if (rendered?.markdown != null) return rendered;
    const report = await api.extractHandoffContext({
      source,
      filePath,
      slim,
      redactSecrets,
      includePrompt,
      includeArtifacts: Array.from(selectedArtifacts),
      render: true,
    });
    setRendered(report);
    return report;
  };

  const handleTogglePreview = async () => {
    if (showMarkdown && rendered?.markdown != null) {
      setShowMarkdown(false);
      return;
    }
    setBusyAction("preview");
    setError(null);
    try {
      const report = await ensureRendered();
      if (report?.markdown != null) {
        setShowMarkdown(true);
      }
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusyAction(null);
    }
  };

  const handleCopy = async () => {
    setBusyAction("copy");
    setError(null);
    try {
      const report = await ensureRendered();
      if (!report?.markdown) return;
      const ok = await copyTextToClipboard(report.markdown);
      if (!ok) {
        setError(t("复制到剪贴板失败，请改用「保存为 .md」导出。"));
        return;
      }
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusyAction(null);
    }
  };

  const handleSave = async () => {
    setBusyAction("save");
    setError(null);
    try {
      const report = await ensureRendered();
      if (!report?.markdown) return;
      // The report's title is redacted like the document; the `title` prop is not.
      const saved = await saveExport(report.markdown, report.title, "markdown", "_handoff");
      if (saved) {
        setSavedNotice(true);
        setTimeout(() => setSavedNotice(false), 2500);
      }
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusyAction(null);
    }
  };

  const busy = busyAction !== null;
  const hasWarnings =
    !!preview &&
    (preview.usedFtsFallback ||
      preview.malformedLines > 0 ||
      preview.truncatedSteps.length > 0 ||
      preview.missingStepRanges.length > 0);

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50"
      onClick={(e) => {
        if (e.target === e.currentTarget && !busy) onClose();
      }}
      role="dialog"
      aria-modal="true"
    >
      <EscapeToClose onClose={onClose} disabled={busy} />
      <div className="bg-card border border-border rounded-lg p-6 max-w-2xl w-full mx-4 shadow-lg max-h-[85vh] flex flex-col">
        <div className="flex items-center justify-between mb-3 shrink-0">
          <h3 className="text-lg font-semibold flex items-center gap-2">
            <FileOutput className="w-4 h-4" />
            {t("提取交接上下文")}
          </h3>
          <button
            type="button"
            aria-label={t("关闭")}
            onClick={onClose}
            disabled={busy}
            className="p-1 rounded hover:bg-accent transition-colors"
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="mb-3 text-sm shrink-0">
          <p className="font-medium line-clamp-2">{title}</p>
          <p className="text-xs text-muted-foreground mt-1">
            {t("只读提取旧会话与现成产物，不会修改任何原始会话文件或数据库。")}
          </p>
        </div>

        <div className="flex-1 overflow-y-auto space-y-4 pr-1 text-sm">
          {/* Data sources & integrity report */}
          <div className="rounded-md bg-muted/40 border border-border/60 px-3.5 py-2.5 text-xs space-y-1.5">
            {loading ? (
              <span className="flex items-center gap-2 text-muted-foreground">
                <Loader2 className="w-3.5 h-3.5 animate-spin" />
                {t("正在检查数据源与完整性…")}
              </span>
            ) : preview ? (
              <>
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="font-medium text-foreground">
                    {t("数据源与完整性报告")}
                  </span>
                  <span className="text-muted-foreground tabular-nums">
                    {t("{{messages}} 条消息 · 约 {{turns}} 轮提问", {
                      messages: preview.messageCount,
                      turns: preview.turnCount,
                    })}
                  </span>
                </div>
                {preview.sources.length > 0 && (
                  <div className="flex flex-wrap gap-1.5 pt-0.5">
                    {preview.sources.map((src) => (
                      <span
                        key={`${src.kind}:${src.name}`}
                        className="inline-flex items-center gap-1 rounded bg-background/80 border border-border/60 px-2 py-0.5 font-mono text-[11px] text-muted-foreground"
                      >
                        {src.name}
                        <span className="opacity-70">({formatBytes(src.sizeBytes)})</span>
                      </span>
                    ))}
                  </div>
                )}
                {preview.mergedCompanion && (
                  <div className="flex items-start gap-1.5 text-foreground/90">
                    <CheckCircle2 className="w-3.5 h-3.5 shrink-0 mt-0.5 text-success" />
                    <span>
                      {t("已对齐合并双转录日志（互补恢复 {{steps}} 步）。", {
                        steps: preview.companionRecoveredSteps,
                      })}
                    </span>
                  </div>
                )}
                {preview.usedFtsFallback && (
                  <div className="flex items-start gap-1.5 text-warning">
                    <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                    <span>
                      {t("原始 JSONL 缺失或为空，已从 conversation_summaries.db 的 conversations_fts 索引只读兜底恢复（可能不含工具明细与原始时间戳）。")}
                    </span>
                  </div>
                )}
                {preview.malformedLines > 0 && (
                  <div className="flex items-start gap-1.5 text-warning">
                    <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                    <span>
                      {t("已跳过 {{count}} 行无法解析的损坏 JSON 记录。", {
                        count: preview.malformedLines,
                      })}
                    </span>
                  </div>
                )}
                {preview.truncatedSteps.length > 0 && (
                  <div className="flex items-start gap-1.5 text-warning">
                    <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                    <span>
                      {t("合并后仍有 {{count}} 步包含截断字段：{{steps}}", {
                        count: preview.truncatedSteps.length,
                        steps: preview.truncatedSteps.slice(0, 12).join(", "),
                      })}
                    </span>
                  </div>
                )}
                {preview.missingStepRanges.length > 0 && (
                  <div className="flex items-start gap-1.5 text-warning">
                    <AlertTriangle className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                    <span>
                      {t("检测到缺失或跳过的步骤区间：{{ranges}}", {
                        ranges: preview.missingStepRanges.slice(0, 10).join("、"),
                      })}
                    </span>
                  </div>
                )}
                {!hasWarnings && preview.integrityChecked === false && (
                  <div className="flex items-start gap-1.5 text-muted-foreground">
                    <Info className="w-3.5 h-3.5 shrink-0 mt-0.5" />
                    <span>{t("未能完成底层逐行完整性检查，无法确认是否存在损坏行。")}</span>
                  </div>
                )}
                {!hasWarnings && preview.integrityChecked !== false && (
                  <div className="flex items-center gap-1.5 text-success">
                    <CheckCircle2 className="w-3.5 h-3.5 shrink-0" />
                    <span>{t("转录日志完整，未发现损坏行或截断步骤。")}</span>
                  </div>
                )}
              </>
            ) : null}
          </div>

          {/* Extraction options */}
          <div className="space-y-2">
            <label className="flex items-start gap-2.5 cursor-pointer">
              <input
                type="checkbox"
                className="mt-1 accent-primary"
                checked={slim}
                onChange={(e) => {
                  setSlim(e.target.checked);
                  invalidateRendered();
                }}
                disabled={busy}
              />
              <span>
                <span className="font-medium block">{t("瘦身过滤噪声")}</span>
                <span className="text-xs text-muted-foreground block">
                  {t("过滤冗长终端输出、重复报错、思考过程与外层 XML 包装，保留提问、关键结论与工具变动摘要")}
                </span>
              </span>
            </label>

            <label className="flex items-start gap-2.5 cursor-pointer">
              <input
                type="checkbox"
                className="mt-1 accent-primary"
                checked={redactSecrets}
                onChange={(e) => {
                  setRedactSecrets(e.target.checked);
                  invalidateRendered();
                }}
                disabled={busy}
              />
              <span>
                <span className="font-medium block">{t("敏感信息脱敏")}</span>
                <span className="text-xs text-muted-foreground block">
                  {t("自动替换常见 API Key、Token、Bearer 凭据、私钥块与连接串密码")}
                </span>
                <span className="text-xs text-warning block">
                  {t("自动脱敏可能有遗漏，分享前请检查。")}
                </span>
              </span>
            </label>

            <label className="flex items-start gap-2.5 cursor-pointer">
              <input
                type="checkbox"
                className="mt-1 accent-primary"
                checked={includePrompt}
                onChange={(e) => {
                  setIncludePrompt(e.target.checked);
                  invalidateRendered();
                }}
                disabled={busy}
              />
              <span>
                <span className="font-medium block">{t("附带交接提炼提示词")}</span>
                <span className="text-xs text-muted-foreground block">
                  {t("在文档开头拼入两阶段提炼指令，直接喂给新对话生成 AGENTS.md、SKILL.md 与 HANDOFF.md")}
                </span>
              </span>
            </label>
          </div>

          {/* Brain Markdown artifacts (Antigravity) */}
          {preview && preview.availableArtifacts.length > 0 && (
            <div className="rounded-md border border-border p-3 space-y-2">
              <div className="flex items-center justify-between">
                <span className="text-xs font-medium flex items-center gap-1.5">
                  <FileText className="w-3.5 h-3.5" />
                  {t("附带现成产物文档（{{selected}}/{{total}}）", {
                    selected: selectedArtifacts.size,
                    total: preview.availableArtifacts.length,
                  })}
                </span>
                <button
                  type="button"
                  onClick={toggleAllArtifacts}
                  disabled={busy}
                  className="text-xs text-muted-foreground hover:text-foreground transition-colors"
                >
                  {selectedArtifacts.size === preview.availableArtifacts.length
                    ? t("取消全选")
                    : t("全选")}
                </button>
              </div>
              <div className="max-h-36 overflow-y-auto space-y-1">
                {preview.availableArtifacts.map((artifact) => (
                  <label
                    key={artifact.name}
                    className="flex items-center gap-2 px-1.5 py-1 rounded hover:bg-accent/50 cursor-pointer text-xs"
                  >
                    <input
                      type="checkbox"
                      className="accent-primary"
                      checked={selectedArtifacts.has(artifact.name)}
                      onChange={() => toggleArtifact(artifact.name)}
                      disabled={busy}
                    />
                    <span className="font-mono truncate flex-1">{artifact.name}</span>
                    <span className="text-muted-foreground shrink-0 tabular-nums">
                      {formatBytes(artifact.sizeBytes)}
                    </span>
                  </label>
                ))}
              </div>
            </div>
          )}

          {/* Rendered summary + collapsible preview */}
          {rendered?.markdown != null && (
            <div className="rounded-md border border-border bg-muted/20 p-3 space-y-2">
              <div className="flex items-center justify-between text-xs text-muted-foreground">
                <span>
                  {t("已生成 {{size}} · 脱敏 {{redacted}} 处 · 降噪 {{omitted}} 块", {
                    size: formatBytes(rendered.outputBytes),
                    redacted: rendered.redactedCount,
                    omitted: rendered.omittedNoiseBlocks,
                  })}
                </span>
                <button
                  type="button"
                  onClick={() => setShowMarkdown((prev) => !prev)}
                  className="text-primary hover:underline"
                >
                  {showMarkdown ? t("收起正文") : t("展开正文")}
                </button>
              </div>
              {showMarkdown && (
                <pre className="max-h-60 overflow-auto rounded bg-background border border-border/60 p-3 text-xs font-mono whitespace-pre-wrap break-words">
                  {rendered.markdown}
                </pre>
              )}
            </div>
          )}
        </div>

        {error && (
          <div className="mt-3 text-xs text-destructive bg-destructive/10 rounded-md p-2 break-all shrink-0">
            {error}
          </div>
        )}

        {savedNotice && (
          <div className="mt-3 flex items-center gap-1.5 text-xs text-success shrink-0">
            <CheckCircle2 className="w-3.5 h-3.5" />
            {t("交接上下文已保存。")}
          </div>
        )}

        <div className="mt-4 pt-3 border-t border-border flex flex-wrap items-center justify-between gap-2 shrink-0">
          <button
            type="button"
            onClick={() => void handleTogglePreview()}
            disabled={loading || busy || !preview}
            className="px-3 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors flex items-center gap-1.5 disabled:opacity-50"
          >
            {busyAction === "preview" ? (
              <Loader2 className="w-3.5 h-3.5 animate-spin" />
            ) : showMarkdown && rendered?.markdown != null ? (
              <EyeOff className="w-3.5 h-3.5" />
            ) : (
              <Eye className="w-3.5 h-3.5" />
            )}
            {showMarkdown && rendered?.markdown != null ? t("收起预览") : t("预览正文")}
          </button>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onClose}
              disabled={busy}
              className="px-3.5 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors"
            >
              {t("关闭")}
            </button>
            <button
              type="button"
              onClick={() => void handleCopy()}
              disabled={loading || busy || !preview}
              className="px-3.5 py-2 text-sm rounded-md border border-border hover:bg-accent transition-colors flex items-center gap-1.5 disabled:opacity-50"
            >
              {busyAction === "copy" ? (
                <Loader2 className="w-3.5 h-3.5 animate-spin" />
              ) : copied ? (
                <Check className="w-3.5 h-3.5 text-success" />
              ) : (
                <Copy className="w-3.5 h-3.5" />
              )}
              {copied ? t("已复制") : t("复制 Markdown")}
            </button>
            <button
              type="button"
              onClick={() => void handleSave()}
              disabled={loading || busy || !preview}
              className="px-4 py-2 text-sm rounded-md bg-primary text-primary-foreground hover:bg-primary/90 transition-colors flex items-center gap-1.5 disabled:opacity-50"
            >
              {busyAction === "save" ? (
                <Loader2 className="w-3.5 h-3.5 animate-spin" />
              ) : (
                <Download className="w-3.5 h-3.5" />
              )}
              {t("保存为 .md")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
