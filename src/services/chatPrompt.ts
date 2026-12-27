import type { ChatPrompt, PromptOption, PromptOptionKind, PromptQuestion } from "../types/chat";

/** Stream lines that are the same for every source, see `common_line` in
 *  crates/session-core/src/chat_cli.rs. */
export type CommonLine =
  | { type: "prompt"; prompt: ChatPrompt }
  | { type: "prompt_resolved"; id: string }
  | { type: "notice"; text: string };

type Fields = Record<string, unknown>;

const isObject = (value: unknown): value is Fields => typeof value === "object" && value !== null && !Array.isArray(value);
const text = (value: unknown) => typeof value === "string" ? value : "";
const objects = (value: unknown) => Array.isArray(value) ? value.filter(isObject) : [];

/** The order of the buttons, whatever order the CLI lists its options in. */
const OPTION_ORDER: readonly PromptOptionKind[] = ["allow_once", "allow_always", "reject_once", "reject_always"];

function readOptions(value: unknown): PromptOption[] {
  return objects(value).flatMap((option) => {
    const kind = OPTION_ORDER.find((known) => known === option.kind);
    return kind && text(option.id) ? [{ id: text(option.id), label: text(option.label).trim(), kind }] : [];
  }).sort((left, right) => OPTION_ORDER.indexOf(left.kind) - OPTION_ORDER.indexOf(right.kind));
}

function readQuestions(value: unknown): PromptQuestion[] {
  return objects(value).map((question) => ({
    id: text(question.id),
    header: text(question.header),
    question: text(question.question),
    choices: objects(question.choices)
      .map((choice) => ({ label: text(choice.label), description: text(choice.description) }))
      .filter((choice) => choice.label !== ""),
    multiSelect: question.multiSelect === true,
    allowOther: question.allowOther === true,
    secret: question.secret === true,
  }));
}

function readPrompt(value: unknown): ChatPrompt | null {
  if (!isObject(value) || !text(value.id)) return null;
  const common = {
    id: text(value.id),
    toolName: text(value.toolName),
    title: text(value.title),
    detail: text(value.detail),
    reason: text(value.reason),
  };
  if (value.kind === "approval") return { ...common, kind: "approval", options: readOptions(value.options) };
  if (value.kind === "questions") return { ...common, kind: "questions", questions: readQuestions(value.questions) };
  return null;
}

/** Null for every line that belongs to a source's own parser. */
export function parseCommonLine(line: string): CommonLine | null {
  // Most lines are text deltas; don't parse those twice.
  if (!/"type"\s*:\s*"(?:prompt|prompt_resolved|notice)"/.test(line)) return null;
  let data: unknown;
  try { data = JSON.parse(line); } catch { return null; }
  if (!isObject(data)) return null;
  if (data.type === "prompt") {
    const prompt = readPrompt(data.data);
    return prompt && { type: "prompt", prompt };
  }
  if (data.type === "prompt_resolved") return { type: "prompt_resolved", id: text(data.data) };
  if (data.type === "notice") return { type: "notice", text: text(data.data).trim() };
  return null;
}

/** What the user entered for one question of a prompt. */
export interface QuestionDraft {
  picked: string[];
  other: string;
}

/** Picking and typing exclude each other unless several answers are allowed. */
export function pickChoice(question: PromptQuestion, draft: QuestionDraft, label: string): QuestionDraft {
  if (!question.multiSelect) return { picked: [label], other: "" };
  const picked = draft.picked.includes(label)
    ? draft.picked.filter((item) => item !== label)
    : [...draft.picked, label];
  return { ...draft, picked };
}

export function typeOther(question: PromptQuestion, draft: QuestionDraft, other: string): QuestionDraft {
  return { picked: question.multiSelect || !other ? draft.picked : [], other };
}

/** Answers by question id, or null while a question is still open. */
export function collectAnswers(
  questions: PromptQuestion[],
  drafts: Record<string, QuestionDraft>,
): Record<string, string[]> | null {
  const answers: Record<string, string[]> = {};
  for (const { id, secret } of questions) {
    const draft = drafts[id];
    // Spaces may belong to a secret.
    const other = draft ? secret ? draft.other : draft.other.trim() : "";
    const values = draft ? [...draft.picked, ...(other ? [other] : [])] : [];
    if (values.length === 0) return null;
    answers[id] = values;
  }
  return answers;
}
