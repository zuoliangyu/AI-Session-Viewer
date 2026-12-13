import { lazy, Suspense, type ComponentType } from "react";
import type { SyntaxHighlighterProps } from "react-syntax-highlighter";
import PrismLight from "react-syntax-highlighter/dist/esm/prism-light";
import oneDark from "react-syntax-highlighter/dist/esm/styles/prism/one-dark";
import definitions from "virtual:prism-grammars";

function PlainText(props: SyntaxHighlighterProps) {
  return <PrismLight {...props} language="text" style={oneDark} />;
}

// One lazy component per grammar, shared by every alias and code block.
const grammars = new Map(definitions.flatMap(([names, load]) => {
  const Highlight = lazy<ComponentType<SyntaxHighlighterProps>>(async () => {
    try {
      const grammar = await load();
      PrismLight.registerLanguage(names[0], grammar.default);
      return { default: PrismLight };
    } catch {
      return { default: PlainText };
    }
  });
  return names.map((name) => [name, Highlight] as const);
}));

export default function PrismCode({ language = "text", ...props }: SyntaxHighlighterProps) {
  const key = language.toLowerCase();
  const Highlight = grammars.get(key);
  if (!Highlight) return <PlainText {...props} />;
  return (
    <Suspense fallback={<PlainText {...props} />}>
      <Highlight {...props} language={key} style={oneDark} />
    </Suspense>
  );
}
