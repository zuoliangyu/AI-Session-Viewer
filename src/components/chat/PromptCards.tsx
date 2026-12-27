import { useId, useState } from "react";
import { useTranslation } from "react-i18next";
import { AlertCircle, HelpCircle, Loader2, ShieldQuestion } from "lucide-react";
import { useChatStore, type PendingPrompt } from "../../stores/chatStore";
import type { ChatPrompt, PromptAnswer, PromptOptionKind, PromptQuestion } from "../../types/chat";
import { collectAnswers, pickChoice, typeOther, type QuestionDraft } from "../../services/chatPrompt";
import { isImeKey } from "../../utils/keyboard";
import { QuestionOption } from "./QuestionOption";

const NO_PROMPTS: PendingPrompt[] = [];
const EMPTY_DRAFT: QuestionDraft = { picked: [], other: "" };
const BUTTON = "min-h-8 max-w-full break-words rounded-md border px-3 py-1.5 text-xs font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-50";
const BUTTON_COLORS: Record<PromptOptionKind, string> = {
  allow_once: "border-transparent bg-primary text-primary-foreground hover:bg-primary/90",
  allow_always: "border-border bg-card text-foreground hover:bg-accent",
  reject_once: "border-destructive/40 bg-card text-destructive hover:bg-destructive/10",
  reject_always: "border-destructive/40 bg-card text-destructive hover:bg-destructive/10",
};

type SendAnswer = (answer: PromptAnswer) => void;

/** What the running turn waits for. Nothing here takes the focus, so an Enter
 *  meant for another input can never approve anything. */
export function PromptCards({ paneId }: { paneId: string }) {
  const prompts = useChatStore((state) => state.panes[paneId]?.prompts ?? NO_PROMPTS);
  const answerPrompt = useChatStore((state) => state.answerPrompt);
  if (prompts.length === 0) return null;
  return (
    <div className="space-y-3 py-2">
      {prompts.map((pending) => (
        <PromptCard
          key={pending.prompt.id}
          pending={pending}
          onAnswer={(answer) => void answerPrompt(paneId, pending.prompt.id, answer)}
        />
      ))}
    </div>
  );
}

function PromptCard({ pending, onAnswer }: { pending: PendingPrompt; onAnswer: SendAnswer }) {
  const { t } = useTranslation();
  const headingId = useId();
  const { prompt, sending, error } = pending;
  const { toolName, title, reason, detail } = prompt;
  const Icon = prompt.kind === "approval" ? ShieldQuestion : HelpCircle;
  return (
    <section
      aria-labelledby={headingId}
      aria-busy={sending}
      className="min-w-0 overflow-hidden rounded-lg border border-warning/50 bg-card text-sm shadow-sm"
    >
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1 border-b border-warning/30 bg-warning/10 px-3 py-2">
        <Icon className="h-4 w-4 shrink-0 text-warning" />
        <h3 id={headingId} className="text-xs font-medium text-foreground">
          {prompt.kind === "approval" ? t("需要你的批准") : t("需要你的回答")}
        </h3>
        {toolName && <span className="min-w-0 break-all font-mono text-xs text-muted-foreground">{toolName}</span>}
        {sending && <Loader2 className="ml-auto h-3.5 w-3.5 animate-spin text-muted-foreground" />}
      </div>
      <div className="space-y-2 px-3 py-2.5">
        {title && <p className="break-words font-medium text-foreground">{title}</p>}
        {reason && <p className="whitespace-pre-wrap break-words text-xs text-muted-foreground">{reason}</p>}
        {detail && (
          <pre
            tabIndex={0}
            aria-label={t("操作详情")}
            className="max-h-64 overflow-auto whitespace-pre-wrap break-all rounded-md border border-border bg-muted px-3 py-2 font-mono text-xs text-foreground"
          >{detail}</pre>
        )}
        {prompt.kind === "approval"
          ? <ApprovalButtons options={prompt.options} disabled={sending} onAnswer={onAnswer} />
          : <QuestionForm questions={prompt.questions} disabled={sending} onAnswer={onAnswer} />}
        {error && (
          <p role="alert" className="flex items-start gap-1.5 text-xs text-destructive">
            <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            <span className="min-w-0 break-words">{error}</span>
          </p>
        )}
      </div>
    </section>
  );
}

function ApprovalButtons({ options, disabled, onAnswer }: {
  options: Extract<ChatPrompt, { kind: "approval" }>["options"];
  disabled: boolean;
  onAnswer: SendAnswer;
}) {
  const { t } = useTranslation();
  const names: Record<PromptOptionKind, string> = {
    allow_once: t("允许一次"),
    allow_always: t("始终允许"),
    reject_once: t("拒绝"),
    reject_always: t("始终拒绝"),
  };
  const canReject = options.some(({ kind }) => kind === "reject_once" || kind === "reject_always");
  return (
    <div className="flex flex-wrap gap-2 pt-1">
      {options.map(({ id, label, kind }) => (
        <button key={id} type="button" disabled={disabled} className={`${BUTTON} ${BUTTON_COLORS[kind]}`}
          onClick={() => onAnswer({ type: "option", optionId: id })}>
          {label || names[kind]}
        </button>
      ))}
      {!canReject && (
        <button type="button" disabled={disabled} className={`${BUTTON} ${BUTTON_COLORS.reject_once}`}
          onClick={() => onAnswer({ type: "dismissed" })}>
          {names.reject_once}
        </button>
      )}
    </div>
  );
}

function QuestionForm({ questions, disabled, onAnswer }: {
  questions: PromptQuestion[];
  disabled: boolean;
  onAnswer: SendAnswer;
}) {
  const { t } = useTranslation();
  const [drafts, setDrafts] = useState<Record<string, QuestionDraft>>({});
  const answers = collectAnswers(questions, drafts);
  const change = (id: string, next: (draft: QuestionDraft) => QuestionDraft) =>
    setDrafts((current) => ({ ...current, [id]: next(current[id] ?? EMPTY_DRAFT) }));
  return (
    <form
      autoComplete="off"
      className="space-y-3"
      onSubmit={(event) => {
        event.preventDefault();
        if (answers && !disabled) onAnswer({ type: "answers", answers });
      }}
    >
      {questions.map((question) => {
        const draft = drafts[question.id] ?? EMPTY_DRAFT;
        const label = question.question || question.header;
        return (
          <fieldset key={question.id} disabled={disabled} className="min-w-0 space-y-1.5">
            <legend className="mb-1.5 max-w-full break-words text-xs font-medium text-foreground">
              {question.header && question.header !== label && (
                <span className="mr-1.5 inline-block rounded-full bg-primary/15 px-2 py-0.5 text-[10px] text-primary">{question.header}</span>
              )}
              {label}
              {question.multiSelect && <span className="font-normal text-muted-foreground">{t(" · 多选")}</span>}
            </legend>
            {question.choices.map((choice) => (
              <QuestionOption
                key={choice.label}
                label={choice.label}
                description={choice.description}
                multiSelect={question.multiSelect}
                selected={draft.picked.includes(choice.label)}
                disabled={disabled}
                onSelect={() => change(question.id, (current) => pickChoice(question, current, choice.label))}
              />
            ))}
            {(question.allowOther || question.choices.length === 0) && (
              <input
                type={question.secret ? "password" : "text"}
                autoComplete={question.secret ? "new-password" : "off"}
                aria-label={label}
                value={draft.other}
                onChange={(event) => {
                  const { value } = event.target;
                  change(question.id, (current) => typeOther(question, current, value));
                }}
                onKeyDown={(event) => {
                  // This Enter picks a candidate of the input method.
                  if (event.key === "Enter" && isImeKey(event.nativeEvent)) event.preventDefault();
                }}
                placeholder={question.choices.length > 0 ? t("或直接输入回答") : t("输入回答")}
                className="w-full rounded-md border border-border bg-background px-3 py-1.5 text-xs text-foreground placeholder:text-muted-foreground focus:outline-none focus:ring-1 focus:ring-primary"
              />
            )}
          </fieldset>
        );
      })}
      <div className="flex flex-wrap gap-2">
        <button type="submit" disabled={disabled || !answers} className={`${BUTTON} ${BUTTON_COLORS.allow_once}`}>
          {t("提交回答")}
        </button>
        <button type="button" disabled={disabled} className={`${BUTTON} ${BUTTON_COLORS.allow_always}`}
          onClick={() => onAnswer({ type: "dismissed" })}>
          {t("跳过回答")}
        </button>
      </div>
    </form>
  );
}
