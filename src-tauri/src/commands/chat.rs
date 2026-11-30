use std::collections::HashMap;

use parking_lot::Mutex;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};

use session_core::chat_cli;
use session_core::cli;
use session_core::cli_config::{self, CliConfig};
use session_core::model_list::{self, ModelInfo};

/// Cancellation is registered before any asynchronous startup work. The task
/// owns its process/turn and removes this entry only after it has stopped.
pub struct ChatProcessState {
    cancellations: Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
}

impl ChatProcessState {
    pub fn new() -> Self {
        Self {
            cancellations: Mutex::new(HashMap::new()),
        }
    }
}
#[tauri::command]
pub async fn detect_cli() -> Result<Vec<cli::CliInstallation>, String> {
    tokio::task::spawn_blocking(cli::discover_installations)
        .await
        .map_err(|e| format!("detect_cli task failed: {}", e))
}

#[tauri::command]
pub async fn get_cli_config(source: String) -> Result<CliConfig, String> {
    tokio::task::spawn_blocking(move || cli_config::read_cli_config(&source))
        .await
        .map_err(|e| format!("get_cli_config task failed: {}", e))?
}

#[tauri::command]
pub async fn list_models(
    source: String,
    api_key: String,
    base_url: String,
) -> Result<Vec<ModelInfo>, String> {
    model_list::list_models(&source, &api_key, &base_url).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn start_chat(
    app: AppHandle,
    source: String,
    session_id: Option<String>,
    project_path: String,
    prompt: String,
    model: String,
    skip_permissions: bool,
    cli_path: String,
    api_key: String,
    base_url: String,
) -> Result<String, String> {
    let session_id = session_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    spawn_chat_task(
        app,
        source,
        session_id,
        project_path,
        prompt,
        model,
        skip_permissions,
        cli_path,
        api_key,
        base_url,
        false,
    )
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn continue_chat(
    app: AppHandle,
    source: String,
    session_id: String,
    project_path: String,
    prompt: String,
    model: String,
    skip_permissions: bool,
    cli_path: String,
    api_key: String,
    base_url: String,
) -> Result<String, String> {
    spawn_chat_task(
        app,
        source,
        session_id,
        project_path,
        prompt,
        model,
        skip_permissions,
        cli_path,
        api_key,
        base_url,
        true,
    )
}

#[tauri::command]
pub async fn cancel_chat(app: AppHandle, session_id: String) -> Result<(), String> {
    if let Some(sender) = app
        .state::<ChatProcessState>()
        .cancellations
        .lock()
        .get(&session_id)
    {
        sender.send_replace(true);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn spawn_chat_task(
    app: AppHandle,
    source: String,
    session_id: String,
    project_path: String,
    prompt: String,
    model: String,
    skip_permissions: bool,
    cli_path: String,
    api_key: String,
    base_url: String,
    resume: bool,
) -> Result<String, String> {
    let source = cli::normalize_chat_source(&source)?.to_string();
    let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
    {
        let state = app.state::<ChatProcessState>();
        let mut tasks = state.cancellations.lock();
        if tasks.contains_key(&session_id) {
            return Err("Chat session already has an active task".into());
        }
        tasks.insert(session_id.clone(), cancel_tx);
    }
    let routing_id = session_id.clone();
    tokio::spawn(async move {
        let outcome = async {
            if *cancel_rx.borrow() {
                return Ok(false);
            }
            let credentials =
                cli_config::resolve_credentials(&source, Some(&api_key), Some(&base_url))?;
            let sink = DesktopSink {
                app: app.clone(),
                routing_id: routing_id.clone(),
            };
            if source == "codex" {
                return chat_cli::run_codex_turn(
                    &credentials,
                    &project_path,
                    &prompt,
                    &model,
                    resume.then_some(routing_id.as_str()),
                    sink,
                    &mut cancel_rx,
                )
                .await;
            }
            // Only Claude is spawned per turn; Codex goes through `codex app-server`.
            let resolved_cli = if cli_path.is_empty() {
                cli::find_cli(&source)?
            } else {
                cli_path
            };
            chat_cli::run_claude_turn(
                chat_cli::ClaudeTurn {
                    cli_path: &resolved_cli,
                    project_dir: std::path::Path::new(&project_path),
                    prompt: &prompt,
                    model: &model,
                    skip_permissions,
                    resume_session_id: resume.then_some(routing_id.as_str()),
                    credentials: &credentials,
                },
                sink,
                &mut cancel_rx,
            )
            .await
        }
        .await;
        let success = match outcome {
            Ok(success) => success,
            Err(error) => {
                let _ = app.emit(&format!("chat-error:{}", routing_id), error);
                false
            }
        };
        app.state::<ChatProcessState>()
            .cancellations
            .lock()
            .remove(&routing_id);
        let _ = app.emit(
            &format!("chat-complete:{}", routing_id),
            json!({ "success": success }).to_string(),
        );
    });
    Ok(session_id)
}

/// Forwards a turn's events as Tauri events: CLI stdout and Codex events on
/// `chat-output:<id>`, CLI stderr on `chat-error:<id>`.
#[derive(Clone)]
struct DesktopSink {
    app: AppHandle,
    routing_id: String,
}

impl chat_cli::ChatSink for DesktopSink {
    fn send(&self, event: chat_cli::ChatEvent) -> impl std::future::Future<Output = bool> + Send {
        use chat_cli::ChatEvent;
        let (kind, payload) = match event {
            ChatEvent::SessionId(id) => ("output", json!({ "type": "session_id", "data": id }).to_string()),
            ChatEvent::History(turns) => ("output", json!({ "type": "history", "data": turns }).to_string()),
            ChatEvent::Notification { method, params } => (
                "output",
                json!({ "type": "notification", "method": method, "params": params }).to_string(),
            ),
            ChatEvent::Stdout(line) => ("output", line),
            ChatEvent::Stderr(line) => ("error", line),
        };
        let _ = self
            .app
            .emit(&format!("chat-{kind}:{}", self.routing_id), payload);
        // The desktop window stays; cancellation stops a turn instead.
        std::future::ready(true)
    }
}
