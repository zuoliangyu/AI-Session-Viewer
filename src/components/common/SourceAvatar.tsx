import { Bot } from "lucide-react";
import { OmpMark } from "../layout/ProviderMarks";
import { getSourceAccent } from "../../utils/sources";

/** Assistant icon for a source: Oh My Pi shows its mark, every other source a
 *  bot tinted with the source accent colour. `markClassName` sizes the OMP
 *  mark when it should differ from the bot icon. */
export function SourceAssistantIcon({
  source,
  className,
  markClassName = className,
}: {
  source: string;
  className: string;
  markClassName?: string;
}) {
  if (source === "omp") return <OmpMark className={markClassName} />;
  return <Bot className={`${className} ${getSourceAccent(source).text}`} />;
}

/** Round avatar shown beside assistant replies. */
export function SourceAvatar({ source }: { source: string }) {
  return (
    <div className={`mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-full ${getSourceAccent(source).bg}`}>
      <SourceAssistantIcon source={source} className="h-3.5 w-3.5" markClassName="h-4 w-4" />
    </div>
  );
}
