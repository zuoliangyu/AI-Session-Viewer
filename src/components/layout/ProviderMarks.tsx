import { ProviderIcon } from "../common/ProviderIcon";

interface ProviderMarkProps {
  className?: string;
}

/** Wrap one mark from `src/icons/extracted` as a component taking `className`. */
function mark(icon: string) {
  function Mark({ className = "" }: ProviderMarkProps) {
    return <ProviderIcon icon={icon} className={className} />;
  }
  Mark.displayName = `ProviderMark(${icon})`;
  return Mark;
}

export const ClaudeMark = mark("claude");
export const CodexMark = mark("openai");
export const GrokMark = mark("grok");
export const GeminiMark = mark("gemini");
export const AntigravityMark = mark("antigravity");
export const OmpMark = mark("omp");
