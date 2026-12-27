use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::{mpsc, watch, Mutex};

use session_core::chat_cli;
use session_core::chat_prompt::{ChatPrompts, PermissionMode, PromptAnswer};
use session_core::cli;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatRequest {
    action: String,         // "start" | "continue" | "cancel" | "answer"
    source: Option<String>, // "claude" | "codex" | "antigravity"
    project_path: Option<String>,
    prompt: Option<String>,
    model: Option<String>,
    session_id: Option<String>,
    /// "ask" | "acceptEdits" | "full"; older clients only send
    /// `skip_permissions`.
    permission_mode: Option<String>,
    skip_permissions: Option<bool>,
    /// The client can show approvals and questions.
    supports_prompts: Option<bool>,
    cli_path: Option<String>,
    api_key: Option<String>,
    base_url: Option<String>,
    // "answer" only
    prompt_id: Option<String>,
    answer: Option<PromptAnswer>,
}

impl ChatRequest {
    fn permission_mode(&self, source: &str) -> Result<PermissionMode, String> {
        // The old switch never had an effect on Codex; it must not start to
        // mean full access there.
        let skip = source == "claude" && self.skip_permissions.unwrap_or(false);
        PermissionMode::from_request(self.permission_mode.as_deref(), skip)
    }
}

/// Server-side switches for what a chat client may request. All are off by
/// default so a reachable server can't be driven into running an agent without
/// permission prompts, approving its actions remotely, or against an
/// attacker-chosen API endpoint.
#[derive(Clone, Copy, Debug, Default)]
pub struct ChatPolicy {
    pub allow_skip_permissions: bool,
    pub allow_approvals: bool,
    pub allow_client_credentials: bool,
}

impl ChatPolicy {
    fn check(&self, mode: PermissionMode, api_key: &str, base_url: &str) -> Result<(), String> {
        if mode == PermissionMode::Full && !self.allow_skip_permissions {
            return Err(
                "服务器未开启跳过权限（启动时需加 --allow-skip-permissions 或 ASV_ALLOW_SKIP_PERMISSIONS=true）"
                    .to_string(),
            );
        }
        if mode == PermissionMode::AcceptEdits
            && !self.allow_approvals
            && !self.allow_skip_permissions
        {
            return Err(
                "服务器未开启审批，不能自动接受编辑（启动时需加 --allow-approvals 或 ASV_ALLOW_APPROVALS=true）"
                    .to_string(),
            );
        }
        if (!api_key.trim().is_empty() || !base_url.trim().is_empty())
            && !self.allow_client_credentials
        {
            return Err(
                "服务器不接受客户端传入的 API Key / Base URL（启动时需加 --allow-client-credentials 或 ASV_ALLOW_CLIENT_CREDENTIALS=true）"
                    .to_string(),
            );
        }
        Ok(())
    }
}

pub async fn chat_ws_handler(ws: WebSocketUpgrade, policy: ChatPolicy) -> Response {
    ws.on_upgrade(move |socket| handle_chat_socket(socket, policy))
}

fn canonicalize_existing_dir(path: &str) -> Result<PathBuf, String> {
    if path.trim().is_empty() {
        return Err("Project path is required".to_string());
    }

    let canonical = PathBuf::from(path)
        .canonicalize()
        .map_err(|e| format!("Failed to resolve project path: {}", e))?;

    if !canonical.is_dir() {
        return Err("Project path must be a directory".to_string());
    }

    Ok(canonical)
}

fn allowed_project_roots(source: &str) -> Result<Vec<PathBuf>, String> {
    let projects = match source {
        "codex" => session_core::provider::codex::get_projects(),
        "antigravity" => session_core::provider::antigravity::get_projects(),
        _ => session_core::provider::claude::get_projects(),
    }?;
    let mut roots = Vec::new();
    for project in projects {
        let display_path = project.display_path;
        if display_path.trim().is_empty() {
            continue;
        }

        let path = PathBuf::from(&display_path);
        if !path.exists() || !path.is_dir() {
            continue;
        }

        if let Ok(canonical) = path.canonicalize() {
            roots.push(canonical);
        }
    }

    roots.sort();
    roots.dedup();

    if roots.is_empty() {
        Err(format!(
            "No accessible {} project directories are available",
            source
        ))
    } else {
        Ok(roots)
    }
}

fn path_is_within_any_root(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

fn resolve_project_dir(source: &str, project_path: &str) -> Result<PathBuf, String> {
    let requested = canonicalize_existing_dir(project_path)?;
    let allowed_roots = allowed_project_roots(source)?;

    if path_is_within_any_root(&requested, &allowed_roots) {
        Ok(requested)
    } else {
        Err(format!(
            "Project path is outside the allowed {} project directories",
            source
        ))
    }
}

/// A running turn: how to stop it, and its open approvals and questions.
struct ActiveTurn {
    cancel: watch::Sender<bool>,
    prompts: ChatPrompts,
}

async fn handle_chat_socket(mut socket: WebSocket, policy: ChatPolicy) {
    let (tx, mut rx) = mpsc::channel::<String>(100);
    let turns = Arc::new(Mutex::new(HashMap::<String, ActiveTurn>::new()));
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            Some(message) = rx.recv() => {
                match tokio::time::timeout(std::time::Duration::from_secs(10), socket.send(Message::Text(message.into()))).await {
                    Ok(Ok(())) => {},
                    _ => break,
                }
            }
            Some(finished) = tasks.join_next() => {
                if let Err(error) = finished { tracing::warn!("Chat task failed: {error}"); }
            }
            message = socket.recv() => {
                let text = match message {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => continue,
                };
                let request: ChatRequest = match serde_json::from_str(&text) {
                    Ok(request) => request,
                    Err(error) => {
                        if tx.try_send(chat_error(None, format!("Invalid request: {error}"))).is_err() { break; }
                        continue;
                    }
                };
                if request.action == "cancel" {
                    let sender = {
                        let turns = turns.lock().await;
                        request.session_id.as_ref().and_then(|id| turns.get(id).map(|turn| turn.cancel.clone()))
                    };
                    if let Some(sender) = sender {
                        sender.send_replace(true);
                    }
                    continue;
                }
                if request.action == "answer" {
                    let (Some(id), Some(prompt_id), Some(answer)) = (request.session_id, request.prompt_id, request.answer) else {
                        continue;
                    };
                    // Only turns of this connection are known here, so nobody
                    // else's prompts can be answered.
                    let prompts = turns.lock().await.get(&id).map(|turn| turn.prompts.clone());
                    if let Some(Err(error)) = prompts.map(|prompts| prompts.answer(&prompt_id, answer)) {
                        let notice = chat_cli::ChatEvent::Notice(error);
                        if tx.try_send(socket_message(&id, notice)).is_err() { break; }
                    }
                    continue;
                }
                let routing_id = request.session_id.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let duplicate = turns.lock().await.contains_key(&routing_id);
                let validation = (|| {
                    if !matches!(request.action.as_str(), "start" | "continue") {
                        return Err(format!("Unknown action: {}", request.action));
                    }
                    if duplicate {
                        return Err("Chat session already has an active task".to_string());
                    }
                    let source = cli::normalize_chat_source(request.source.as_deref().unwrap_or("claude"))?;
                    let mode = request.permission_mode(source)?;
                    policy.check(mode, request.api_key.as_deref().unwrap_or(""), request.base_url.as_deref().unwrap_or(""))?;
                    Ok((source, mode))
                })();
                let (source, mode) = match validation {
                    Ok(valid) => valid,
                    Err(error) => {
                        if tx.try_send(chat_error(Some(&routing_id), error)).is_err() { break; }
                        continue;
                    }
                };
                let supports_prompts = request.supports_prompts.unwrap_or(false);
                let prompts = ChatPrompts::new(policy.allow_approvals && supports_prompts);
                let (cancel_tx, mut cancel_rx) = watch::channel(false);
                turns.lock().await.insert(routing_id.clone(), ActiveTurn { cancel: cancel_tx, prompts: prompts.clone() });
                let turns = turns.clone();
                let tx = tx.clone();
                tasks.spawn(async move {
                    // Codex and Antigravity report their id once the session is open.
                    if source == "claude" {
                        let acknowledgement = serde_json::json!({ "type": "session_id", "data": routing_id, "sessionId": routing_id }).to_string();
                        if tx.send(acknowledgement).await.is_err() { return routing_id; }
                    }
                    let sink = SocketSink { tx: tx.clone(), routing_id: routing_id.clone() };
                    if supports_prompts && !policy.allow_approvals && mode != PermissionMode::Full {
                        let notice = "服务器未开启审批，需要确认的操作会被自动拒绝（启动时加 --allow-approvals 可开启）";
                        chat_cli::ChatSink::send(&sink, chat_cli::ChatEvent::Notice(notice.to_string())).await;
                    }
                    let success = match run_web_turn(source, &request, mode, &routing_id, &prompts, sink, &mut cancel_rx).await {
                        Ok(success) => success,
                        Err(error) => { let _ = tx.send(chat_error(Some(&routing_id), error)).await; false }
                    };
                    turns.lock().await.remove(&routing_id);
                    let _ = tx.send(serde_json::json!({ "type": "complete", "success": success, "sessionId": routing_id }).to_string()).await;
                    routing_id
                });
            }
        }
    }
    // These tasks belong to this connection. Unblock output senders first,
    // then cancel and join every task so no CLI or turn is left detached.
    drop(rx);
    drop(tx);
    let senders: Vec<_> = turns.lock().await.values().map(|turn| turn.cancel.clone()).collect();
    cancel_connection_tasks(&senders, &mut tasks).await;
}

async fn cancel_connection_tasks(
    cancellations: &[watch::Sender<bool>],
    tasks: &mut tokio::task::JoinSet<String>,
) {
    for sender in cancellations {
        sender.send_replace(true);
    }
    while tasks.join_next().await.is_some() {}
}

fn chat_error(routing_id: Option<&str>, error: String) -> String {
    serde_json::json!({ "type": "error", "data": error, "sessionId": routing_id }).to_string()
}

/// Forwards a turn's events to the socket, tagged with the routing id. A
/// closed socket stops the turn.
#[derive(Clone)]
struct SocketSink {
    tx: mpsc::Sender<String>,
    routing_id: String,
}

impl chat_cli::ChatSink for SocketSink {
    fn send(&self, event: chat_cli::ChatEvent) -> impl std::future::Future<Output = bool> + Send {
        let message = socket_message(&self.routing_id, event);
        let tx = self.tx.clone();
        async move { tx.send(message).await.is_ok() }
    }
}

/// The frame a turn's event is sent as, tagged with its routing id.
fn socket_message(id: &str, event: chat_cli::ChatEvent) -> String {
    use chat_cli::ChatEvent;
    let common = event.common_line();
    match event {
        ChatEvent::SessionId(session_id) => {
            serde_json::json!({ "type": "session_id", "data": session_id, "sessionId": id })
        }
        ChatEvent::History(turns) => {
            serde_json::json!({ "type": "history", "data": turns, "sessionId": id })
        }
        ChatEvent::Notification { method, params } => serde_json::json!({
            "type": "output",
            "data": serde_json::json!({ "type": "notification", "method": method, "params": params }).to_string(),
            "sessionId": id,
        }),
        ChatEvent::Stdout(line) => serde_json::json!({ "type": "output", "data": line, "sessionId": id }),
        ChatEvent::Stderr(line) => serde_json::json!({ "type": "error", "data": line, "sessionId": id }),
        ChatEvent::Prompt(_) | ChatEvent::PromptResolved(_) | ChatEvent::Notice(_) => {
            serde_json::json!({ "type": "output", "data": common, "sessionId": id })
        }
    }
    .to_string()
}

async fn run_web_turn(
    source: &str,
    request: &ChatRequest,
    permission_mode: PermissionMode,
    routing_id: &str,
    prompts: &ChatPrompts,
    sink: SocketSink,
    cancel_rx: &mut watch::Receiver<bool>,
) -> Result<bool, String> {
    if *cancel_rx.borrow() {
        return Ok(false);
    }
    fn text(value: &Option<String>) -> &str {
        value.as_deref().unwrap_or("")
    }
    if !text(&request.cli_path).trim().is_empty() {
        tracing::warn!("Ignoring client-supplied cli_path for web chat");
    }
    let project_dir = resolve_project_dir(source, text(&request.project_path))?;
    // CLIs do not take the verbatim `\\?\` form `canonicalize` returns on Windows.
    let project_dir = session_core::provider_sync::global_state::normalize_path_string(
        &project_dir.to_string_lossy(),
    );
    chat_cli::run_turn(
        chat_cli::TurnRequest {
            source,
            claude_path: "",
            project_dir: &project_dir,
            prompt: text(&request.prompt),
            model: text(&request.model),
            permission_mode,
            resume_session_id: (request.action == "continue").then_some(routing_id),
            api_key: text(&request.api_key),
            base_url: text(&request.base_url),
        },
        prompts,
        sink,
        cancel_rx,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_modes_need_their_server_switch() {
        let closed = ChatPolicy::default();
        assert!(closed.check(PermissionMode::Ask, "", "").is_ok());
        assert!(closed.check(PermissionMode::AcceptEdits, "", "").is_err());
        assert!(closed.check(PermissionMode::Full, "", "").is_err());
        let approvals = ChatPolicy {
            allow_approvals: true,
            ..ChatPolicy::default()
        };
        assert!(approvals.check(PermissionMode::AcceptEdits, "", "").is_ok());
        assert!(approvals.check(PermissionMode::Full, "", "").is_err());
    }

    #[test]
    fn the_old_switch_only_means_full_access_for_claude() {
        let request: ChatRequest =
            serde_json::from_str(r#"{"action":"start","skipPermissions":true}"#).unwrap();
        assert_eq!(request.permission_mode("claude"), Ok(PermissionMode::Full));
        assert_eq!(request.permission_mode("codex"), Ok(PermissionMode::Ask));
        let request: ChatRequest = serde_json::from_str(
            r#"{"action":"start","skipPermissions":true,"permissionMode":"ask"}"#,
        )
        .unwrap();
        assert_eq!(request.permission_mode("claude"), Ok(PermissionMode::Ask));
    }

    #[tokio::test]
    async fn connection_shutdown_cancels_and_joins_only_its_own_tasks() {
        let mut cancellations = Vec::new();
        let mut tasks = tokio::task::JoinSet::new();
        let (_unrelated_sender, unrelated) = watch::channel(false);
        for id in ["first", "second"] {
            let (sender, mut receiver) = watch::channel(false);
            cancellations.push(sender);
            tasks.spawn(async move {
                receiver.changed().await.unwrap();
                assert!(*receiver.borrow());
                id.to_string()
            });
        }
        cancel_connection_tasks(&cancellations, &mut tasks).await;
        assert!(tasks.is_empty());
        assert!(!*unrelated.borrow());
    }
}
