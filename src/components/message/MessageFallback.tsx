import { useTranslation } from "react-i18next";
import { AlertCircle, RotateCcw } from "lucide-react";
import { errorText, isChunkLoadError } from "../../utils/errors";

const MAX_RAW_CHARS = 50_000;
const TEXT_FIELDS = ["name", "text", "thinking", "input", "arguments", "content", "output"];

/** The text of a message without trusting its shape: rendering it just failed. */
export function rawMessageText(content: unknown): string {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return JSON.stringify(content) ?? "";
  return content.map((block: unknown) => {
    if (typeof block !== "object" || block === null) return String(block);
    const fields = block as Record<string, unknown>;
    return TEXT_FIELDS.map((key) => fields[key]).filter((value) => typeof value === "string" && value).join("\n");
  }).filter(Boolean).join("\n\n");
}

/** Stands in for one message that could not be rendered. */
export function MessageFallback({ content, error, retry }: { content: unknown; error: Error; retry: () => void }) {
  const { t } = useTranslation();
  const chunk = isChunkLoadError(error);
  const text = rawMessageText(content);
  return (
    <div className="rounded-md border border-destructive/30 bg-destructive/5 p-3 text-xs">
      <div role="alert" className="flex flex-wrap items-center gap-2 text-destructive" title={errorText(error)}>
        <AlertCircle className="h-3.5 w-3.5 shrink-0" />
        <span className="mr-auto">{t("这条消息显示出错，已改为显示原文")}</span>
        <button type="button" onClick={chunk ? () => window.location.reload() : retry} className="inline-flex items-center gap-1 underline">
          <RotateCcw className="h-3 w-3" />{chunk ? t("重新加载") : t("重试")}
        </button>
      </div>
      {text && (
        <pre className="mt-2 max-h-96 overflow-auto whitespace-pre-wrap break-words font-mono text-foreground">
          {text.length > MAX_RAW_CHARS ? `${text.slice(0, MAX_RAW_CHARS)}\n${t("...（已截断）")}` : text}
        </pre>
      )}
    </div>
  );
}
