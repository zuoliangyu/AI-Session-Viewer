import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { Children, isValidElement, memo, useEffect, useMemo, useState, type MouseEvent, type ReactNode } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { SyntaxHighlighter } from "../common/SyntaxHighlighter";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";
import { decorateMatches } from "../../services/markdownFind";
import { cleanMessageText, wrapAsciiArt } from "./utils";
import { openMarkdownExternalLink, safeMarkdownHref } from "../../services/markdownLinks";

interface MarkdownContentProps {
  content: string;
  marks?: { offsets: number[]; active?: number; length: number };
  className?: string;
}

const DEFAULT_CLASS_NAME = "p-3 prose prose-sm max-w-none text-xs leading-relaxed [&>*:first-child]:mt-0 [&>*:last-child]:mb-0";
const MARKDOWN_REMARK_PLUGINS = [remarkGfm];
const LONG_MARKDOWN_CHAR_THRESHOLD = 24000;
const LONG_MARKDOWN_LINE_THRESHOLD = 600;
const DEFER_HIGHLIGHT_CHAR_THRESHOLD = 2000;
const DEFER_HIGHLIGHT_LINE_THRESHOLD = 120;

function getLineCount(text: string): number {
  return text === "" ? 0 : text.split("\n").length;
}

function shouldStartInPlainText(content: string): boolean {
  return (
    content.length >= LONG_MARKDOWN_CHAR_THRESHOLD ||
    getLineCount(content) >= LONG_MARKDOWN_LINE_THRESHOLD
  );
}

function shouldDeferHighlight(code: string): boolean {
  return (
    code.length >= DEFER_HIGHLIGHT_CHAR_THRESHOLD ||
    getLineCount(code) >= DEFER_HIGHLIGHT_LINE_THRESHOLD
  );
}

function DeferredCodeBlock({ code, language }: { code: string; language: string }) {
  const { t } = useTranslation();
  const { copied, copy } = useCopyFeedback();
  const lines = useMemo(() => getLineCount(code), [code]);
  const long = lines > 24 || code.length > 2000;
  const defer = shouldDeferHighlight(code);
  const [expanded, setExpanded] = useState(!long);
  const [highlight, setHighlight] = useState(!defer);
  useEffect(() => {
    setExpanded(!long);
    setHighlight(!defer);
  }, [code, long, defer]);
  return (
    <div data-asv-code-block="true" className="not-prose my-3 overflow-hidden rounded-lg border border-border">
      <div className="flex flex-wrap items-center gap-3 bg-muted/50 px-3 py-2 text-xs text-muted-foreground">
        <span className="mr-auto">{language} · {t("{{n}} 行", { n: lines })}</span>
        {long && <button aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>
          {expanded ? t("折叠代码") : t("展开代码")}
        </button>}
        {expanded && !highlight && language !== "text" &&
          <button onClick={() => setHighlight(true)}>{t("启用高亮")}</button>}
        <button className="hover:text-primary" onClick={() => void copy(code)}>
          {copied ? t("已复制") : t("复制")}
        </button>
      </div>
      {expanded && (highlight && language !== "text" ? (
        <SyntaxHighlighter language={language} PreTag="div" className="reader-code !m-0">
          {code}
        </SyntaxHighlighter>
      ) : (
        <pre className="reader-code m-0 max-h-[32rem] overflow-auto p-3 font-mono text-foreground">{code}</pre>
      ))}
    </div>
  );
}

function MarkdownCode({ children }: { children?: ReactNode }) {
  return <code className="rounded bg-muted px-1 py-0.5 font-mono">{children}</code>;
}

function MarkdownPre({ children }: { children?: ReactNode }) {
  const child = Children.toArray(children)[0];
  if (!isValidElement<{ className?: string; children?: ReactNode }>(child)) return <pre>{children}</pre>;
  const language = /language-([^\s]+)/.exec(child.props.className ?? "")?.[1] ?? "text";
  return <DeferredCodeBlock code={String(child.props.children ?? "").replace(/\n$/, "")} language={language} />;
}

function MarkdownLink({ href, title, children }: { href?: string; title?: string; children?: ReactNode }) {
  const { t } = useTranslation();
  const [failed, setFailed] = useState(false);
  useEffect(() => setFailed(false), [href]);
  const safeHref = safeMarkdownHref(href);
  if (!safeHref) return <span>{children}</span>;
  const external = !safeHref.startsWith("#");
  const handleClick = (event: MouseEvent<HTMLAnchorElement>) => {
    if (!__IS_TAURI__ || !external || (event.type === "auxclick" && event.button !== 1)) return;
    event.preventDefault();
    setFailed(false);
    void openMarkdownExternalLink(safeHref).catch((error: unknown) => {
      setFailed(true);
      console.error("Failed to open external Markdown link", error);
    });
  };
  return <><a href={safeHref} title={title} target={external && !__IS_TAURI__ ? "_blank" : undefined}
    rel={external ? "noopener noreferrer" : undefined} onClick={handleClick} onAuxClick={handleClick}>{children}</a>
    {failed && <span role="alert" className="ml-1 text-destructive">{t("无法打开链接，请稍后重试")}</span>}</>;
}

const MARKDOWN_COMPONENTS = {
  a: MarkdownLink,
  code: MarkdownCode,
  pre: MarkdownPre,
  table({ children }: { children?: ReactNode }) {
    return (
      <div className="overflow-x-auto my-2">
        <table className="min-w-full text-xs border-collapse border border-border rounded">
          {children}
        </table>
      </div>
    );
  },
  th({ children }: { children?: ReactNode }) {
    return (
      <th className="bg-muted/50 px-3 py-1.5 text-left text-xs font-medium border border-border">
        {children}
      </th>
    );
  },
  td({ children }: { children?: ReactNode }) {
    return (
      <td className="px-3 py-1.5 text-xs border border-border">
        {children}
      </td>
    );
  },
};

export const MarkdownContent = memo(function MarkdownContent({ content, className, marks }: MarkdownContentProps) {
  const { t } = useTranslation();
  const normalizedContent = useMemo(
    () => marks ? content : wrapAsciiArt(cleanMessageText(content)),
    [content, marks]
  );
  const oversizedMarkdown = useMemo(
    () => shouldStartInPlainText(normalizedContent),
    [normalizedContent]
  );
  const [renderMarkdown, setRenderMarkdown] = useState(!oversizedMarkdown);

  useEffect(() => {
    setRenderMarkdown(!oversizedMarkdown);
  }, [normalizedContent, oversizedMarkdown]);

  if (!renderMarkdown && !marks) {
    return (
      <div className={className ?? DEFAULT_CLASS_NAME}>
        <div className="not-prose overflow-hidden rounded-md border border-border bg-muted/20">
          <div className="flex items-center justify-between gap-2 border-b border-border bg-muted/40 px-3 py-2 text-[11px] text-muted-foreground">
            <span className="truncate">
              {t("内容较长，默认使用纯文本预览以减少首屏卡顿")}</span>
            <button
              type="button"
              onClick={() => setRenderMarkdown(true)}
              className="shrink-0 rounded border border-border px-2 py-1 text-[11px] text-foreground transition-colors hover:bg-accent"
            >
              {t("渲染 Markdown")}</button>
          </div>
          <pre className="max-h-[32rem] overflow-auto p-3 text-xs font-mono whitespace-pre-wrap break-words text-foreground">
            {normalizedContent}
          </pre>
        </div>
      </div>
    );
  }

  return (
    <div className={className ?? DEFAULT_CLASS_NAME}>
      <ReactMarkdown
        remarkPlugins={MARKDOWN_REMARK_PLUGINS}
        rehypePlugins={marks ? [decorateMatches(content, marks.offsets, marks.length, marks.active)] : undefined}
        components={MARKDOWN_COMPONENTS}
      >
        {normalizedContent}
      </ReactMarkdown>
    </div>
  );
}, (prevProps, nextProps) => (
  prevProps.content === nextProps.content &&
  prevProps.marks === nextProps.marks &&
  prevProps.className === nextProps.className
));
