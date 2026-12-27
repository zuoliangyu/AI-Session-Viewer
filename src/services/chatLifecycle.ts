import type { ChatPaneState } from "../stores/chatStore";
import type { DisplayMessage } from "../types";
import type { ChatMessage } from "../types/chat";

export interface ChatHistorySnapshot {
  source: string;
  filePath: string;
  messages: DisplayMessage[];
  total: number;
  loadedStart: number;
  loading: boolean;
}

/** Where the live area of a session page starts, in history indices. */
export interface LiveBaseline {
  turnId: number;
  source: string;
  filePath: string;
  /** History size when the latest turn started; null while it is unknown. */
  total: number | null;
  /** History size when the pane received its first turn. Cancelled and failed
   *  turns stay in the pane, so the overlap with history starts there. */
  liveTotal: number | null;
  firstPrompt: string;
  startedAt: string;
}

export function chatCompletionSucceeded(payload: unknown): boolean {
  try {
    const value = typeof payload === "string" ? JSON.parse(payload) : payload;
    return value?.success === true;
  } catch { return false; }
}

/** The text blocks of a live or a recorded message. */
export function messageText(message: { content: ReadonlyArray<{ type: string }> }): string {
  return message.content
    .flatMap((block) => block.type === "text" && "text" in block && typeof block.text === "string" ? [block.text] : [])
    .join("\n").trim();
}

/** Whether the reply ends in a question only the live view can answer. One
 *  that came as a prompt was answered, or dropped, during its turn. */
function awaitsAnswer(pane: ChatPaneState, message: ChatMessage): boolean {
  return !pane.questionPrompted && message.content.some((block) => block.type === "tool_use" &&
    block.name.replace(/[^a-z]/gi, "").toLowerCase().endsWith("askuserquestion"));
}

const withoutSpace = (text: string) => text.replace(/\s+/g, "");

/** Whether consecutive recorded texts add up to `reply`. A stream without
 *  message boundaries (ACP) shows several recorded messages as one. */
function isRecordedInParts(reply: string, recorded: string[]): boolean {
  const target = withoutSpace(reply);
  const parts = recorded.map(withoutSpace);
  return target !== "" && parts.some((_, start) => {
    let joined = "";
    for (let index = start; index < parts.length && joined.length < target.length; index++) joined += parts[index];
    return joined === target;
  });
}

/** Keep live content until the final reply is present in newly appended history. */
export function historyHasCompletedTurn(pane: ChatPaneState, history: ChatHistorySnapshot, baselineTotal: number) {
  if (pane.completion !== "success" || pane.isStreaming || history.loading || history.source !== pane.source) return false;
  if (history.total <= baselineTotal) return false;
  const promptIndex = pane.messages.findIndex((message) => message.id === pane.turnPromptId);
  if (promptIndex < 0) return false;
  const replies = pane.messages.slice(promptIndex + 1).filter((message) => message.role === "assistant").reverse();
  // The live view stays until its question is answered.
  if (replies.length === 0 || awaitsAnswer(pane, replies[0])) return false;
  const reply = replies.find((message) => messageText(message));
  if (!reply) return false;
  const texts = history.messages
    .filter((message, index) => history.loadedStart + index >= baselineTotal && message.role === "assistant")
    .map(messageText);
  const recorded = new Set(texts);
  if (recorded.has(messageText(reply))) return true;
  // The CLI may record every block of a message on a line of its own.
  return reply.content.every((block) => block.type !== "text" || !block.text.trim() || recorded.has(block.text.trim()))
    || isRecordedInParts(messageText(reply), texts);
}

/** Adjust a baseline to history that finished loading, or that was rewritten shorter. */
export function updateBaseline(baseline: LiveBaseline, history: ChatHistorySnapshot): LiveBaseline {
  if (history.loading || history.total === 0) return baseline;
  const { total, liveTotal } = baseline;
  if (total !== null && liveTotal !== null && history.total >= total && history.total >= liveTotal) return baseline;
  // The size at the start is unknown, or no longer means anything. Look for
  // the prompt itself, which may be recorded by now.
  const startedAt = Date.parse(baseline.startedAt) - 5_000;
  const prompt = history.messages.findIndex((message) => message.role === "user" &&
    messageText(message) === baseline.firstPrompt && Date.parse(message.timestamp ?? "") >= startedAt);
  const start = prompt < 0 ? history.total : history.loadedStart + prompt;
  return { ...baseline, total: Math.min(total ?? start, start), liveTotal: Math.min(liveTotal ?? start, start) };
}

/**
 * First history index the live area already shows; from there on, history must
 * not be rendered or the turn appears twice. What another client recorded
 * just before our prompt is not in the live area and stays visible. Null when
 * nothing overlaps. `ended`: the pane, once its turn is over.
 */
export function liveHistoryStart(history: ChatHistorySnapshot, baseline: LiveBaseline, ended?: ChatPaneState): number | null {
  const { liveTotal, firstPrompt } = baseline;
  if (liveTotal === null) return null;
  // Without the start of the overlap, a later identical prompt could match.
  if (history.loadedStart > liveTotal || !firstPrompt) return liveTotal;
  for (let index = liveTotal - history.loadedStart; index < history.messages.length; index++) {
    const message = history.messages[index];
    if (message.role === "user" && messageText(message) === firstPrompt) return history.loadedStart + index;
  }
  // The CLI never started: whatever was appended came from somewhere else.
  if (ended?.completion && !ended.messages.some((message) => message.role === "assistant")) return null;
  return liveTotal;
}

/** Whether another client went on with the session after the pane's last turn
 *  ended. The live area would hide that, so history has to take over. */
export function historyContinuedElsewhere(pane: ChatPaneState, history: ChatHistorySnapshot, baselineTotal: number): boolean {
  if (pane.completion === null || pane.isStreaming || history.loading || history.source !== pane.source) return false;
  const promptIndex = pane.messages.findIndex((message) => message.id === pane.turnPromptId);
  if (promptIndex < 0) return false;
  const replies = pane.messages.slice(promptIndex + 1).filter((message) => message.role === "assistant");
  const last = replies[replies.length - 1];
  // A finished reply is only given up for its recorded copy.
  if (pane.completion === "success" && replies.some((message) => messageText(message)) && !awaitsAnswer(pane, last)) return false;
  const latestPrompt = messageText(pane.messages[promptIndex]);
  let step: "prompt" | "next" | "reply" = "prompt";
  for (let index = Math.max(0, baselineTotal - history.loadedStart); index < history.messages.length; index++) {
    const message = history.messages[index];
    if (step === "reply") {
      if (message.role === "assistant") return true;
    } else if (message.role === "user") {
      const text = messageText(message);
      if (step === "prompt") {
        if (text === latestPrompt) step = "next";
      // The CLI records interruptions and its own notes as user messages too.
      } else if (text && !/^(\[Request interrupted|<)/.test(text)) step = "reply";
    }
  }
  return false;
}

/** Newest finished reply with text, for notifications. */
export function latestReply(messages: ChatMessage[]): { id: string; preview: string } | null {
  for (let index = messages.length - 1; index >= 0; index--) {
    const message = messages[index];
    if (message.role !== "assistant" || message.open || message.content.some((block) => block.streaming)) continue;
    const text = messageText(message);
    if (text) return { id: message.id, preview: text.slice(0, 80) };
  }
  return null;
}
