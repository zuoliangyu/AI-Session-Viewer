import { useMemo } from "react";
import { useTranslation } from "react-i18next";
import { AlertCircle, ArrowDown, BellRing } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { useChatStore, type ChatPaneState } from "../../stores/chatStore";
import type { ChatMessage } from "../../types/chat";
import { ErrorBoundary } from "../ui/ErrorBoundary";
import { MessageFallback } from "../message/MessageFallback";
import { PromptCards } from "./PromptCards";
import { StreamingMessage, getLinkedToolUseIds } from "./StreamingMessage";

const NO_MESSAGES: ChatMessage[] = [];

export function StreamingIndicator({ retryNotice, waiting }: {
  retryNotice?: string | null;
  /** The turn can't go on before the user answered a prompt. */
  waiting: boolean;
}) {
  const { t } = useTranslation();
  if (waiting) {
    return (
      <p role="status" className="flex items-center gap-1.5 py-2 text-xs text-warning">
        <BellRing className="h-3.5 w-3.5 shrink-0" />{t("等待你的回应")}
      </p>
    );
  }
  return (
    <div className="flex items-center gap-1 py-2">
      <div className="h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground [animation-delay:-0.3s]" />
      <div className="h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground [animation-delay:-0.15s]" />
      <div className="h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground" />
      {retryNotice && (
        <span role="status" className="ml-2 min-w-0 break-words text-xs text-muted-foreground">
          {t("连接出错，正在重试：{{message}}", { message: retryNotice })}
        </span>
      )}
    </div>
  );
}

/** Why a turn stopped before its end, when it was not an error. */
export function StoppedNotice({ completion }: { completion: ChatPaneState["completion"] | undefined }) {
  const { t } = useTranslation();
  if (completion !== "cancelled" && completion !== "interrupted") return null;
  return (
    <p role="status" className="py-2 text-sm text-muted-foreground">
      {completion === "cancelled" ? t("已取消，输入和已收到的回复已保留。") : t("这一轮已中断，已收到的内容已保留。")}
    </p>
  );
}

export function ChatError({ error }: { error: string }) {
  return (
    <div role="alert" className="flex items-center gap-2 py-2 text-sm text-destructive">
      <AlertCircle className="h-4 w-4 shrink-0" />
      <span className="min-w-0 break-words">{error}</span>
    </div>
  );
}

export function BackToBottomButton({ onClick }: { onClick: () => void }) {
  const { t } = useTranslation();
  return (
    <button type="button" onClick={onClick}
      className="absolute bottom-3 left-1/2 z-10 inline-flex -translate-x-1/2 items-center gap-1.5 rounded-full border border-border bg-card px-3 py-1.5 text-xs text-foreground shadow-lg hover:bg-accent">
      <ArrowDown className="h-3.5 w-3.5" />{t("回到底部")}
    </button>
  );
}

/**
 * The live part of a session page: what was sent and received here and is not
 * in the recorded history above yet. It subscribes to the pane by itself, so a
 * stream only renders this area.
 */
export function LiveMessages({ paneId, source, onSubmitAnswers }: {
  paneId: string;
  source: string;
  onSubmitAnswers: (answers: string) => void;
}) {
  const { messages, isStreaming, error, completion, retryNotice, waiting, questionPrompted } = useChatStore(useShallow((state) => {
    const pane = state.panes[paneId];
    return {
      messages: pane?.messages ?? NO_MESSAGES,
      isStreaming: pane?.isStreaming ?? false,
      error: pane?.error ?? null,
      completion: pane?.completion ?? null,
      retryNotice: pane?.retryNotice ?? null,
      waiting: pane?.prompts.some((entry) => !entry.sending) ?? false,
      questionPrompted: pane?.questionPrompted ?? false,
    };
  }));
  const { toolResultMap, linkedToolUseIds } = useMemo(() => {
    const results = new Map<string, { content: string; isError: boolean }>();
    for (const message of messages) {
      for (const block of message.content) {
        if (block.type === "tool_result") results.set(block.toolUseId, { content: block.content, isError: block.isError });
      }
    }
    return {
      toolResultMap: results,
      linkedToolUseIds: new Set(messages.flatMap((message) => getLinkedToolUseIds(message, results))),
    };
  }, [messages]);

  if (messages.length === 0 && !isStreaming && completion === null && !error) return null;
  return (
    <div className="mx-auto max-w-4xl px-6">
      {messages.length > 0 && (
        <div data-live-messages className="mt-2 space-y-1 border-t border-dashed border-border py-2">
          {messages.map((message) => (
            <ErrorBoundary key={message.id} resetKey={message}
              fallback={(reason, retry) => <MessageFallback content={message.content} error={reason} retry={retry} />}>
              <StreamingMessage
                message={message}
                source={source}
                toolResultMap={toolResultMap}
                linkedToolUseIds={linkedToolUseIds}
                onSubmitAnswers={onSubmitAnswers}
                interactiveQuestions={!questionPrompted}
              />
            </ErrorBoundary>
          ))}
        </div>
      )}
      <PromptCards paneId={paneId} />
      {isStreaming && <StreamingIndicator retryNotice={retryNotice} waiting={waiting} />}
      <StoppedNotice completion={completion} />
      {error && <ChatError error={error} />}
    </div>
  );
}
