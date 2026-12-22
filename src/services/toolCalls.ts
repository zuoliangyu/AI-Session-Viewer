/**
 * One vocabulary for the tool calls of every agent. Claude, Codex, Gemini CLI
 * and Antigravity name the same action (and its arguments) differently; this
 * maps them to the names the shared tool viewers understand.
 */
import type { DisplayContentBlock } from "../types";

export type ToolKind = "read" | "edit" | "write" | "command" | "search" | "web" | "other";

/** One replaced piece of a file. */
export interface EditHunk {
  before: string;
  after: string;
}

export interface FileEdit {
  path: string;
  movedTo?: string;
  action: "add" | "update" | "delete";
  hunks: EditHunk[];
}

export interface ToolCall {
  kind: ToolKind;
  /** Name for the shared viewer ("Read", "Bash", ...), or the original name. */
  name: string;
  /** Input for the shared viewer: JSON with its field names, or the original text. */
  input: string;
  /** Files the call reads or changes. */
  files: string[];
  /** Set when the call is several edits, which one before/after pair can't show. */
  edits?: FileEdit[];
}

type Input = Record<string, unknown>;
export type ToolCallBlock = Extract<DisplayContentBlock, { type: "tool_use" | "function_call" }>;

// Keys are lowercase without separators. `mcp__server__tool` names never match,
// so an unrelated tool cannot be mistaken for a built-in one.
const TOOL_TABLE: Record<string, [ToolKind, string]> = {
  // Claude, Grok, OMP
  read: ["read", "Read"],
  notebookread: ["read", "Read"],
  edit: ["edit", "Edit"],
  multiedit: ["edit", "MultiEdit"],
  write: ["write", "Write"],
  bash: ["command", "Bash"],
  grep: ["search", "Grep"],
  glob: ["search", "Glob"],
  webfetch: ["web", "WebFetch"],
  websearch: ["web", "WebSearch"],
  // Codex
  shell: ["command", "Bash"],
  localshell: ["command", "Bash"],
  localshellcall: ["command", "Bash"],
  shellcommand: ["command", "Bash"],
  containerexec: ["command", "Bash"],
  execcommand: ["command", "Bash"],
  applypatch: ["edit", "ApplyPatch"],
  viewimage: ["read", "Read"],
  // Gemini CLI
  readfile: ["read", "Read"],
  readmanyfiles: ["read", "ReadMany"],
  writefile: ["write", "Write"],
  replace: ["edit", "Edit"],
  runshellcommand: ["command", "Bash"],
  searchfilecontent: ["search", "Grep"],
  grepsearch: ["search", "Grep"],
  listdirectory: ["search", "List"],
  googlewebsearch: ["web", "WebSearch"],
  // Antigravity
  runcommand: ["command", "Bash"],
  viewfile: ["read", "Read"],
  writetofile: ["write", "Write"],
  replacefilecontent: ["edit", "Edit"],
  multireplacefilecontent: ["edit", "MultiEdit"],
  findbyname: ["search", "Glob"],
  listdir: ["search", "List"],
  readurlcontent: ["web", "WebFetch"],
  searchweb: ["web", "WebSearch"],
};
// A Map, so a tool called "constructor" doesn't find an inherited property.
const TOOLS = new Map(Object.entries(TOOL_TABLE));

const toolKey = (name: string) => name.trim().toLowerCase().replace(/[\s_.-]+/g, "");

function parseObject(text: string): Input | null {
  try {
    const value: unknown = JSON.parse(text);
    return value && typeof value === "object" && !Array.isArray(value) ? value as Input : null;
  } catch {
    return null;
  }
}

/** The first of `keys` holding a string. */
function text(input: Input, ...keys: string[]): string | undefined {
  for (const key of keys) {
    const value = input[key];
    if (typeof value === "string") return value;
  }
  return undefined;
}

function number(input: Input, ...keys: string[]): number | undefined {
  for (const key of keys) {
    const value = Number(input[key]);
    if (input[key] != null && input[key] !== "" && Number.isFinite(value)) return value;
  }
  return undefined;
}

const pathOf = (input: Input) => text(input,
  "file_path", "filePath", "path", "absolute_path", "Path", "AbsolutePath", "TargetFile", "target_file", "notebook_path");

/** `["bash", "-lc", "ls"]` is the command `ls`; other argv lists are joined. */
function commandOf(input: Input): string | undefined {
  const direct = text(input, "command", "cmd", "CommandLine");
  if (direct !== undefined) return direct;
  const nested = input.action && typeof input.action === "object" ? input.action as Input : null;
  const argv = input.command ?? input.cmd ?? nested?.command;
  if (!Array.isArray(argv) || !argv.every((word) => typeof word === "string")) return undefined;
  if (argv.length === 3 && /^-(?:l?c|Command)$/i.test(argv[1])) return argv[2];
  return argv.join(" ");
}

/** The patch inside a command such as `apply_patch <<'EOF' ... EOF`. */
function patchInCommand(command: string): FileEdit[] | null {
  if (!/^\s*(?:cd\s[^\n]*&&\s*)?(?:apply_patch|applypatch)\b/.test(command)) return null;
  return parsePatch(command);
}

/**
 * Parse Codex's `*** Begin Patch` format. Returns null when the text isn't
 * such a patch. A patch cut off by the display limit yields what is there.
 */
export function parsePatch(source: string): FileEdit[] | null {
  const lines = source.replace(/\r\n/g, "\n").split("\n");
  // The marker may follow the command on the same line: `apply_patch '*** Begin Patch`.
  const begin = lines.findIndex((line) => /(?:^|[\s'"])\*\*\* Begin Patch\s*$/.test(line));
  if (begin < 0) return null;

  const files: FileEdit[] = [];
  let file: FileEdit | undefined;
  let before: string[] = [];
  let after: string[] = [];
  const flush = () => {
    if (file && (before.length || after.length)) {
      file.hunks.push({ before: before.join("\n"), after: after.join("\n") });
    }
    before = [];
    after = [];
  };

  for (const line of lines.slice(begin + 1)) {
    const header = /^\*\*\* (Add|Update|Delete) File: (.+)$/.exec(line);
    if (header) {
      flush();
      file = { path: header[2].trim(), action: header[1].toLowerCase() as FileEdit["action"], hunks: [] };
      files.push(file);
      continue;
    }
    if (line.trim() === "*** End Patch") break;
    if (!file) {
      if (line.trim()) return null;
      continue;
    }
    const moved = /^\*\*\* Move to: (.+)$/.exec(line);
    if (moved) file.movedTo = moved[1].trim();
    else if (line.startsWith("@@")) flush();
    else if (line.startsWith("+")) after.push(line.slice(1));
    else if (line.startsWith("-")) before.push(line.slice(1));
    else if (line.startsWith(" ") || line === "") {
      before.push(line.slice(1));
      after.push(line.slice(1));
    }
    // Anything else (`*** End of File`, a truncation mark) carries no content.
  }
  flush();
  return files.length ? files : null;
}

/** MultiEdit's `edits`, or Antigravity's `ReplacementChunks`. */
function multiEdits(input: Input): FileEdit[] | null {
  const path = pathOf(input);
  let list = input.edits ?? input.ReplacementChunks;
  if (typeof list === "string") {
    try { list = JSON.parse(list); } catch { return null; }
  }
  if (!path || !Array.isArray(list)) return null;
  const hunks: EditHunk[] = [];
  for (const item of list) {
    if (!item || typeof item !== "object") return null;
    const before = text(item as Input, "old_string", "TargetContent");
    const after = text(item as Input, "new_string", "ReplacementContent");
    if (before === undefined && after === undefined) return null;
    hunks.push({ before: before ?? "", after: after ?? "" });
  }
  return hunks.length ? [{ path, action: "update", hunks }] : null;
}

const editedFiles = (edits: FileEdit[]) => edits.map((edit) => edit.movedTo ?? edit.path);

/**
 * Describe a tool call. Whatever can't be understood keeps its original name
 * and input, so nothing is hidden.
 */
export function describeToolCall(name: string, rawInput: string): ToolCall {
  const known = TOOLS.get(toolKey(name));
  const kind: ToolKind = known ? known[0] : "other";
  const viewer = known ? known[1] : name;
  const raw: ToolCall = { kind, name, input: rawInput, files: [] };
  if (kind === "other") return raw;

  const input = parseObject(rawInput);
  if (viewer === "ApplyPatch") {
    const edits = parsePatch(input ? text(input, "input", "patch") ?? commandOf(input) ?? "" : rawInput);
    return edits ? { ...raw, edits, files: editedFiles(edits) } : raw;
  }
  if (!input) return raw;

  // The original fields stay next to the mapped ones, so the raw view of the
  // shared viewer still shows everything the agent sent.
  const mapped = (fields: Input, files: string[] = []): ToolCall => {
    const defined = Object.entries(fields).filter(([, value]) => value !== undefined);
    return { kind, name: viewer, input: JSON.stringify({ ...input, ...Object.fromEntries(defined) }, null, 2), files };
  };
  const path = pathOf(input);

  switch (viewer) {
    case "Read": {
      if (!path) return raw;
      const start = number(input, "offset", "StartLine", "start_line");
      const end = number(input, "EndLine", "end_line");
      const limit = number(input, "limit") ?? (start !== undefined && end !== undefined ? end - start : undefined);
      return mapped({ file_path: path, offset: start, limit }, [path]);
    }
    case "ReadMany": {
      const list = input.paths ?? input.include;
      const files = Array.isArray(list) ? list.filter((item): item is string => typeof item === "string") : [];
      return { ...raw, files };
    }
    case "Write": {
      const content = text(input, "content", "CodeContent");
      return path && content !== undefined ? mapped({ file_path: path, content }, [path]) : { ...raw, files: path ? [path] : [] };
    }
    case "MultiEdit": {
      const edits = multiEdits(input);
      return edits ? { ...raw, edits, files: editedFiles(edits) } : { ...raw, files: path ? [path] : [] };
    }
    case "Edit": {
      const before = text(input, "old_string", "TargetContent");
      const after = text(input, "new_string", "ReplacementContent");
      return path && (before !== undefined || after !== undefined)
        ? mapped({ file_path: path, old_string: before ?? "", new_string: after ?? "" }, [path])
        : { ...raw, files: path ? [path] : [] };
    }
    case "Bash": {
      const command = commandOf(input);
      if (command === undefined) return raw;
      const edits = patchInCommand(command);
      if (edits) return { kind: "edit", name, input: rawInput, edits, files: editedFiles(edits) };
      return mapped({ command });
    }
    case "Grep":
    case "Glob": {
      const pattern = text(input, "pattern", "Query", "query", "Pattern");
      if (pattern === undefined) return raw;
      return mapped({ pattern, path: text(input, "path", "dir_path", "SearchPath", "SearchDirectory") });
    }
    default:
      return raw;
  }
}

const described = new WeakMap<DisplayContentBlock, ToolCall>();

/** `describeToolCall` of a call block, computed once per block. */
export function describeBlock(block: ToolCallBlock): ToolCall {
  let call = described.get(block);
  if (!call) {
    call = describeToolCall(block.name, block.type === "tool_use" ? block.input : block.arguments);
    described.set(block, call);
  }
  return call;
}

/** What a run of tool calls did, for the collapsed activity line. */
export interface ActivitySummary {
  /** Distinct file names, in order of first use. */
  read: string[];
  edited: string[];
  commands: number;
  searches: number;
  web: number;
  other: number;
}

export const fileName = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;

export function summarizeActivity(blocks: DisplayContentBlock[]): ActivitySummary {
  const read = new Map<string, string>();
  const edited = new Map<string, string>();
  const summary = { commands: 0, searches: 0, web: 0, other: 0 };
  for (const block of blocks) {
    if (block.type !== "tool_use" && block.type !== "function_call") continue;
    const call = describeBlock(block);
    const files = call.kind === "read" ? read : call.kind === "edit" || call.kind === "write" ? edited : null;
    if (files && call.files.length) {
      for (const path of call.files) files.set(path, fileName(path));
    } else if (call.kind === "command") summary.commands++;
    else if (call.kind === "search") summary.searches++;
    else if (call.kind === "web") summary.web++;
    else summary.other++;
  }
  return { read: [...read.values()], edited: [...edited.values()], ...summary };
}
