/** A note Codex records in a session by itself. */
export type SystemNotice =
  | { kind: "aborted"; detail: string }
  | { kind: "subagent"; agent: string; status: string; detail: string }
  | { kind: "other"; detail: string };

/** The text between `<tag>` and `</tag>`; null when it is anything else. */
function inside(text: string, tag: string): string | null {
  const open = `<${tag}>`, close = `</${tag}>`;
  return text.startsWith(open) && text.endsWith(close)
    ? text.slice(open.length, -close.length).trim() : null;
}

/** Read a notice for display. What can't be read is shown as recorded. */
export function parseNotice(raw: string): SystemNotice {
  const text = raw.trim();
  const aborted = inside(text, "turn_aborted");
  if (aborted !== null) return { kind: "aborted", detail: aborted };

  const report = inside(text, "subagent_notification");
  if (report === null) return { kind: "other", detail: text };
  try {
    // Agents have a path with a name, or just an id; a few digits identify it.
    const { agent_path: path, agent_id: id, status } = JSON.parse(report);
    const name = [path, id].flatMap((value) => typeof value === "string" ? value.split("/").filter(Boolean).slice(-1) : [])[0] ?? "";
    const agent = /^[\da-f]{8}-[\da-f-]{27}$/i.test(name) ? name.slice(0, 8) : name;
    // `status` is a name such as "shutdown", or { completed | errored: text }.
    if (typeof status === "string") return { kind: "subagent", agent, status, detail: report };
    const [state, detail] = Object.entries(status ?? {})[0] ?? ["", null];
    return { kind: "subagent", agent, status: state, detail: typeof detail === "string" && detail.trim() ? detail : report };
  } catch {
    return { kind: "subagent", agent: "", status: "", detail: report };
  }
}
