use std::collections::HashMap;

use parking_lot::Mutex;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};

use session_core::chat_cli;
use session_core::chat_prompt::{ChatPrompts, PermissionMode, PromptAnswer};
use session_core::cli;
use session_core::cli_config::{self, CliConfig};
use session_core::model_list::{self, ModelInfo};

/// A running turn: how to stop it, and its open approvals and questions.
struct ActiveTurn {
    cancel: tokio::sync::watch::Sender<bool>,
    prompts: ChatPrompts,
}

/// A turn is registered before any asynchronous startup work. The task
/// owns its process/turn and removes this entry only after it has stopped.
pub struct ChatProcessState {
    turns: Mutex<HashMap<String, ActiveTurn>>,
}

impl ChatProcessState {
    pub fn new() -> Self {
        Self {
            turns: Mutex::new(HashMap::new()),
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
    permission_mode: String,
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
        permission_mode,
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
    permission_mode: String,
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
        permission_mode,
        cli_path,
        api_key,
        base_url,
        true,
    )
}

#[tauri::command]
pub async fn cancel_chat(app: AppHandle, session_id: String) -> Result<(), String> {
    if let Some(turn) = app
        .state::<ChatProcessState>()
        .turns
        .lock()
        .get(&session_id)
    {
        turn.cancel.send_replace(true);
    }
    Ok(())
}

/// Answer an approval or question of a running turn. `session_id` is the id
/// the turn was started with.
#[tauri::command]
pub async fn answer_chat_prompt(
    app: AppHandle,
    session_id: String,
    prompt_id: String,
    answer: PromptAnswer,
) -> Result<(), String> {
    let prompts = app
        .state::<ChatProcessState>()
        .turns
        .lock()
        .get(&session_id)
        .map(|turn| turn.prompts.clone())
        .ok_or_else(|| "这一轮对话已经结束".to_string())?;
    prompts.answer(&prompt_id, answer)
}

#[allow(clippy::too_many_arguments)]
fn spawn_chat_task(
    app: AppHandle,
    source: String,
    session_id: String,
    project_path: String,
    prompt: String,
    model: String,
    permission_mode: String,
    cli_path: String,
    api_key: String,
    base_url: String,
    resume: bool,
) -> Result<String, String> {
    let source = cli::normalize_chat_source(&source)?;
    let permission_mode = PermissionMode::from_request(Some(&permission_mode), false)?;
    let prompts = ChatPrompts::new(true);
    let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
    {
        let state = app.state::<ChatProcessState>();
        let mut turns = state.turns.lock();
        if turns.contains_key(&session_id) {
            return Err("Chat session already has an active task".into());
        }
        turns.insert(
            session_id.clone(),
            ActiveTurn {
                cancel: cancel_tx,
                prompts: prompts.clone(),
            },
        );
    }
    let routing_id = session_id.clone();
    tokio::spawn(async move {
        let sink = DesktopSink {
            app: app.clone(),
            routing_id: routing_id.clone(),
        };
        let outcome = chat_cli::run_turn(
            chat_cli::TurnRequest {
                source,
                claude_path: &cli_path,
                project_dir: &project_path,
                prompt: &prompt,
                model: &model,
                permission_mode,
                resume_session_id: resume.then_some(routing_id.as_str()),
                api_key: &api_key,
                base_url: &base_url,
            },
            &prompts,
            sink,
            &mut cancel_rx,
        )
        .await;
        let success = match outcome {
            Ok(success) => success,
            Err(error) => {
                let _ = app.emit(&format!("chat-error:{}", routing_id), error);
                false
            }
        };
        app.state::<ChatProcessState>()
            .turns
            .lock()
            .remove(&routing_id);
        let _ = app.emit(
            &format!("chat-complete:{}", routing_id),
            json!({ "success": success }).to_string(),
        );
    });
    Ok(session_id)
}

/// Forwards a turn's events as Tauri events: CLI output, prompts and notices
/// on `chat-output:<id>`, CLI stderr on `chat-error:<id>`.
#[derive(Clone)]
struct DesktopSink {
    app: AppHandle,
    routing_id: String,
}

impl chat_cli::ChatSink for DesktopSink {
    fn send(&self, event: chat_cli::ChatEvent) -> impl std::future::Future<Output = bool> + Send {
        use chat_cli::ChatEvent;
        let common = event.common_line();
        let (kind, payload) = match event {
            ChatEvent::SessionId(id) => ("output", json!({ "type": "session_id", "data": id }).to_string()),
            ChatEvent::History(turns) => ("output", json!({ "type": "history", "data": turns }).to_string()),
            ChatEvent::Notification { method, params } => (
                "output",
                json!({ "type": "notification", "method": method, "params": params }).to_string(),
            ),
            ChatEvent::Stdout(line) => ("output", line),
            ChatEvent::Stderr(line) => ("error", line),
            ChatEvent::Prompt(_) | ChatEvent::PromptResolved(_) | ChatEvent::Notice(_) => {
                ("output", common.unwrap_or_default())
            }
        };
        let _ = self
            .app
            .emit(&format!("chat-{kind}:{}", self.routing_id), payload);
        // The desktop window stays; cancellation stops a turn instead.
        std::future::ready(true)
    }
}
