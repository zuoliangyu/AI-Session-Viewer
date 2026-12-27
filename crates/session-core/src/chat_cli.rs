//! Shared construction of headless chat CLI processes (desktop + web).
//!
//! The desktop app, the web server and the Codex app-server runtime used to
//! carry three copies of the env whitelist / PATH / credential logic, and they
//! had drifted (web didn't clear the environment, only one copy forwarded
//! `CODEX_HOME`). Everything that decides *how* a CLI is launched lives here;
//! callers only own the transport (Tauri events vs WebSocket).

use std::path::{Path, PathBuf};

use tokio::process::Command;

use crate::chat_prompt::{ChatPrompt, ChatPrompts, PermissionMode};
use crate::cli;
use crate::cli_config::ResolvedCliCredentials;

/// Host variables forwarded to the CLI; everything else is cleared so a
/// stray `ANTHROPIC_*` / session variable from the launching shell can't leak
/// in. Kept deliberately broad on config-location and proxy variables.
const ENV_WHITELIST: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "COMSPEC",
    "TEMP",
    "TMP",
    "TMPDIR",
    "HOME",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERPROFILE",
    "USERNAME",
    "USER",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "NODE_PATH",
    "NVM_DIR",
    "NVM_BIN",
    "NVM_SYMLINK",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMFILES",
    "PROGRAMDATA",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
];

/// Provider credential variables. Always removed first so only the resolved
/// credentials for the chosen source reach the CLI.
const PROVIDER_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CODEX_API_KEY",
    "OPENAI_API_KEY",
    "CODEX_BASE_URL",
    "OPENAI_BASE_URL",
];

/// Reset `cmd`'s environment to the whitelist, prepend the CLI's and node's
/// directories to PATH (entry scripts use `#!/usr/bin/env node`), and inject
/// the resolved provider credentials for `source` ("claude" | "codex").
pub fn apply_cli_env(
    cmd: &mut Command,
    source: &str,
    cli_path: &str,
    credentials: &ResolvedCliCredentials,
) -> Result<(), String> {
    cmd.env_clear();
    for key in ENV_WHITELIST {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    if let Some(path) = compose_path(cli_path)? {
        cmd.env("PATH", path);
    }

    for key in PROVIDER_ENV {
        cmd.env_remove(key);
    }
    match source {
        "codex" => {
            if !credentials.api_key.is_empty() {
                cmd.env("CODEX_API_KEY", &credentials.api_key);
                cmd.env("OPENAI_API_KEY", &credentials.api_key);
            }
            if !credentials.base_url.is_empty() {
                cmd.env("CODEX_BASE_URL", &credentials.base_url);
                cmd.env("OPENAI_BASE_URL", &credentials.base_url);
            }
        }
        "claude" => {
            if !credentials.api_key.is_empty() {
                cmd.env("ANTHROPIC_API_KEY", &credentials.api_key);
                cmd.env("ANTHROPIC_AUTH_TOKEN", &credentials.api_key);
            }
            if !credentials.base_url.is_empty() {
                cmd.env("ANTHROPIC_BASE_URL", &credentials.base_url);
            }
        }
        _ => {}
    }
    Ok(())
}

/// CLI dir, then node's dir, then the host PATH, de-duplicated in order.
fn compose_path(cli_path: &str) -> Result<Option<std::ffi::OsString>, String> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut push = |dir: PathBuf| {
        if !paths.iter().any(|existing| existing == &dir) {
            paths.push(dir);
        }
    };
    if let Some(cli_dir) = Path::new(cli_path).parent().filter(|p| !p.as_os_str().is_empty()) {
        push(cli_dir.to_path_buf());
    }
    if let Some(node_path) = cli::find_node() {
        if let Some(node_dir) = Path::new(&node_path).parent().filter(|p| !p.as_os_str().is_empty()) {
            push(node_dir.to_path_buf());
        }
    }
    if let Some(existing) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&existing) {
            push(dir);
        }
    }
    if paths.is_empty() {
        return Ok(None);
    }
    std::env::join_paths(paths)
        .map(Some)
        .map_err(|e| format!("Failed to compose PATH for chat CLI: {e}"))
}

/// Session ids to resume come from the client. Both CLIs use hyphenated
/// UUIDs; anything else (such as a value starting with `--`) is refused.
pub fn validate_session_id(session_id: &str) -> Result<(), String> {
    if session_id.len() == 36 && uuid::Uuid::parse_str(session_id).is_ok() {
        Ok(())
    } else {
        Err("会话 id 格式无效，无法继续对话".to_string())
    }
}

/// Model names are free text (relays use their own), but never an option.
pub(crate) fn validate_model(model: &str) -> Result<(), String> {
    if model.starts_with('-') || model.chars().any(char::is_control) {
        return Err("模型名称无效".to_string());
    }
    Ok(())
}

// ── Running one turn (shared by the desktop and web chat) ──

/// What a chat turn emits; each front end forwards it its own way.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatEvent {
    /// The thread a Codex turn runs in (known once the thread is open).
    SessionId(String),
    /// Earlier turns of a resumed Codex thread.
    History(serde_json::Value),
    /// One Codex app-server notification.
    Notification {
        method: String,
        params: serde_json::Value,
    },
    /// One stdout line of the Claude CLI (stream-json).
    Stdout(String),
    /// One stderr line of the Claude CLI.
    Stderr(String),
    /// The CLI waits for the user's approval or answers.
    Prompt(ChatPrompt),
    /// The prompt with this id no longer waits.
    PromptResolved(String),
    /// Something the user should know; the turn goes on.
    Notice(String),
}

impl ChatEvent {
    /// The stream line both front ends receive for events that are the same
    /// for every source; `None` for the source-specific ones.
    pub fn common_line(&self) -> Option<String> {
        let line = match self {
            ChatEvent::Prompt(prompt) => serde_json::json!({ "type": "prompt", "data": prompt }),
            ChatEvent::PromptResolved(id) => {
                serde_json::json!({ "type": "prompt_resolved", "data": id })
            }
            ChatEvent::Notice(text) => serde_json::json!({ "type": "notice", "data": text }),
            _ => return None,
        };
        Some(line.to_string())
    }
}

/// One turn of an in-app chat, whichever CLI runs it.
pub struct TurnRequest<'a> {
    /// From `cli::normalize_chat_source`: "claude" | "codex" | "antigravity".
    pub source: &'a str,
    /// The Claude CLI chosen in the settings; empty to detect it.
    pub claude_path: &'a str,
    pub project_dir: &'a str,
    pub prompt: &'a str,
    /// Empty for the CLI's default.
    pub model: &'a str,
    pub permission_mode: PermissionMode,
    pub resume_session_id: Option<&'a str>,
    /// Overrides from the client; empty to use the CLI's own configuration.
    pub api_key: &'a str,
    pub base_url: &'a str,
}

/// Run one turn and stream it to `sink`. `Ok(false)` means it was stopped or
/// failed after reporting why; an `Err` carries the message to show.
pub async fn run_turn(
    turn: TurnRequest<'_>,
    prompts: &ChatPrompts,
    sink: impl ChatSink,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<bool, String> {
    if *cancel.borrow() {
        return Ok(false);
    }
    if let Some(session_id) = turn.resume_session_id {
        validate_session_id(session_id)?;
    }
    validate_model(turn.model)?;
    match turn.source {
        "claude" => crate::claude_chat::run_claude_turn(turn, prompts, sink, cancel).await,
        "codex" => crate::codex_chat::run_codex_turn(turn, prompts, sink, cancel).await,
        "antigravity" => crate::acp_chat::run_antigravity_turn(turn, prompts, sink, cancel).await,
        other => Err(format!("In-app chat does not support source: {other}")),
    }
}

/// Where a turn's events go. `send` resolves to `false` once the client is
/// gone, which stops the turn.
pub trait ChatSink: Clone + Send + Sync + 'static {
    fn send(&self, event: ChatEvent) -> impl std::future::Future<Output = bool> + Send;
}

#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Terminate a CLI and everything it started (it may spawn helpers).
pub(crate) async fn kill_process_tree(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        #[cfg(windows)]
        {
            let mut command = Command::new("taskkill");
            command.args(["/PID", &pid.to_string(), "/T", "/F"]);
            command.creation_flags(CREATE_NO_WINDOW);
            let _ = command.status().await;
        }
        #[cfg(unix)]
        {
            let group = format!("-{pid}");
            let _ = Command::new("kill").args(["-TERM", "--", &group]).status().await;
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let _ = Command::new("kill").args(["-KILL", "--", &group]).status().await;
        }
    }
    let _ = child.kill().await;
}
