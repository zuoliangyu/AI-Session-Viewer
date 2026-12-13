import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { computeDiff } from "./lineDiff";

interface Props {
  oldString: string;
  newString: string;
  fileName?: string;
}

export function DiffView({ oldString, newString, fileName }: Props) {
  const { t } = useTranslation();
  const lines = useMemo(() => computeDiff(oldString, newString), [oldString, newString]);
  if (!lines) {
    return (
      <div className="divide-y divide-border rounded-md border border-border text-xs">
        {fileName && <div className="truncate bg-muted/50 px-3 py-1.5">{fileName}</div>}
        {[oldString, newString].map((text, index) => (
          <details key={index}>
            <summary className="cursor-pointer px-3 py-2">
              {index === 0 ? t("旧内容") : t("新内容")}
            </summary>
            <pre className="max-h-80 overflow-auto px-3 pb-2 font-mono">{text}</pre>
          </details>
        ))}
      </div>
    );
  }

  const addedCount = lines.filter((l) => l.type === "added").length;
  const removedCount = lines.filter((l) => l.type === "removed").length;

  return (
    <div className="rounded-md border border-border overflow-hidden text-xs font-mono">
      {/* Header */}
      <div className="flex items-center gap-2 px-3 py-1.5 bg-muted/50 border-b border-border">
        {fileName && (
          <span className="text-muted-foreground truncate">{fileName}</span>
        )}
        <span className="ml-auto flex items-center gap-2">
          {addedCount > 0 && (
            <span className="text-success">+{addedCount}</span>
          )}
          {removedCount > 0 && (
            <span className="text-destructive">-{removedCount}</span>
          )}
        </span>
      </div>

      {/* Diff lines */}
      <div className="overflow-x-auto max-h-80 overflow-y-auto">
        {lines.map((line, idx) => (
          <div
            key={idx}
            className={`flex whitespace-pre ${
              line.type === "added"
                ? "bg-success/10 text-success"
                : line.type === "removed"
                  ? "bg-destructive/10 text-destructive"
                  : "text-muted-foreground"
            }`}
          >
            {/* Line numbers */}
            <span className="w-8 shrink-0 text-right pr-1 select-none opacity-50 border-r border-border">
              {line.oldNum ?? " "}
            </span>
            <span className="w-8 shrink-0 text-right pr-1 select-none opacity-50 border-r border-border">
              {line.newNum ?? " "}
            </span>
            {/* Prefix */}
            <span className="w-5 shrink-0 text-center select-none">
              {line.type === "added" ? "+" : line.type === "removed" ? "-" : " "}
            </span>
            {/* Content */}
            <span className="flex-1 pr-2">{line.text}</span>
          </div>
        ))}
      </div>
    </div>
  );
}
