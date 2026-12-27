/**
 * `session/update` notifications of the Agent Client Protocol (ACP) v1,
 * https://agentclientprotocol.com. Nothing here is specific to one CLI.
 *
 * Every field but the update kind is treated as optional, and unknown kinds
 * are ignored: agents differ in what they send.
 */
import type { AcpToolCall, ChatContentBlock, ChatMessage } from "../types/chat";
import { appendToolBlocks, type StreamDelta } from "./chatStream";
import { describeToolCall } from "./toolCalls";

/** Tokens in the context window. */
export interface AcpUsage {
  used: number;
  size: number;
}

interface AcpPlanEntry {
  content: string;
  status: string;
}

export type AcpAction =
  | { action: "session_id"; id: string }
  | { action: "delta"; delta: StreamDelta }
  | { action: "tool"; call: AcpToolCall }
  | { action: "plan"; entries: AcpPlanEntry[] }
  | { action: "usage"; usage: AcpUsage }
  | null;

type Fields = Record<string, unknown>;

const isObject = (value: unknown): value is Fields => typeof value === "object" && value !== null && !Array.isArray(value);
const objects = (value: unknown) => Array.isArray(value) ? value.filter(isObject) : [];
const string = (value: unknown) => typeof value === "string" && value !== "" ? value : undefined;
const isEmpty = (value: unknown) => value == null || (isObject(value) && Object.keys(value).length === 0);

/** The text of a content block; empty for images and audio. */
function contentText(value: unknown): string {
  if (typeof value === "string") return value;
  if (!isObject(value)) return "";
  if (typeof value.text === "string") return value.text;
  if (isObject(value.resource)) return string(value.resource.text) ?? string(value.resource.uri) ?? "";
  return string(value.uri) ?? "";
}

function readToolCall(update: Fields): AcpToolCall | null {
  const id = string(update.toolCallId);
  if (!id) return null;
  const call: AcpToolCall = { id };
  const title = string(update.title), kind = string(update.kind), status = string(update.status);
  if (title) call.title = title;
  if (kind) call.kind = kind;
  if (status) call.status = status;
  // Updates may repeat these as `{}`, which says nothing new.
  if (!isEmpty(update.rawInput)) call.rawInput = update.rawInput;
  if (!isEmpty(update.rawOutput)) call.rawOutput = update.rawOutput;
  // A list replaces the previous one. A terminal only names itself here; its
  // output, if any, comes as `rawOutput`.
  if (Array.isArray(update.content)) {
    call.texts = [];
    call.diffs = [];
    for (const item of objects(update.content)) {
      if (item.type === "diff") {
        call.diffs.push({
          path: string(item.path) ?? "", oldText: string(item.oldText) ?? null, newText: string(item.newText) ?? "",
        });
      } else if (item.type !== "terminal") {
        const text = contentText(item.content ?? item);
        if (text) call.texts.push(text);
      }
    }
  }
  const [location] = objects(update.locations);
  if (location && string(location.path)) {
    call.path = string(location.path);
    call.line = typeof location.line === "number" ? location.line : undefined;
  }
  return call;
}

export function parseAcpLine(line: string): AcpAction {
  let data: unknown;
  try { data = JSON.parse(line); } catch { return null; }
  if (!isObject(data)) return null;
  if (data.type === "session_id") {
    const id = string(data.data);
    return id ? { action: "session_id", id } : null;
  }
  if (data.type !== "notification" || data.method !== "session/update" || !isObject(data.params)) return null;
  const update = data.params.update;
  if (!isObject(update)) return null;

  switch (update.sessionUpdate) {
    case "agent_message_chunk":
    case "agent_thought_chunk": {
      const text = contentText(update.content);
      if (!text) return null;
      const blockType = update.sessionUpdate === "agent_message_chunk" ? "text" : "thinking";
      return { action: "delta", delta: { kind: "chunk", blockType, chunkId: string(update.messageId), text } };
    }
    case "tool_call":
    case "tool_call_update": {
      const call = readToolCall(update);
      return call && { action: "tool", call };
    }
    case "plan":
      return {
        action: "plan",
        entries: objects(update.entries).flatMap((entry) => {
          const content = string(entry.content);
          return content ? [{ content, status: string(entry.status) ?? "pending" }] : [];
        }),
      };
    case "usage_update":
      return typeof update.used === "number" && typeof update.size === "number"
        ? { action: "usage", usage: { used: update.used, size: update.size } }
        : null;
    // user_message_chunk: the pane already shows what was sent.
    default:
      return null;
  }
}

/** Names the shared tool viewers know the ACP tool kinds by. */
const KIND_TOOLS = new Map([
  ["read", "read"], ["edit", "edit"], ["search", "grep"], ["execute", "bash"], ["fetch", "webfetch"],
]);

/** Name and input for the shared tool viewers. What they don't understand is
 *  shown under the agent's title with its raw input. */
function describeAcpCall(call: AcpToolCall): { name: string; input: string } {
  const { title, kind, diffs = [], rawInput } = call;
  const pretty = (value: unknown) => JSON.stringify(value, null, 2);
  if (diffs.length === 1) {
    const [{ path, oldText, newText }] = diffs;
    return oldText === null
      ? { name: "Write", input: pretty({ file_path: path, content: newText }) }
      : { name: "Edit", input: pretty({ file_path: path, old_string: oldText, new_string: newText }) };
  }
  if (diffs.length > 1) return { name: title ?? "Edit files", input: pretty(diffs) };

  const input: Fields = isObject(rawInput) ? rawInput : {};
  const attempts: Array<[string | undefined, Fields]> = [
    [title, input],
    [KIND_TOOLS.get(kind ?? ""), input],
  ];
  if (kind === "read" && call.path) attempts.push(["read", { ...input, file_path: call.path, offset: call.line }]);
  if (kind === "execute") {
    // A title may also be a description; only a quoted one is the command.
    const command = string(rawInput) ?? /^`([^`]+)`$/.exec(title ?? "")?.[1];
    if (command) attempts.push(["bash", { ...input, command }]);
  }
  for (const [name, fields] of attempts) {
    if (!name) continue;
    const compact = JSON.stringify(fields);
    const described = describeToolCall(name, compact);
    // An input that was not understood comes back unchanged.
    if (described.input !== compact) return { name: described.name, input: described.input };
  }
  return {
    name: title ?? kind ?? "tool",
    input: rawInput === undefined ? call.path ?? "" : string(rawInput) ?? pretty(rawInput),
  };
}

function outputText(call: AcpToolCall): string {
  if (call.texts?.length) return call.texts.join("\n");
  const { rawOutput, status } = call;
  // The diff already shows what an edit did.
  if (rawOutput === undefined || (call.diffs?.length && status !== "failed")) return "";
  if (typeof rawOutput === "string") return rawOutput;
  if (isObject(rawOutput)) {
    for (const key of ["output", "stdout", "text", "content", "error", "message"]) {
      const value = string(rawOutput[key]);
      if (value) return value;
    }
  }
  return JSON.stringify(rawOutput, null, 2);
}

function toolBlocks(call: AcpToolCall): ChatContentBlock[] {
  const failed = call.status === "failed";
  const output = outputText(call) || (failed ? "failed" : "");
  return [
    { type: "tool_use", id: call.id, ...describeAcpCall(call), acpCall: call },
    ...(output ? [{ type: "tool_result" as const, toolUseId: call.id, content: output, isError: failed }] : []),
  ];
}

/** Replace the blocks of tool `id` in the current turn; null if it has none. */
function replaceToolBlocks(
  messages: ChatMessage[],
  id: string,
  create: (previous: AcpToolCall | undefined) => ChatContentBlock[],
): ChatMessage[] | null {
  for (let index = messages.length - 1; index >= 0; index--) {
    const message = messages[index];
    if (message.role === "user") return null;
    const position = message.content.findIndex((block) => block.type === "tool_use" && block.id === id);
    const block = message.content[position];
    if (block?.type !== "tool_use") continue;
    const content = message.content.flatMap((item, at) =>
      at === position ? create(block.acpCall)
        : item.type === "tool_result" && item.toolUseId === id ? [] : [item]);
    return messages.map((item, at) => at === index ? { ...message, content } : item);
  }
  return null;
}

/** A new tool call, or an update merged into the one with the same id. */
export function applyAcpToolCall(messages: ChatMessage[], call: AcpToolCall): ChatMessage[] {
  return replaceToolBlocks(messages, call.id, (previous) => toolBlocks({ ...previous, ...call }))
    ?? appendToolBlocks(messages, toolBlocks(call));
}

const PLAN_ID = "acp-plan";
const PLAN_MARKS = new Map([["completed", "[x]"], ["in_progress", "[~]"]]);

/** The agent's plan; every update carries the whole list, so a turn shows one. */
export function applyAcpPlan(messages: ChatMessage[], entries: AcpPlanEntry[]): ChatMessage[] {
  const blocks: ChatContentBlock[] = [{
    type: "tool_use", id: PLAN_ID, name: "Plan",
    input: entries.map((entry) => `${PLAN_MARKS.get(entry.status) ?? "[ ]"} ${entry.content}`).join("\n"),
  }];
  const replaced = replaceToolBlocks(messages, PLAN_ID, () => blocks);
  if (replaced) return replaced;
  return entries.length > 0 ? appendToolBlocks(messages, blocks) : messages;
}
