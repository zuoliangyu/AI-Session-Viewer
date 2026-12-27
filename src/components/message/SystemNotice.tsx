import { memo, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { ChevronRight, Info } from "lucide-react";
import type { DisplayMessage } from "../../types";
import { parseNotice } from "../../services/systemNotice";
import { useExpandAllControl } from "../common/ExpandAllContext";
import { useAppStore } from "../../stores/appStore";
import { MarkdownContent } from "./MarkdownContent";
import { useFindRow } from "./FindHighlight";
import { formatTime } from "./utils";

interface Props {
  message: DisplayMessage;
  showTimestamp: boolean;
}

/** A note the CLI wrote into the conversation: one line, details on demand. */
export const SystemNotice = memo(function SystemNotice({ message, showTimestamp }: Props) {
  const { t } = useTranslation();
  const timeZone = useAppStore((state) => state.timeZone);
  const highlight = useFindRow();
  const { expanded, setExpanded } = useExpandAllControl(false);
  const notice = useMemo(() => parseNotice(message.content
    .flatMap((block) => block.type === "text" ? [block.text] : [])
    .join("\n")), [message.content]);

  const label = () => {
    if (notice.kind === "aborted") return t("已中断上一轮");
    if (notice.kind === "other") return t("系统提示");
    const agent = notice.agent ? `${t("子 Agent")} ${notice.agent}` : t("子 Agent");
    switch (notice.status) {
      case "completed": return `${agent} · ${t("已完成")}`;
      case "errored": return `${agent} · ${t("出错")}`;
      case "shutdown": return `${agent} · ${t("已关闭")}`;
      default: return notice.status ? `${agent} · ${notice.status}` : agent;
    }
  };
  const open = expanded || highlight !== null;

  return (
    <div className="ml-10 min-w-0">
      <button type="button" aria-expanded={open} disabled={highlight !== null}
        className="flex max-w-full items-center gap-1.5 rounded-md px-2 py-1 text-left text-xs text-muted-foreground hover:bg-muted"
        onClick={() => setExpanded(!expanded)}>
        <ChevronRight className={`h-3 w-3 shrink-0 ${open ? "rotate-90" : ""}`} />
        <Info className="h-3 w-3 shrink-0" />
        <span className="min-w-0 truncate">{label()}</span>
        {showTimestamp && message.timestamp && (
          <span className="shrink-0">{formatTime(message.timestamp, timeZone)}</span>
        )}
      </button>
      {open && (
        <div className="mt-1 rounded-md border border-border bg-muted/20 px-3 py-2 text-sm">
          {highlight
            // Hits are counted in the recorded text, so that is what they show.
            ? message.content.map((block, index) => highlight(block, index))
            : <MarkdownContent content={notice.detail} className="prose prose-sm max-w-none" />}
        </div>
      )}
    </div>
  );
}, (previous, next) => previous.message === next.message && previous.showTimestamp === next.showTimestamp);
