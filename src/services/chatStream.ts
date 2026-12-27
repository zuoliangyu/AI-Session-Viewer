import type { ChatContentBlock, ChatMessage, TokenUsage } from "../types/chat";
import { generateUUID } from "../utils/id";

// Pure reducers for the live chat stream.

/** One incremental update; the store applies a queue of them once per frame. */
export type StreamDelta =
  | { kind: "claude"; blockIndex: number; blockType: "text" | "thinking"; text: string }
  | { kind: "codex"; itemId: string; text: string }
  /** Text without a start or end event (ACP). `chunkId` is optional there. */
  | { kind: "chunk"; blockType: "text" | "thinking"; chunkId?: string; text: string };

function findLastIndex<T>(items: T[], matches: (item: T) => boolean): number {
  for (let index = items.length - 1; index >= 0; index--) {
    if (matches(items[index])) return index;
  }
  return -1;
}

function replaceAt<T>(items: T[], index: number, value: T): T[] {
  const next = items.slice();
  next[index] = value;
  return next;
}

/** Stream events carry no message id: they belong to the newest open message. */
function openMessageIndex(messages: ChatMessage[]): number {
  return findLastIndex(messages, (message) => message.role === "assistant" && message.open === true);
}

/** Token counts only grow while a message streams, so the largest value is the latest. */
function mergeUsage(previous: TokenUsage | undefined, next: TokenUsage | undefined): TokenUsage | undefined {
  if (!previous || !next) return next ?? previous;
  return {
    inputTokens: Math.max(previous.inputTokens, next.inputTokens),
    outputTokens: Math.max(previous.outputTokens, next.outputTokens),
    cacheCreationInputTokens: Math.max(previous.cacheCreationInputTokens, next.cacheCreationInputTokens),
    cacheReadInputTokens: Math.max(previous.cacheReadInputTokens, next.cacheReadInputTokens),
  };
}

export function closeStreamMessage(messages: ChatMessage[]): ChatMessage[] {
  const index = openMessageIndex(messages);
  return index < 0 ? messages : replaceAt(messages, index, { ...messages[index], open: false });
}

/** `message_start`: always a new message, which ends the previous one. */
export function openStreamMessage(messages: ChatMessage[], message: ChatMessage): ChatMessage[] {
  return [...closeStreamMessage(messages), { ...message, open: true }];
}

export function startStreamBlock(
  messages: ChatMessage[],
  blockIndex: number,
  blockType: "text" | "thinking",
): ChatMessage[] {
  const index = openMessageIndex(messages);
  if (index < 0) return messages;
  const message = messages[index];
  if (message.content.some((block) => block.streamIndex === blockIndex)) return messages;
  const block: ChatContentBlock = { type: blockType, text: "", streamIndex: blockIndex, streaming: true };
  return replaceAt(messages, index, { ...message, content: [...message.content, block] });
}

export function applyStreamUsage(messages: ChatMessage[], usage: TokenUsage): ChatMessage[] {
  const index = openMessageIndex(messages);
  if (index < 0) return messages;
  return replaceAt(messages, index, { ...messages[index], usage: mergeUsage(messages[index].usage, usage) });
}

function applyCodexDelta(messages: ChatMessage[], itemId: string, text: string): ChatMessage[] {
  const index = findLastIndex(messages, (message) => message.role === "assistant" && message.id === itemId);
  if (index < 0) {
    return [...messages, {
      id: itemId,
      role: "assistant",
      content: [{ type: "text", text, streaming: true }],
      timestamp: new Date().toISOString(),
    }];
  }
  const message = messages[index];
  const position = message.content.findIndex((block) => block.type === "text");
  const block = message.content[position];
  // A completed item is final; a late delta would repeat its text.
  if (block?.type !== "text" || !block.streaming) return messages;
  return replaceAt(messages, index, {
    ...message, content: replaceAt<ChatContentBlock>(message.content, position, { ...block, text: block.text + text }),
  });
}

const settledBlocks = (content: ChatContentBlock[]) =>
  content.map((block) => block.streaming ? { ...block, streaming: false } : block);

/** Add blocks to the open message, or start one with them. */
function continueMessage(messages: ChatMessage[], index: number, blocks: ChatContentBlock[]): ChatMessage[] {
  return replaceAt(messages, index, {
    ...messages[index], content: [...settledBlocks(messages[index].content), ...blocks],
  });
}

function beginMessage(messages: ChatMessage[], content: ChatContentBlock[]): ChatMessage[] {
  const index = openMessageIndex(messages);
  const previous = index < 0 ? messages
    : replaceAt(messages, index, { ...messages[index], open: false, content: settledBlocks(messages[index].content) });
  return [...previous, { id: generateUUID(), role: "assistant", open: true, content, timestamp: new Date().toISOString() }];
}

/** Tool calls belong to the text that announced them. */
export function appendToolBlocks(messages: ChatMessage[], blocks: ChatContentBlock[]): ChatMessage[] {
  const index = openMessageIndex(messages);
  return index < 0 ? beginMessage(messages, blocks) : continueMessage(messages, index, blocks);
}

/**
 * Chunks have no message boundaries of their own. Like in the recorded
 * session, a message is thinking, text, then tool calls: text after a tool
 * call, or with another chunk id, starts the next one. Thinking and text can
 * share an id, in any order.
 */
function applyChunk(messages: ChatMessage[], delta: Extract<StreamDelta, { kind: "chunk" }>): ChatMessage[] {
  const { blockType, chunkId, text } = delta;
  const index = openMessageIndex(messages);
  const content = index < 0 ? [] : messages[index].content;
  const last = content[content.length - 1];
  const spoken = last?.type === "text" || last?.type === "thinking";
  const sameMessage = spoken && chunkId !== undefined && last.chunkId === chunkId;
  const position = sameMessage
    ? findLastIndex(content, (block) => block.type === blockType && block.chunkId === chunkId)
    : last?.type === blockType && (!last.chunkId || !chunkId) ? content.length - 1 : -1;
  const target = content[position];
  if (target?.type === "text" || target?.type === "thinking") {
    return replaceAt(messages, index, {
      ...messages[index],
      content: replaceAt<ChatContentBlock>(content, position, { ...target, text: target.text + text, streaming: true }),
    });
  }
  if (!text.trim()) return messages;
  const block: ChatContentBlock = { type: blockType, text, streaming: true, ...(chunkId ? { chunkId } : {}) };
  return sameMessage || (last?.type === "thinking" && blockType === "text")
    ? continueMessage(messages, index, [block])
    : beginMessage(messages, [block]);
}

function applyDelta(messages: ChatMessage[], delta: StreamDelta): ChatMessage[] {
  if (delta.kind === "codex") return applyCodexDelta(messages, delta.itemId, delta.text);
  if (delta.kind === "chunk") return applyChunk(messages, delta);
  const index = openMessageIndex(messages);
  if (index < 0) return messages;
  const message = messages[index];
  // Map by the stream's block index. Hidden blocks (tool input, redacted
  // thinking) occupy an index there but no position in `content`.
  const position = message.content.findIndex((block) => block.streamIndex === delta.blockIndex);
  if (position < 0) {
    // Some relays omit content_block_start.
    const block: ChatContentBlock = {
      type: delta.blockType, text: delta.text, streamIndex: delta.blockIndex, streaming: true,
    };
    return replaceAt(messages, index, { ...message, content: [...message.content, block] });
  }
  const block = message.content[position];
  if ((block.type !== "text" && block.type !== "thinking") || block.type !== delta.blockType || !block.streaming) {
    return messages;
  }
  return replaceAt(messages, index, {
    ...message, content: replaceAt<ChatContentBlock>(message.content, position, { ...block, text: block.text + delta.text }),
  });
}

function sameTarget(left: StreamDelta, right: StreamDelta): boolean {
  if (left.kind === "codex") return right.kind === "codex" && left.itemId === right.itemId;
  if (left.kind === "chunk") {
    return right.kind === "chunk" && left.blockType === right.blockType && left.chunkId === right.chunkId;
  }
  return right.kind === "claude" && left.blockIndex === right.blockIndex && left.blockType === right.blockType;
}

export function queueDelta(queue: StreamDelta[], delta: StreamDelta) {
  const last = queue[queue.length - 1];
  if (last && sameTarget(last, delta)) queue[queue.length - 1] = { ...last, text: last.text + delta.text };
  else queue.push(delta);
}

export function applyStreamDeltas(messages: ChatMessage[], deltas: StreamDelta[]): ChatMessage[] {
  return deltas.reduce(applyDelta, messages);
}

/** Position of the block an incoming complete block stands for, or -1 when it is new. */
function matchBlock(content: ChatContentBlock[], incoming: ChatContentBlock, used: Set<number>): number {
  const find = (matches: (block: ChatContentBlock) => boolean) =>
    content.findIndex((block, position) => !used.has(position) && matches(block));
  if (incoming.type === "tool_use") {
    const { id, name, input } = incoming;
    return find((block) => block.type === "tool_use" &&
      (id ? block.id === id : block.name === name && block.input === input));
  }
  if (incoming.type === "tool_result") {
    const { toolUseId } = incoming;
    return find((block) => block.type === "tool_result" && block.toolUseId === toolUseId);
  }
  // Text has no id. Prefer its streamed copy, then a block that is already
  // complete (a full message repeats the blocks sent before it).
  const { type, text } = incoming;
  const attempts: Array<(current: string, streaming: boolean) => boolean> = [
    (current, streaming) => streaming && current === text,
    (current, streaming) => !streaming && current === text,
    (current, streaming) => streaming && current !== "" && text.startsWith(current),
    (_current, streaming) => streaming,
  ];
  for (const attempt of attempts) {
    const position = find((block) => (block.type === "text" || block.type === "thinking") &&
      block.type === type && attempt(block.text, block.streaming === true));
    if (position >= 0) return position;
  }
  return -1;
}

function mergeBlocks(content: ChatContentBlock[], incoming: ChatContentBlock[]): ChatContentBlock[] {
  const used = new Set<number>();
  const matches = incoming.map((block) => {
    const position = matchBlock(content, block, used);
    if (position >= 0) used.add(position);
    return position;
  });
  // Place a new block next to its neighbour in the event. An event sharing
  // nothing with the message continues it.
  const insertions = new Map<number, ChatContentBlock[]>();
  incoming.forEach((block, index) => {
    if (matches[index] >= 0) return;
    let before = content.length;
    const previous = findLastIndex(matches.slice(0, index), (position) => position >= 0);
    const following = matches.find((position, later) => later > index && position >= 0);
    if (previous >= 0) before = matches[previous] + 1;
    else if (following !== undefined) before = following;
    insertions.set(before, [...(insertions.get(before) ?? []), block]);
  });
  const result: ChatContentBlock[] = [];
  for (let position = 0; position <= content.length; position++) {
    result.push(...(insertions.get(position) ?? []));
    if (position === content.length) break;
    const source = matches.indexOf(position);
    result.push(source < 0 ? content[position] : { ...incoming[source], streamIndex: content[position].streamIndex });
  }
  return result;
}

/**
 * A complete `assistant` event. The CLI sends one event per block or the whole
 * message at once. Both carry the same `message.id`: known ids merge block by
 * block, an unknown id starts a new message.
 */
export function mergeAssistantMessage(messages: ChatMessage[], incoming: ChatMessage): ChatMessage[] {
  let index = incoming.cliMessageId
    ? findLastIndex(messages, (message) => message.role === "assistant" && message.cliMessageId === incoming.cliMessageId)
    : -1;
  if (index < 0) {
    // Relays may omit the id on either side; then only the open message can match.
    const open = openMessageIndex(messages);
    if (open >= 0 && (!incoming.cliMessageId || !messages[open].cliMessageId)) index = open;
  }
  if (index < 0) return [...messages, incoming];
  const message = messages[index];
  return replaceAt(messages, index, {
    ...message,
    cliMessageId: message.cliMessageId ?? incoming.cliMessageId,
    model: incoming.model ?? message.model,
    usage: mergeUsage(message.usage, incoming.usage),
    content: mergeBlocks(message.content, incoming.content),
  });
}

/** Once a turn ends nothing completes the remaining placeholders any more. */
export function settleStream(messages: ChatMessage[]): ChatMessage[] {
  if (!messages.some((message) => message.open || message.content.some((block) => block.streaming))) return messages;
  return messages.flatMap((message): ChatMessage[] => {
    const content = message.content
      .filter((block) => !block.streaming || ((block.type === "text" || block.type === "thinking") && block.text.trim() !== ""))
      .map((block) => block.streaming ? { ...block, streaming: false } : block);
    return content.length > 0 ? [{ ...message, open: false, content }] : [];
  });
}
