//! Shared construction of headless chat CLI processes (desktop + web).
//!
//! The desktop app, the web server and the Codex app-server runtime used to
//! carry three copies of the env whitelist / PATH / credential logic, and they
//! had drifted (web didn't clear the environment, only one copy forwarded
//! `CODEX_HOME`). Everything that decides *how* a CLI is launched lives here;
//! callers only own the transport (Tauri events vs WebSocket).

use std::path::{Path, PathBuf};

use tokio::process::Command;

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
fn validate_model(model: &str) -> Result<(), String> {
    if model.starts_with('-') || model.chars().any(char::is_control) {
        return Err("模型名称无效".to_string());
    }
    Ok(())
}

/// Arguments for one headless Claude turn:
/// `[--resume=<id>] -p [--model=<m>] --output-format stream-json
///  --include-partial-messages --verbose [--dangerously-skip-permissions] -- <prompt>`.
///
/// Client-supplied values are validated and attached with `=`, so none of
/// them can be read as an option of its own.
pub fn claude_print_args(
    prompt: &str,
    model: &str,
    skip_permissions: bool,
    resume_session_id: Option<&str>,
) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    if let Some(session_id) = resume_session_id {
        validate_session_id(session_id)?;
        args.push(format!("--resume={session_id}"));
    }
    args.push("-p".to_string());
    if !model.is_empty() {
        validate_model(model)?;
        // Claude CLI expects full names like "claude-sonnet-4-6", not the
        // API-style "-latest" aliases.
        args.push(format!(
            "--model={}",
            model.strip_suffix("-latest").unwrap_or(model)
        ));
    }
    args.extend(
        ["--output-format", "stream-json", "--include-partial-messages", "--verbose"]
            .map(String::from),
    );
    if skip_permissions {
        args.push("--dangerously-skip-permissions".to_string());
    }
    // `--` ends option parsing so a prompt starting with `-` is never read as a flag.
    args.push("--".to_string());
    args.push(prompt.to_string());
    Ok(args)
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
}

/// Where a turn's events go. `send` resolves to `false` once the client is
/// gone, which stops the turn.
pub trait ChatSink: Clone + Send + Sync + 'static {
    fn send(&self, event: ChatEvent) -> impl std::future::Future<Output = bool> + Send;
}

/// One headless Claude CLI turn.
pub struct ClaudeTurn<'a> {
    pub cli_path: &'a str,
    pub project_dir: &'a Path,
    pub prompt: &'a str,
    pub model: &'a str,
    pub skip_permissions: bool,
    pub resume_session_id: Option<&'a str>,
    pub credentials: &'a ResolvedCliCredentials,
}

/// Run a Claude turn: spawn the CLI with the shared arguments and
/// environment, stream its stdout/stderr lines to `sink`, and kill its
/// whole process tree when `cancel` fires. Returns whether it succeeded.
pub async fn run_claude_turn(
    turn: ClaudeTurn<'_>,
    sink: impl ChatSink,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<bool, String> {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt, BufReader};

    if *cancel.borrow() {
        return Ok(false);
    }
    let mut cmd = Command::new(turn.cli_path);
    cmd.args(claude_print_args(
        turn.prompt,
        turn.model,
        turn.skip_permissions,
        turn.resume_session_id,
    )?);
    apply_cli_env(&mut cmd, "claude", turn.cli_path, turn.credentials)?;
    cmd.current_dir(turn.project_dir);
    // No interactive terminal: a closed stdin keeps the CLI from waiting on
    // permission prompts.
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd
        .spawn()
        .map_err(|error| format!("Failed to spawn CLI process: {error}"))?;

    fn forward<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
        stream: Option<R>,
        sink: impl ChatSink,
        event: fn(String) -> ChatEvent,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let Some(stream) = stream else { return };
            let mut lines = BufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !sink.send(event(line)).await {
                    break;
                }
            }
        })
    }
    let mut stdout_task = forward(child.stdout.take(), sink.clone(), ChatEvent::Stdout);
    let mut stderr_task = forward(child.stderr.take(), sink, ChatEvent::Stderr);

    let success = tokio::select! {
        status = child.wait() => status.map(|status| status.success()).unwrap_or(false),
        _ = cancel.changed() => {
            kill_process_tree(&mut child).await;
            false
        }
    };
    for task in [&mut stdout_task, &mut stderr_task] {
        if tokio::time::timeout(std::time::Duration::from_secs(5), &mut *task)
            .await
            .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
    Ok(success)
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Terminate a CLI and everything it started (it may spawn helpers).
async fn kill_process_tree(child: &mut tokio::process::Child) {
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

/// Run a Codex turn through the shared `codex app-server`: open (or resume)
/// the thread, report its id and history, then stream notifications until
/// the turn ends. Cancellation or a gone client interrupts the turn. A failed
/// turn is an `Err` carrying Codex's own message; `Ok(false)` means stopped.
pub async fn run_codex_turn(
    credentials: &ResolvedCliCredentials,
    project_dir: &str,
    prompt: &str,
    model: &str,
    resume_thread_id: Option<&str>,
    sink: impl ChatSink,
    cancel: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<bool, String> {
    if *cancel.borrow() {
        return Ok(false);
    }
    if let Some(thread_id) = resume_thread_id {
        validate_session_id(thread_id)?;
    }
    validate_model(model)?;
    let server = crate::codex_app_server::CodexAppServer::global();
    let model = (!model.is_empty()).then_some(model);
    let opened = server
        .open_thread(credentials, project_dir, model, resume_thread_id)
        .await?;
    if *cancel.borrow() {
        return Ok(false);
    }
    let thread_id = opened.thread_id;
    if !sink.send(ChatEvent::SessionId(thread_id.clone())).await {
        return Ok(false);
    }
    if !opened.history_turns.is_null() && !sink.send(ChatEvent::History(opened.history_turns)).await {
        return Ok(false);
    }
    let Some(mut turn) = server
        .start_turn(credentials, &thread_id, prompt, model, Some(project_dir), cancel)
        .await?
    else {
        return Ok(false);
    };
    if *cancel.borrow() {
        turn.interrupt().await?;
        return Ok(false);
    }
    loop {
        let notification = tokio::select! {
            result = turn.recv() => match result {
                Ok(notification) => notification,
                Err(error) => {
                    let _ = turn.interrupt().await;
                    return Err(error);
                }
            },
            _ = cancel.changed() => {
                turn.interrupt().await?;
                return Ok(false);
            }
        };
        let outcome = notification.turn_outcome();
        let failure = notification.failure_message();
        let delivered = sink
            .send(ChatEvent::Notification {
                method: notification.method,
                params: notification.params,
            })
            .await;
        if !delivered {
            turn.interrupt().await?;
            return Ok(false);
        }
        if let Some(success) = outcome {
            return match failure {
                Some(message) => Err(message),
                None => Ok(success),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_args_end_options_before_prompt() {
        let id = "0198c0de-1234-7abc-8def-0123456789ab";
        let args =
            claude_print_args("--dangerously-skip-permissions", "claude-x-latest", false, Some(id))
                .unwrap();
        assert_eq!(args[..2], [format!("--resume={id}"), "-p".to_string()]);
        assert!(args.contains(&"--model=claude-x".to_string()));
        assert!(!args[..args.len() - 1].contains(&"--dangerously-skip-permissions".to_string()));
        assert_eq!(&args[args.len() - 2..], ["--", "--dangerously-skip-permissions"]);
    }

    #[test]
    fn client_values_cannot_become_options() {
        for id in [
            "",
            "abc",
            "--dangerously-skip-permissions",
            "{0198c0de-1234-7abc-8def-0123456789ab}",
            "0198c0de12347abc8def0123456789ab",
            "0198c0de-1234-7abc-8def-0123456789ab --debug",
        ] {
            assert!(claude_print_args("hi", "", false, Some(id)).is_err(), "{id}");
        }
        assert!(claude_print_args("hi", "--mcp-config=x", false, None).is_err());
        assert!(claude_print_args("hi", "a\nb", false, None).is_err());
        assert!(claude_print_args("hi", "vendor/claude-x[1m]", false, None).is_ok());
    }
}
