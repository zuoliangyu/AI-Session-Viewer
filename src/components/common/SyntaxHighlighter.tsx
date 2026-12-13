import { lazy, Suspense } from "react";
import type { SyntaxHighlighterProps } from "react-syntax-highlighter";

function PlainCode({ children, className, customStyle, PreTag = "pre" }: SyntaxHighlighterProps) {
  return (
    <PreTag className={className} style={{ whiteSpace: "pre", overflow: "auto", ...customStyle }}>
      <code>{children}</code>
    </PreTag>
  );
}

const PrismCode = lazy(() => import("./PrismCode").catch(() => ({ default: PlainCode })));

export function SyntaxHighlighter(props: SyntaxHighlighterProps) {
  return (
    <Suspense fallback={<PlainCode {...props} />}>
      <PrismCode {...props} />
    </Suspense>
  );
}
