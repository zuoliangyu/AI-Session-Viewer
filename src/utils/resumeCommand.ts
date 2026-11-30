/** CLI command that resumes `sessionId` for a session source. Kept in one
 *  place so every "复制续聊命令" button stays in sync with the backend's
 *  `sources::resume_command` (crates/session-core/src/sources.rs). Gemini CLI
 *  and Antigravity's `agy` look the id up in the current project, so the
 *  command must run in the session's project directory; only Antigravity
 *  CLI sessions are resumable (see `sessionSupportsResume`). */
export function getResumeCommand(source: string, sessionId: string): string {
  switch (source) {
    case "codex":
      return `codex resume ${sessionId}`;
    case "grok":
      return `grok -r ${sessionId}`;
    case "omp":
      return `omp --resume ${sessionId}`;
    case "gemini":
      return `gemini --resume ${sessionId}`;
    case "antigravity":
      return `agy --resume ${sessionId}`;
    default:
      return `claude --resume ${sessionId}`;
  }
}
