import { t } from "../../i18n/index.js";
import { useTranslation } from "react-i18next";
import { Children, createContext, isValidElement, memo, useContext, useEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode } from "react";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import remarkGfm from "remark-gfm";
import { Image as ImageIcon } from "lucide-react";
import { SyntaxHighlighter } from "../common/SyntaxHighlighter";
import { useCopyFeedback } from "../../hooks/useCopyFeedback";
import { decorateMatches } from "../../services/markdownFind";
import { cleanMessageText, wrapAsciiArt } from "./utils";
import { markdownImage, openMarkdownExternalLink, safeMarkdownHref } from "../../services/markdownLinks";

interface MarkdownContentProps {
  content: string;
  marks?: { offsets: number[]; active?: number; length: number };
  className?: string;
  /** The text is still being written: nothing may collapse while it grows. */
  streaming?: boolean;
}

const DEFAULT_CLASS_NAME = "p-3 prose prose-sm max-w-none text-xs leading-relaxed [&>*:first-child]:mt-0 [&>*:last-child]:mb-0";
const MARKDOWN_REMARK_PLUGINS = [remarkGfm];
const LONG_MARKDOWN_CHAR_THRESHOLD = 24000;
const LONG_MARKDOWN_LINE_THRESHOLD = 600;
const DEFER_HIGHLIGHT_CHAR_THRESHOLD = 2000;
const DEFER_HIGHLIGHT_LINE_THRESHOLD = 120;
const StreamingContext = createContext(false);
/** Set inside links, where a nested button would not be valid. */
const InsideLinkContext = createContext(false);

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
  const streaming = useContext(StreamingContext);
  // A block that was read while it was written stays open afterwards.
  const streamedRef = useRef(streaming);
  if (streaming) streamedRef.current = true;
  const streamed = streamedRef.current;
  const lines = useMemo(() => getLineCount(code), [code]);
  const long = lines > 24 || code.length > 2000;
  const defer = shouldDeferHighlight(code);
  const [expanded, setExpanded] = useState(!long || streamed);
  const [highlight, setHighlight] = useState(!defer);
  // Growing code keeps the reader's own choice. Other content starts over.
  const previousCodeRef = useRef(code);
  useEffect(() => {
    const grew = code.startsWith(previousCodeRef.current);
    previousCodeRef.current = code;
    if (!streamed || !grew) setExpanded(!long || streamed);
    setHighlight(!defer);
  }, [code, long, defer, streamed]);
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
    rel={external ? "noopener noreferrer" : undefined} onClick={handleClick} onAuxClick={handleClick}>
      <InsideLinkContext.Provider value={true}>{children}</InsideLinkContext.Provider></a>
    {failed && <span role="alert" className="ml-1 text-destructive">{t("无法打开链接，请稍后重试")}</span>}</>;
}

/** Remote images wait for a click: loading one tells its server who is reading. */
function MarkdownImage({ src, alt, title }: { src?: string; alt?: string; title?: string }) {
  const { t } = useTranslation();
  const insideLink = useContext(InsideLinkContext);
  const [requested, setRequested] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const image = markdownImage(src);
  const className = "not-prose my-1 inline-flex max-w-full items-center gap-2 rounded-md border border-border bg-muted/30 px-2 py-1 text-left align-middle text-xs text-muted-foreground";

  if (image.kind === "unavailable") {
    return <span className={className} title={src}>
      <ImageIcon className="h-3.5 w-3.5 shrink-0" />
      <span className="truncate">{alt ? t("图片：{{alt}}", { alt }) : t("图片")} · {t("无法显示")}</span>
    </span>;
  }
  if (image.kind === "inline" || (requested === image.src && !failed)) {
    return <img src={image.src} alt={alt ?? ""} title={title} decoding="async" referrerPolicy="no-referrer"
      className="max-w-full rounded-md" onError={image.kind === "remote" ? () => setFailed(true) : undefined} />;
  }
  const label = <>
    <ImageIcon className="h-3.5 w-3.5 shrink-0" />
    <span className="truncate">{alt ? t("图片：{{alt}}", { alt }) : t("图片")} · {image.host}</span>
  </>;
  // The surrounding link opens instead; it usually leads to the same image.
  if (insideLink) return <span className={className} title={image.src}>{label}</span>;
  return <button type="button" className={`${className} hover:bg-accent hover:text-foreground`} title={image.src}
    onClick={() => { setFailed(false); setRequested(image.src); }}>
    {label}
    <span className="shrink-0 text-primary">{failed ? t("加载失败，点击重试") : t("点击加载")}</span>
  </button>;
}

function transformUrl(url: string, key: string): string {
  return key === "src" && /^data:image\//i.test(url) ? url : defaultUrlTransform(url);
}

const MARKDOWN_COMPONENTS = {
  a: MarkdownLink,
  img: MarkdownImage,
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

export const MarkdownContent = memo(function MarkdownContent({ content, className, marks, streaming = false }: MarkdownContentProps) {
  const { t } = useTranslation();
  const normalizedContent = useMemo(
    () => marks ? content : wrapAsciiArt(cleanMessageText(content)),
    [content, marks]
  );
  const streamedRef = useRef(streaming);
  if (streaming) streamedRef.current = true;
  const streamed = streamedRef.current;
  const oversizedMarkdown = useMemo(
    () => !streamed && shouldStartInPlainText(normalizedContent),
    [normalizedContent, streamed]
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
      <StreamingContext.Provider value={streaming}>
        <ReactMarkdown
          remarkPlugins={MARKDOWN_REMARK_PLUGINS}
          rehypePlugins={marks ? [decorateMatches(content, marks.offsets, marks.length, marks.active)] : undefined}
          components={MARKDOWN_COMPONENTS}
          urlTransform={transformUrl}
        >
          {normalizedContent}
        </ReactMarkdown>
      </StreamingContext.Provider>
    </div>
  );
}, (prevProps, nextProps) => (
  prevProps.content === nextProps.content &&
  prevProps.marks === nextProps.marks &&
  prevProps.streaming === nextProps.streaming &&
  prevProps.className === nextProps.className
));
