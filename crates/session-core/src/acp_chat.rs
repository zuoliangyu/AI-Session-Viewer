//! In-app chat turns for CLIs that speak the Agent Client Protocol (ACP) over
//! stdio. Antigravity (`agy acp`) is the first one.
//!
//! Written from the public specification (<https://agentclientprotocol.com>,
//! protocol version 1). [`Client`] and [`run_acp_turn`] know nothing about a
//! particular CLI; what differs between them is in [`AcpAgent`].

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::io::{
    AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines,
};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::chat_cli::{apply_cli_env, kill_process_tree, ChatEvent, ChatSink, TurnRequest};
use crate::chat_prompt::{
    ChatPrompt, ChatPrompts, PermissionMode, PromptAnswer, PromptBody, PromptOption,
    PromptOptionKind, PromptQuestion, QuestionChoice,
};
use crate::cli_config::ResolvedCliCredentials;
use crate::provider::antigravity;
use crate::provider_sync::global_state::normalize_path_string;

const PROTOCOL_VERSION: u64 = 1;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Opening may start MCP servers and replay a long conversation.
const OPEN_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a cancelled turn may take to wind down.
const CANCEL_GRACE: Duration = Duration::from_secs(5);
/// How long the CLI may take to exit once its stdin is closed. It is still
/// saving the conversation then.
const EXIT_GRACE: Duration = Duration::from_secs(3);
const STDERR_TAIL_BYTES: usize = 4096;
const STDERR_TAIL_LINES: usize = 8;
const MAX_DETAIL_CHARS: usize = 20_000;
const DIFF_CONTEXT_LINES: usize = 3;

const AUTH_REQUIRED: i64 = -32000;
const METHOD_NOT_FOUND: i64 = -32601;

// ── Antigravity ──

/// Read by `agy` when its settings select the Gemini API instead of a sign-in.
const ANTIGRAVITY_ENV: &[&str] = &["GEMINI_API_KEY", "GOOGLE_GEMINI_BASE_URL"];

/// Run one Antigravity turn through its own `agy acp` process.
pub(crate) async fn run_antigravity_turn(
    request: TurnRequest<'_>,
    prompts: &ChatPrompts,
    sink: impl ChatSink,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool, String> {
    let project_dir = Path::new(request.project_dir);
    if !project_dir.is_absolute() || !project_dir.is_dir() {
        return Err(format!("项目目录不存在，无法开始对话：{}", request.project_dir));
    }
    let mut args = vec!["acp".to_string()];
    if let Some(session_id) = request.resume_session_id {
        let root = antigravity::conversation_root(&antigravity::all_app_roots(), session_id)
            .ok_or_else(|| {
                "没有找到这个 Antigravity 会话的原始数据，只能查看记录，无法继续对话".to_string()
            })?;
        let default_gemini_dir = dirs::home_dir().map(|home| home.join(".gemini"));
        args.extend(antigravity_root_args(&root, default_gemini_dir.as_deref()));
    }
    if request.permission_mode == PermissionMode::Full {
        args.push("--dangerously-skip-permissions".to_string());
    }
    let agent = AcpAgent {
        name: "Antigravity",
        source: antigravity::SOURCE,
        command: crate::cli::find_agy()
            .ok_or_else(|| "未找到 Antigravity CLI（agy），请先安装".to_string())?,
        args,
        env: ANTIGRAVITY_ENV,
        login_hint: "Antigravity 尚未登录或登录已失效，请先在终端运行 agy 完成登录，再回来重试",
        ask_mode: "default",
        accept_edits_mode: "accept-edits",
    };
    let turn = AcpTurn {
        cwd: request.project_dir,
        resume_session_id: request.resume_session_id,
        prompt: request.prompt,
        model: request.model,
        permission_mode: request.permission_mode,
    };
    run_acp_turn(&agent, &turn, prompts, sink, cancel).await
}

/// `agy acp` only opens conversations of one data directory, by default
/// `~/.gemini/antigravity-cli`. The IDE uses a sibling of it, and cc-switch
/// profiles a Gemini directory of their own.
fn antigravity_root_args(root: &Path, default_gemini_dir: Option<&Path>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(gemini_dir) = root.parent().filter(|dir| Some(*dir) != default_gemini_dir) {
        args.push(format!(
            "--gemini-dir={}",
            normalize_path_string(&gemini_dir.to_string_lossy())
        ));
    }
    if let Some(name) = root.file_name().filter(|name| *name != "antigravity-cli") {
        args.push(format!("--app-data-dir={}", name.to_string_lossy()));
    }
    args
}

// ── Running a turn in any ACP agent ──

/// How to start an ACP agent, and its names for things the protocol leaves
/// to the agent.
struct AcpAgent {
    /// Shown in messages.
    name: &'static str,
    source: &'static str,
    command: String,
    args: Vec<String>,
    /// Host variables it needs besides the shared whitelist.
    env: &'static [&'static str],
    /// Shown when it asks for authentication.
    login_hint: &'static str,
    /// Session mode that asks before edits and commands.
    ask_mode: &'static str,
    /// Session mode that only edits files in the project without asking.
    accept_edits_mode: &'static str,
}

struct AcpTurn<'a> {
    cwd: &'a str,
    resume_session_id: Option<&'a str>,
    prompt: &'a str,
    model: &'a str,
    permission_mode: PermissionMode,
}

async fn run_acp_turn(
    agent: &AcpAgent,
    turn: &AcpTurn<'_>,
    prompts: &ChatPrompts,
    sink: impl ChatSink,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool, String> {
    let mut cmd = Command::new(&agent.command);
    cmd.args(&agent.args);
    apply_cli_env(
        &mut cmd,
        agent.source,
        &agent.command,
        &ResolvedCliCredentials::default(),
    )?;
    for name in agent.env {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd.current_dir(turn.cwd);
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    cmd.creation_flags(crate::chat_cli::CREATE_NO_WINDOW);

    let mut child = cmd
        .spawn()
        .map_err(|error| format!("无法启动 {}：{error}", agent.name))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(format!("无法连接 {} 的输入输出", agent.name));
    };
    let stderr_tail = Arc::new(Mutex::new(Vec::new()));
    let mut stderr_task = tokio::spawn(keep_tail(stderr, stderr_tail.clone()));

    let mut client = Client::new(agent, stdout, stdin, sink, prompts.clone());
    let outcome = client.run(turn, cancel).await;
    let mut rest = client.close().await;
    // Keep reading until it exits: on Unix a write to a closed stdout would
    // kill it before it is done saving.
    let drain = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut rest, &mut tokio::io::sink()).await;
    });

    let status = match timeout(EXIT_GRACE, child.wait()).await {
        Ok(status) => status.ok(),
        Err(_) => {
            kill_process_tree(&mut child).await;
            None
        }
    };
    drain.abort();
    let _ = timeout(Duration::from_secs(1), &mut stderr_task).await;
    stderr_task.abort();

    match outcome {
        Ok(finished) => Ok(finished),
        Err(CallError::Cancelled | CallError::ClientGone) => Ok(false),
        Err(CallError::Rpc { code: AUTH_REQUIRED, .. }) => Err(agent.login_hint.to_string()),
        Err(CallError::Rpc { message, .. }) => Err(format!("{} 返回错误：{message}", agent.name)),
        Err(CallError::TimedOut) => Err(format!("{} 长时间没有响应，已停止", agent.name)),
        Err(CallError::Failed(message)) => Err(message),
        Err(CallError::Closed) => {
            if *cancel.borrow() {
                return Ok(false);
            }
            let mut message = format!("{} 意外退出", agent.name);
            if let Some(status) = status {
                message.push_str(&format!("（{status}）"));
            }
            let tail = last_lines(&stderr_tail.lock());
            if !tail.is_empty() {
                message.push_str(&format!("：\n{tail}"));
            }
            Err(message)
        }
    }
}

/// Drain `stream`, keeping only its end: it is just logging unless the CLI
/// dies.
async fn keep_tail(mut stream: impl AsyncRead + Unpin, tail: Arc<Mutex<Vec<u8>>>) {
    let mut chunk = [0u8; 1024];
    while let Ok(read) = stream.read(&mut chunk).await {
        if read == 0 {
            break;
        }
        let mut tail = tail.lock();
        tail.extend_from_slice(&chunk[..read]);
        let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
        tail.drain(..excess);
    }
}

fn last_lines(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(STDERR_TAIL_LINES)..].join("\n")
}

// ── Protocol client ──

#[derive(Debug, PartialEq)]
enum CallError {
    /// The agent answered with an error.
    Rpc { code: i64, message: String },
    /// The agent closed the connection.
    Closed,
    TimedOut,
    /// The user stopped the turn.
    Cancelled,
    /// Nobody receives the events any more.
    ClientGone,
    /// Anything else, as the message to show.
    Failed(String),
}

/// One line from the agent. The ids of the two directions are independent, so
/// `method` tells its requests from the answers to ours.
#[derive(Debug, PartialEq)]
enum Frame {
    Response { id: u64, result: Result<Value, CallError> },
    Notification { method: String, params: Value },
    Request { id: Value, method: String, params: Value },
}

fn parse_frame(line: &str) -> Option<Frame> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    let id = value.get("id").filter(|id| !id.is_null()).cloned();
    if let Some(method) = value.get("method").and_then(Value::as_str) {
        let method = method.to_string();
        return Some(match id {
            Some(id) => Frame::Request { id, method, params },
            None => Frame::Notification { method, params },
        });
    }
    let result = match value.get("error").filter(|error| !error.is_null()) {
        Some(error) => Err(CallError::Rpc {
            code: error["code"].as_i64().unwrap_or(0),
            message: error["message"].as_str().unwrap_or("未知错误").to_string(),
        }),
        None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
    };
    Some(Frame::Response { id: id?.as_u64()?, result })
}

fn response_frame(id: &Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

async fn cancelled(cancel: &mut watch::Receiver<bool>) {
    let _ = cancel.wait_for(|cancelled| *cancelled).await;
}

/// The client side of one connection, serving a single session.
struct Client<'a, S, R> {
    agent: &'a AcpAgent,
    lines: Lines<BufReader<R>>,
    /// Frames for the writer task, which closes the agent's stdin once every
    /// sender is gone.
    outgoing: mpsc::UnboundedSender<String>,
    next_id: u64,
    sink: S,
    prompts: ChatPrompts,
    /// Requests waiting for the user, answered while reading goes on.
    asking: JoinSet<()>,
    /// Withdraws a waiting request, by its JSON-RPC id.
    withdraw: HashMap<String, watch::Sender<bool>>,
    session_id: String,
    /// Whether updates are news. Before that they replay the history, which
    /// the UI already shows.
    live: bool,
    /// Messages and tool calls replayed so far.
    replayed: usize,
    stopping: bool,
}

impl<'a, S, R> Client<'a, S, R>
where
    S: ChatSink,
    R: AsyncRead + Unpin + Send,
{
    fn new(
        agent: &'a AcpAgent,
        reader: R,
        mut writer: impl AsyncWrite + Unpin + Send + 'static,
        sink: S,
        prompts: ChatPrompts,
    ) -> Self {
        let (outgoing, mut frames) = mpsc::unbounded_channel::<String>();
        // Writing on its own keeps a full pipe from blocking the reader.
        tokio::spawn(async move {
            while let Some(mut frame) = frames.recv().await {
                frame.push('\n');
                if writer.write_all(frame.as_bytes()).await.is_err()
                    || writer.flush().await.is_err()
                {
                    break;
                }
            }
        });
        Self {
            agent,
            lines: BufReader::new(reader).lines(),
            outgoing,
            next_id: 1,
            sink,
            prompts,
            asking: JoinSet::new(),
            withdraw: HashMap::new(),
            session_id: String::new(),
            live: false,
            replayed: 0,
            stopping: false,
        }
    }

    /// Open the session, send the prompt and stream until the turn ends.
    async fn run(
        &mut self,
        turn: &AcpTurn<'_>,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<bool, CallError> {
        let state = self.open(turn, cancel).await?;
        self.live = true;
        if !self.sink.send(ChatEvent::SessionId(self.session_id.clone())).await {
            return Err(CallError::ClientGone);
        }
        self.apply_model(&state, turn.model, cancel).await?;
        // Last, so nothing after it can loosen the mode again.
        self.apply_permission_mode(&state, turn.permission_mode, cancel).await?;

        let request = self.send_request(
            "session/prompt",
            json!({
                "sessionId": self.session_id,
                "prompt": [{ "type": "text", "text": turn.prompt }],
            }),
        );
        let result = match self.response(request, cancel).await {
            Err(CallError::Cancelled | CallError::ClientGone) => {
                self.stop(request).await;
                return Ok(false);
            }
            result => result?,
        };
        let reason = result["stopReason"].as_str().unwrap_or("end_turn");
        let (finished, notice) = stop_outcome(reason);
        if let Some(notice) = notice {
            self.notice(notice).await;
        }
        Ok(finished)
    }

    /// Handshake, then a new session or the requested one. Returns the
    /// session's advertised modes, models and options.
    async fn open(
        &mut self,
        turn: &AcpTurn<'_>,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Value, CallError> {
        let mut capabilities = json!({
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
        });
        if self.prompts.is_interactive() {
            // Without it the agent prints its questions as text and stops.
            capabilities["elicitation"] = json!({ "form": {} });
        }
        let agent_info = self
            .call(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "clientCapabilities": capabilities,
                    "clientInfo": {
                        "name": "ai-session-viewer",
                        "title": "AI Session Viewer",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                }),
                REQUEST_TIMEOUT,
                cancel,
            )
            .await?;
        if agent_info["protocolVersion"].as_u64() != Some(PROTOCOL_VERSION) {
            return Err(CallError::Failed(format!(
                "{} 使用的 ACP 协议版本不受支持",
                self.agent.name
            )));
        }

        let mut params = json!({ "cwd": turn.cwd, "mcpServers": [] });
        let Some(session_id) = turn.resume_session_id else {
            let state = self.call("session/new", params, OPEN_TIMEOUT, cancel).await?;
            self.session_id = state["sessionId"].as_str().unwrap_or_default().to_string();
            if self.session_id.is_empty() {
                return Err(CallError::Failed(format!("{} 没有返回会话 id", self.agent.name)));
            }
            return Ok(state);
        };
        params["sessionId"] = json!(session_id);
        self.session_id = session_id.to_string();

        let capabilities = &agent_info["agentCapabilities"];
        let can_load = capabilities["loadSession"].as_bool() == Some(true);
        let mut resumed = None;
        if capabilities["sessionCapabilities"]["resume"].is_object() {
            match self
                .call("session/resume", params.clone(), OPEN_TIMEOUT, cancel)
                .await
            {
                Ok(state) => resumed = Some(state),
                Err(CallError::Rpc { message, .. })
                    if can_load && message.contains("session/load") => {}
                Err(error) => return Err(error),
            }
        }
        let state = match resumed {
            Some(state) => state,
            None if can_load => {
                let state = self.call("session/load", params, OPEN_TIMEOUT, cancel).await?;
                // Loading replays the conversation; nothing replayed means
                // this is not the one the user is looking at.
                if self.replayed == 0 {
                    return Err(CallError::Failed(format!(
                        "{} 没有载入这个会话的历史，已停止以免开始一个空会话",
                        self.agent.name
                    )));
                }
                state
            }
            None => {
                return Err(CallError::Failed(format!(
                    "当前版本的 {} 不支持继续已有会话，请先升级",
                    self.agent.name
                )))
            }
        };
        if state["sessionId"].as_str().is_some_and(|opened| opened != session_id) {
            return Err(CallError::Failed(format!(
                "{} 打开了另一个会话，已停止",
                self.agent.name
            )));
        }
        Ok(state)
    }

    async fn apply_model(
        &mut self,
        state: &Value,
        model: &str,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(), CallError> {
        if model.is_empty() {
            return Ok(());
        }
        let applied = match find_setting(state, SettingKind::Model, model) {
            Some(setting) => self.try_apply(&setting, cancel).await?,
            None => false,
        };
        if !applied {
            self.notice(format!(
                "{} 无法切换到模型 {model}，本轮使用会话当前的模型",
                self.agent.name
            ))
            .await;
        }
        Ok(())
    }

    /// `Full` is a launch argument of the agent and needs nothing here.
    async fn apply_permission_mode(
        &mut self,
        state: &Value,
        mode: PermissionMode,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(), CallError> {
        let mut attempted = false;
        match mode {
            PermissionMode::Full => return Ok(()),
            PermissionMode::AcceptEdits => {
                if let Some(setting) =
                    find_setting(state, SettingKind::Mode, self.agent.accept_edits_mode)
                {
                    if self.try_apply(&setting, cancel).await? {
                        return Ok(());
                    }
                    attempted = true;
                }
                self.notice(format!(
                    "{} 无法启用“自动接受编辑”，本轮改为逐项询问",
                    self.agent.name
                ))
                .await;
            }
            PermissionMode::Ask => {}
        }
        let applied = match find_setting(state, SettingKind::Mode, self.agent.ask_mode) {
            Some(mut setting) => {
                // After a failed switch the advertised state may be outdated.
                setting.current &= !attempted;
                self.try_apply(&setting, cancel).await?
            }
            // An agent without modes has nothing to switch.
            None => !attempted && !has_settings(state, SettingKind::Mode),
        };
        if applied {
            Ok(())
        } else {
            Err(CallError::Failed(format!(
                "无法让 {} 在操作前先询问，已停止本轮对话",
                self.agent.name
            )))
        }
    }

    /// Change a session setting; `false` when the agent refuses.
    async fn try_apply(
        &mut self,
        setting: &Setting,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<bool, CallError> {
        if setting.current {
            return Ok(true);
        }
        let mut params = setting.params.clone();
        params["sessionId"] = json!(self.session_id);
        match self.call(setting.method, params, REQUEST_TIMEOUT, cancel).await {
            Ok(result) => Ok(setting.is_confirmed_by(&result)),
            Err(CallError::Rpc { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Cancel the prompt `request` and let the agent wind down for a moment.
    async fn stop(&mut self, request: u64) {
        self.stopping = true;
        let _ = self.outgoing.send(
            json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": self.session_id },
            })
            .to_string(),
        );
        self.withdraw_all();
        // `cancel` has fired already; this one never does.
        let (_keep, mut never) = watch::channel(false);
        let _ = timeout(CANCEL_GRACE, self.response(request, &mut never)).await;
    }

    /// Take back open prompts and close the agent's stdin. Returns the unread
    /// rest of its output.
    async fn close(mut self) -> BufReader<R> {
        self.withdraw_all();
        let _ = timeout(Duration::from_secs(1), async {
            while self.asking.join_next().await.is_some() {}
        })
        .await;
        self.lines.into_inner()
    }

    fn withdraw_all(&mut self) {
        for (_, withdraw) in self.withdraw.drain() {
            withdraw.send_replace(true);
        }
    }

    async fn notice(&mut self, text: String) {
        self.sink.send(ChatEvent::Notice(text)).await;
    }

    fn send_request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        // A closed connection shows up as the missing response.
        let _ = self.outgoing.send(
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string(),
        );
        id
    }

    async fn call(
        &mut self,
        method: &str,
        params: Value,
        limit: Duration,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Value, CallError> {
        let id = self.send_request(method, params);
        timeout(limit, self.response(id, cancel))
            .await
            .unwrap_or(Err(CallError::TimedOut))
    }

    /// Handle everything the agent sends until it answers request `id`.
    async fn response(
        &mut self,
        id: u64,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Value, CallError> {
        loop {
            let line = tokio::select! {
                line = self.lines.next_line() => line,
                () = cancelled(cancel) => return Err(CallError::Cancelled),
            };
            let Ok(Some(line)) = line else {
                return Err(CallError::Closed);
            };
            match parse_frame(&line) {
                Some(Frame::Response { id: answered, result }) if answered == id => return result,
                Some(Frame::Notification { method, params }) => {
                    self.on_notification(method, params).await?;
                }
                Some(Frame::Request { id, method, params }) => {
                    self.on_request(id, &method, &params).await;
                }
                // A late answer, or not JSON-RPC, such as a stray log line.
                Some(Frame::Response { .. }) | None => {}
            }
        }
    }

    async fn on_notification(&mut self, method: String, params: Value) -> Result<(), CallError> {
        if method == "$/cancel_request" {
            if let Some(withdraw) = self.withdraw.remove(&params["requestId"].to_string()) {
                withdraw.send_replace(true);
            }
            return Ok(());
        }
        if method != "session/update"
            || params["sessionId"].as_str() != Some(self.session_id.as_str())
        {
            return Ok(());
        }
        if !self.live {
            // State such as the available commands is sent for any session.
            if matches!(
                params["update"]["sessionUpdate"].as_str(),
                Some("user_message_chunk" | "agent_message_chunk" | "tool_call")
            ) {
                self.replayed += 1;
            }
            return Ok(());
        }
        if self.sink.send(ChatEvent::Notification { method, params }).await {
            Ok(())
        } else {
            self.live = false;
            Err(CallError::ClientGone)
        }
    }

    /// Requests are not matched against the session id: subagents have their
    /// own, and this process only ever serves this turn.
    async fn on_request(&mut self, id: Value, method: &str, params: &Value) {
        match method {
            "session/request_permission" => {
                let options = permission_options(params);
                if self.stopping || options.is_empty() {
                    self.reply(&id, cancelled_outcome());
                    return;
                }
                let prompt = permission_prompt(params, options.clone());
                if !self.prompts.is_interactive() {
                    self.notice(format!(
                        "{} 请求批准一项操作（{}），当前客户端无法审批，已自动拒绝",
                        self.agent.name, prompt.title
                    ))
                    .await;
                }
                self.ask(id, prompt, move |answer, withdrawn| {
                    permission_outcome(&options, &answer, withdrawn)
                });
            }
            "elicitation/create" => {
                if self.stopping {
                    self.reply(&id, json!({ "action": "cancel" }));
                } else if let Some((prompt, fields)) = elicitation_form(params) {
                    self.ask(id, prompt, move |answer, _| form_result(&fields, &answer));
                } else {
                    self.reply(&id, json!({ "action": "decline" }));
                    self.notice(format!(
                        "{} 请求填写的内容在应用内对话中不受支持，已自动拒绝",
                        self.agent.name
                    ))
                    .await;
                }
            }
            _ => {
                let _ = self.outgoing.send(
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": METHOD_NOT_FOUND,
                            "message": format!("{method} is not supported by this client"),
                        },
                    })
                    .to_string(),
                );
                self.notice(format!(
                    "{} 发来应用内对话不支持的请求（{method}），已回复不支持",
                    self.agent.name
                ))
                .await;
            }
        }
    }

    fn reply(&self, id: &Value, result: Value) {
        let _ = self.outgoing.send(response_frame(id, result));
    }

    /// Show `prompt` and answer request `id` with what `result` makes of the
    /// user's answer; its second argument tells whether the request was
    /// withdrawn meanwhile.
    fn ask(
        &mut self,
        id: Value,
        prompt: ChatPrompt,
        result: impl FnOnce(PromptAnswer, bool) -> Value + Send + 'static,
    ) {
        let (withdraw, withdrawn) = watch::channel(false);
        self.withdraw.insert(id.to_string(), withdraw);
        let prompts = self.prompts.clone();
        let sink = self.sink.clone();
        let outgoing = self.outgoing.clone();
        self.asking.spawn(async move {
            let answer = prompts.ask(prompt, &sink, &withdrawn).await;
            let was_withdrawn = *withdrawn.borrow();
            let _ = outgoing.send(response_frame(&id, result(answer, was_withdrawn)));
        });
    }
}

/// Whether a turn that ended for `reason` counts as finished, and what to
/// tell the user about it.
fn stop_outcome(reason: &str) -> (bool, Option<String>) {
    let notice = match reason {
        "end_turn" => None,
        "cancelled" => return (false, None),
        "refusal" => Some("模型拒绝继续这一轮对话".to_string()),
        "max_tokens" => Some("已达到输出长度上限，回复可能不完整".to_string()),
        "max_turn_requests" => Some("已达到单轮请求次数上限，任务可能没有完成".to_string()),
        other => Some(format!("这一轮对话提前结束（{other}）")),
    };
    (true, notice)
}

// ── Session settings ──

#[derive(Clone, Copy)]
enum SettingKind {
    Mode,
    Model,
}

/// A value the session advertises, and the request that selects it.
#[derive(Debug, PartialEq)]
struct Setting {
    method: &'static str,
    /// Without the session id.
    params: Value,
    /// Already selected.
    current: bool,
}

impl Setting {
    /// Config options are answered with the resulting values; the older
    /// methods only acknowledge.
    fn is_confirmed_by(&self, result: &Value) -> bool {
        let Some(options) = result["configOptions"].as_array() else {
            return true;
        };
        options
            .iter()
            .find(|option| option["id"] == self.params["configId"])
            .is_none_or(|option| option["currentValue"] == self.params["value"])
    }
}

fn config_option(state: &Value, kind: SettingKind) -> Option<&Value> {
    let name = match kind {
        SettingKind::Mode => "mode",
        SettingKind::Model => "model",
    };
    let options = state["configOptions"].as_array()?;
    options
        .iter()
        .find(|option| option["category"] == name)
        .or_else(|| options.iter().find(|option| option["id"] == name))
}

/// The dedicated list older agents advertise:
/// `(entries, current id, id field, method)`.
fn legacy_settings(
    state: &Value,
    kind: SettingKind,
) -> Option<(&Vec<Value>, &Value, &'static str, &'static str)> {
    let (list, current, field, method) = match kind {
        SettingKind::Mode => (
            &state["modes"]["availableModes"],
            &state["modes"]["currentModeId"],
            "id",
            "session/set_mode",
        ),
        SettingKind::Model => (
            &state["models"]["availableModels"],
            &state["models"]["currentModelId"],
            "modelId",
            "session/set_model",
        ),
    };
    Some((list.as_array()?, current, field, method))
}

fn has_settings(state: &Value, kind: SettingKind) -> bool {
    config_option(state, kind).is_some() || legacy_settings(state, kind).is_some()
}

/// Look `wanted` up by id or display name, in the config options first: the
/// protocol prefers them to the dedicated lists.
fn find_setting(state: &Value, kind: SettingKind, wanted: &str) -> Option<Setting> {
    let matches = |id: &Value, name: &Value| {
        id.as_str() == Some(wanted)
            || name.as_str().is_some_and(|name| name.eq_ignore_ascii_case(wanted))
    };
    if let Some(option) = config_option(state, kind) {
        let entries = option["options"].as_array().into_iter().flatten();
        // Values may be grouped.
        let found = entries
            .flat_map(|entry| match entry["options"].as_array() {
                Some(group) => group.iter().collect::<Vec<_>>(),
                None => vec![entry],
            })
            .find(|entry| matches(&entry["value"], &entry["name"]));
        if let Some(entry) = found {
            return Some(Setting {
                method: "session/set_config_option",
                params: json!({ "configId": option["id"], "value": entry["value"] }),
                current: option["currentValue"] == entry["value"],
            });
        }
    }
    let (entries, current, field, method) = legacy_settings(state, kind)?;
    let entry = entries
        .iter()
        .find(|entry| matches(&entry[field], &entry["name"]))?;
    let mut params = json!({});
    params[match kind {
        SettingKind::Mode => "modeId",
        SettingKind::Model => "modelId",
    }] = entry[field].clone();
    Some(Setting {
        method,
        params,
        current: *current == entry[field],
    })
}

// ── Permission requests ──

fn permission_options(params: &Value) -> Vec<PromptOption> {
    let options = params["options"].as_array().into_iter().flatten();
    options
        .filter_map(|option| {
            let kind = match option["kind"].as_str()? {
                "allow_once" => PromptOptionKind::AllowOnce,
                "allow_always" => PromptOptionKind::AllowAlways,
                "reject_once" => PromptOptionKind::RejectOnce,
                "reject_always" => PromptOptionKind::RejectAlways,
                _ => return None,
            };
            let name = option["name"].as_str().unwrap_or_default();
            // Plain names say no more than the kind, which the UI translates.
            let plain = ["allow", "allow once", "deny", "reject", "reject once"]
                .iter()
                .any(|plain| name.eq_ignore_ascii_case(plain));
            Some(PromptOption {
                id: option["optionId"].as_str()?.to_string(),
                label: if plain { String::new() } else { name.to_string() },
                kind,
            })
        })
        .collect()
}

fn permission_prompt(params: &Value, options: Vec<PromptOption>) -> ChatPrompt {
    let tool_call = &params["toolCall"];
    let text = |key: &str| tool_call[key].as_str().unwrap_or_default().to_string();
    let mut prompt = ChatPrompt::new(PromptBody::Approval { options });
    prompt.title = text("title");
    prompt.tool_name = match text("name") {
        name if name.is_empty() => text("kind"),
        name => name,
    };
    prompt.detail = tool_call_detail(tool_call);
    prompt
}

/// What the tool call would do: its command, its changes, or else its input.
fn tool_call_detail(tool_call: &Value) -> String {
    let input = &tool_call["rawInput"];
    let command = ["CommandLine", "command", "cmd"]
        .iter()
        .find_map(|key| input[*key].as_str())
        .filter(|_| tool_call["kind"] == "execute");
    let diffs: Vec<String> = tool_call["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|content| content["type"] == "diff")
        .map(|diff| {
            let text = |key: &str| diff[key].as_str().unwrap_or_default();
            diff_text(text("path"), text("oldText"), text("newText"))
        })
        .collect();
    let detail = if let Some(command) = command {
        command.to_string()
    } else if !diffs.is_empty() {
        diffs.join("\n\n")
    } else if input.is_null() {
        String::new()
    } else {
        serde_json::to_string_pretty(input).unwrap_or_default()
    };
    match detail.char_indices().nth(MAX_DETAIL_CHARS) {
        Some((end, _)) => format!("{}\n…（内容过长，已截断）", &detail[..end]),
        None => detail,
    }
}

/// The path, then the changed lines with a little context.
fn diff_text(path: &str, old: &str, new: &str) -> String {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let same_start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let same_end = old[same_start..]
        .iter()
        .rev()
        .zip(new[same_start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old_end = old.len() - same_end;
    let mut lines = vec![path.to_string()];
    let mut push = |prefix: &str, part: &[&str]| {
        lines.extend(part.iter().map(|line| format!("{prefix}{line}")));
    };
    push("  ", &old[same_start.saturating_sub(DIFF_CONTEXT_LINES)..same_start]);
    push("- ", &old[same_start..old_end]);
    push("+ ", &new[same_start..new.len() - same_end]);
    push("  ", &old[old_end..(old_end + DIFF_CONTEXT_LINES).min(old.len())]);
    lines.join("\n")
}

fn cancelled_outcome() -> Value {
    json!({ "outcome": { "outcome": "cancelled" } })
}

/// Closing the prompt refuses the action if the agent offers that; only a
/// withdrawn request is reported as cancelled.
fn permission_outcome(options: &[PromptOption], answer: &PromptAnswer, withdrawn: bool) -> Value {
    if withdrawn {
        return cancelled_outcome();
    }
    let of_kind = |kind: PromptOptionKind| {
        options
            .iter()
            .find(|option| option.kind == kind)
            .map(|option| option.id.as_str())
    };
    let picked = match answer {
        PromptAnswer::Option { option_id } => Some(option_id.as_str()),
        _ => of_kind(PromptOptionKind::RejectOnce)
            .or_else(|| of_kind(PromptOptionKind::RejectAlways)),
    };
    match picked {
        Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
        None => cancelled_outcome(),
    }
}

// ── Questions (elicitation) ──

struct FormField {
    id: String,
    /// Shown label and the value it stands for; empty for free text.
    choices: Vec<(String, Value)>,
    multi_select: bool,
    /// The field that takes free text besides the choices.
    other: Option<String>,
}

/// Map an elicitation form to questions; `None` if it holds anything but
/// text and choices.
fn elicitation_form(params: &Value) -> Option<(ChatPrompt, Vec<FormField>)> {
    if params["mode"] != "form" {
        return None;
    }
    let properties = params["requestedSchema"]["properties"].as_object()?;
    // Keys are sorted as text; this puts `q2` before `q10`.
    let mut ids: Vec<&String> = properties.keys().collect();
    ids.sort_by_key(|id| id.len());

    let mut fields = Vec::new();
    let mut questions = Vec::new();
    for id in ids {
        // `q1_other` is the free-text companion of `q1`.
        if id.strip_suffix("_other").is_some_and(|base| properties.contains_key(base)) {
            continue;
        }
        let schema = &properties[id];
        let (choices, multi_select) = match schema["type"].as_str()? {
            "string" => (form_choices(schema), false),
            "array" => (form_choices(&schema["items"]), true),
            _ => return None,
        };
        if multi_select && choices.is_empty() {
            return None;
        }
        let other = Some(format!("{id}_other")).filter(|other| properties.contains_key(other));
        let text = |key: &str| schema[key].as_str().filter(|text| !text.is_empty());
        questions.push(PromptQuestion {
            id: id.clone(),
            header: String::new(),
            question: text("title").or(text("description")).unwrap_or(id).to_string(),
            choices: choices
                .iter()
                .map(|(label, _)| QuestionChoice {
                    label: label.clone(),
                    description: String::new(),
                })
                .collect(),
            multi_select,
            allow_other: choices.is_empty() || other.is_some(),
            secret: false,
        });
        fields.push(FormField {
            id: id.clone(),
            choices,
            multi_select,
            other,
        });
    }
    if questions.is_empty() {
        return None;
    }
    let mut prompt = ChatPrompt::new(PromptBody::Questions { questions });
    prompt.title = params["message"].as_str().unwrap_or_default().to_string();
    Some((prompt, fields))
}

fn form_choices(schema: &Value) -> Vec<(String, Value)> {
    let label_of = |value: &Value| match value.as_str() {
        Some(text) => text.to_string(),
        None => value.to_string(),
    };
    if let Some(values) = schema["enum"].as_array() {
        return values.iter().map(|value| (label_of(value), value.clone())).collect();
    }
    let titled = schema["oneOf"].as_array().or_else(|| schema["anyOf"].as_array());
    titled
        .into_iter()
        .flatten()
        .filter_map(|choice| {
            let value = choice.get("const")?;
            let label = choice["title"].as_str().map(str::to_string);
            Some((label.unwrap_or_else(|| label_of(value)), value.clone()))
        })
        .collect()
}

fn form_result(fields: &[FormField], answer: &PromptAnswer) -> Value {
    let PromptAnswer::Answers { answers } = answer else {
        return json!({ "action": "cancel" });
    };
    let mut content = serde_json::Map::new();
    for field in fields {
        let mut picked = Vec::new();
        let mut typed = Vec::new();
        for reply in answers.get(&field.id).into_iter().flatten() {
            match field.choices.iter().find(|(label, _)| label == reply) {
                Some((_, value)) => picked.push(value.clone()),
                None if !reply.trim().is_empty() => typed.push(reply.as_str()),
                None => {}
            }
        }
        if !picked.is_empty() {
            let value = if field.multi_select {
                Value::Array(picked)
            } else {
                picked.swap_remove(0)
            };
            content.insert(field.id.clone(), value);
        }
        if !typed.is_empty() {
            let target = if field.choices.is_empty() {
                Some(&field.id)
            } else {
                field.other.as_ref()
            };
            if let Some(target) = target {
                content.insert(target.clone(), json!(typed.join("\n")));
            }
        }
    }
    if content.is_empty() {
        json!({ "action": "decline" })
    } else {
        json!({ "action": "accept", "content": content })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tokio::io::DuplexStream;

    const SESSION: &str = "239aa054-b7b8-4c6c-90dd-14e66763e8a8";

    #[derive(Clone)]
    struct TestSink(mpsc::UnboundedSender<ChatEvent>);

    impl ChatSink for TestSink {
        fn send(&self, event: ChatEvent) -> impl std::future::Future<Output = bool> + Send {
            std::future::ready(self.0.send(event).is_ok())
        }
    }

    fn agent() -> AcpAgent {
        AcpAgent {
            name: "Antigravity",
            source: "antigravity",
            command: String::new(),
            args: Vec::new(),
            env: &[],
            login_hint: "",
            ask_mode: "default",
            accept_edits_mode: "accept-edits",
        }
    }

    fn turn(resume_session_id: Option<&str>, permission_mode: PermissionMode) -> AcpTurn<'_> {
        AcpTurn {
            cwd: "/project",
            resume_session_id,
            prompt: "hi",
            model: "",
            permission_mode,
        }
    }

    /// The agent's end of an in-memory connection.
    struct FakeAgent {
        lines: Lines<BufReader<DuplexStream>>,
        writer: DuplexStream,
    }

    impl FakeAgent {
        async fn send(&mut self, frame: Value) {
            let line = format!("{frame}\n");
            self.writer.write_all(line.as_bytes()).await.unwrap();
        }

        async fn receive(&mut self) -> Value {
            let line = self.lines.next_line().await.unwrap().unwrap();
            serde_json::from_str(&line).unwrap()
        }

        /// Answer the next request, which must be `method`.
        async fn answer(&mut self, method: &str, reply: Value) -> Value {
            let request = self.receive().await;
            assert_eq!(request["method"], method);
            let mut frame = reply;
            frame["id"] = request["id"].clone();
            self.send(frame).await;
            request
        }

        async fn initialize(&mut self) {
            let capabilities =
                json!({ "loadSession": true, "sessionCapabilities": { "resume": {} } });
            self.answer(
                "initialize",
                json!({ "result": { "protocolVersion": 1, "agentCapabilities": capabilities } }),
            )
            .await;
        }

        async fn update(&mut self, session_id: &str, text: &str) {
            self.send(update(session_id, text)).await;
        }
    }

    fn update(session_id: &str, text: &str) -> Value {
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session_id,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": text },
                "messageId": "step-1",
            },
        } })
    }

    fn forwarded(text: &str) -> ChatEvent {
        ChatEvent::Notification {
            method: "session/update".to_string(),
            params: update(SESSION, text)["params"].clone(),
        }
    }

    fn permission_request() -> Value {
        json!({ "jsonrpc": "2.0", "id": "1", "method": "session/request_permission", "params": {
            "sessionId": SESSION,
            "toolCall": {
                "toolCallId": "342fa497",
                "name": "run_command",
                "status": "pending",
                "kind": "execute",
                "title": "mkdir made1",
                "rawInput": { "CommandLine": "mkdir made1", "WaitMsBeforeAsync": 5000 },
            },
            "options": [
                { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
            ],
        } })
    }

    fn connect<'a>(
        agent: &'a AcpAgent,
        prompts: &ChatPrompts,
    ) -> (
        Client<'a, TestSink, DuplexStream>,
        FakeAgent,
        mpsc::UnboundedReceiver<ChatEvent>,
    ) {
        let (client_reader, agent_writer) = tokio::io::duplex(64 * 1024);
        let (agent_reader, client_writer) = tokio::io::duplex(64 * 1024);
        let (events, received) = mpsc::unbounded_channel();
        let client =
            Client::new(agent, client_reader, client_writer, TestSink(events), prompts.clone());
        let fake = FakeAgent {
            lines: BufReader::new(agent_reader).lines(),
            writer: agent_writer,
        };
        (client, fake, received)
    }

    #[tokio::test]
    async fn a_loaded_session_hides_its_history_and_streams_while_a_prompt_waits() {
        let agent = agent();
        let prompts = ChatPrompts::new(true);
        let (mut client, mut fake, mut events) = connect(&agent, &prompts);
        let (_keep, mut cancel) = watch::channel(false);
        let turn = turn(Some(SESSION), PermissionMode::Ask);
        let script = async {
            fake.initialize().await;
            fake.answer(
                "session/resume",
                json!({ "error": { "code": -32603, "message": "retry, or load it with session/load" } }),
            )
            .await;
            let load = fake.receive().await;
            assert_eq!(load["method"], "session/load");
            assert_eq!(load["params"]["sessionId"], SESSION);
            fake.update(SESSION, "history").await;
            fake.send(json!({ "id": load["id"], "result": { "sessionId": SESSION } })).await;

            let prompt = fake.receive().await;
            assert_eq!(prompt["method"], "session/prompt");
            assert_eq!(events.recv().await, Some(ChatEvent::SessionId(SESSION.into())));
            fake.send(permission_request()).await;
            let Some(ChatEvent::Prompt(shown)) = events.recv().await else {
                panic!("no prompt shown");
            };
            assert_eq!(shown.detail, "mkdir made1");
            // Another session's updates are not ours to show.
            fake.update("another-session", "stray").await;
            fake.update(SESSION, "still working").await;
            assert_eq!(events.recv().await, Some(forwarded("still working")));

            let pick = PromptAnswer::Option { option_id: "allow".into() };
            prompts.answer(&shown.id, pick).unwrap();
            assert_eq!(events.recv().await, Some(ChatEvent::PromptResolved(shown.id)));
            let reply = fake.receive().await;
            assert_eq!(reply["id"], "1");
            assert_eq!(
                reply["result"],
                json!({ "outcome": { "outcome": "selected", "optionId": "allow" } })
            );
            fake.send(json!({ "id": prompt["id"], "result": { "stopReason": "end_turn" } })).await;
        };
        let (outcome, ()) = tokio::join!(client.run(&turn, &mut cancel), script);
        assert_eq!(outcome, Ok(true));
    }

    #[tokio::test]
    async fn stopping_cancels_the_turn_and_its_open_prompt() {
        let agent = agent();
        let prompts = ChatPrompts::new(true);
        let (mut client, mut fake, mut events) = connect(&agent, &prompts);
        let (stop, mut cancel) = watch::channel(false);
        let turn = turn(None, PermissionMode::Ask);
        let script = async {
            fake.initialize().await;
            fake.answer("session/new", json!({ "result": { "sessionId": SESSION } })).await;
            let prompt = fake.receive().await;
            assert_eq!(events.recv().await, Some(ChatEvent::SessionId(SESSION.into())));
            fake.send(permission_request()).await;
            assert!(matches!(events.recv().await, Some(ChatEvent::Prompt(_))));
            stop.send_replace(true);

            let cancel_frame = fake.receive().await;
            assert_eq!(cancel_frame["method"], "session/cancel");
            assert_eq!(cancel_frame["params"]["sessionId"], SESSION);
            assert_eq!(fake.receive().await["result"], cancelled_outcome());
            fake.send(json!({ "id": prompt["id"], "result": { "stopReason": "cancelled" } })).await;
        };
        let (outcome, ()) = tokio::join!(client.run(&turn, &mut cancel), script);
        assert_eq!(outcome, Ok(false));
        assert!(matches!(events.recv().await, Some(ChatEvent::PromptResolved(_))));
    }

    #[tokio::test]
    async fn an_empty_or_different_session_is_an_error() {
        for (opened, replays) in [(SESSION, false), ("another-session", true)] {
            let agent = agent();
            let prompts = ChatPrompts::new(false);
            let (mut client, mut fake, _events) = connect(&agent, &prompts);
            let (_keep, mut cancel) = watch::channel(false);
            let turn = turn(Some(SESSION), PermissionMode::Ask);
            let script = async {
                fake.answer(
                    "initialize",
                    json!({ "result": { "protocolVersion": 1, "agentCapabilities": { "loadSession": true } } }),
                )
                .await;
                if replays {
                    fake.update(SESSION, "history").await;
                }
                fake.answer("session/load", json!({ "result": { "sessionId": opened } })).await;
            };
            let (outcome, ()) = tokio::join!(client.run(&turn, &mut cancel), script);
            assert!(matches!(outcome, Err(CallError::Failed(_))));
        }
    }

    #[tokio::test]
    async fn a_refused_mode_falls_back_to_asking() {
        let agent = agent();
        let prompts = ChatPrompts::new(true);
        let (mut client, mut fake, mut events) = connect(&agent, &prompts);
        let (_keep, mut cancel) = watch::channel(false);
        let turn = turn(None, PermissionMode::AcceptEdits);
        let modes = json!({ "currentModeId": "default", "availableModes": [
            { "id": "default", "name": "Default" },
            { "id": "accept-edits", "name": "Accept edits" },
        ] });
        let script = async {
            fake.initialize().await;
            fake.answer(
                "session/new",
                json!({ "result": { "sessionId": SESSION, "modes": modes } }),
            )
            .await;
            let refused = json!({ "error": { "code": -32602, "message": "Unknown mode" } });
            let request = fake.answer("session/set_mode", refused).await;
            assert_eq!(request["params"]["modeId"], "accept-edits");
            let request = fake.answer("session/set_mode", json!({ "result": {} })).await;
            assert_eq!(request["params"]["modeId"], "default");
            fake.answer("session/prompt", json!({ "result": { "stopReason": "end_turn" } })).await;
        };
        let (outcome, ()) = tokio::join!(client.run(&turn, &mut cancel), script);
        assert_eq!(outcome, Ok(true));
        assert_eq!(events.recv().await, Some(ChatEvent::SessionId(SESSION.into())));
        assert!(matches!(events.recv().await, Some(ChatEvent::Notice(_))));
    }

    #[test]
    fn settings_are_found_in_options_then_in_the_older_lists() {
        let state = json!({
            "models": { "currentModelId": "gemini-4-neon-high", "availableModels": [
                { "modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)" },
                { "modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)" },
            ] },
            "configOptions": [{
                "id": "model", "category": "model", "type": "select",
                "currentValue": "gemini-4-neon",
                "options": [
                    { "value": "gemini-4-neon", "name": "Gemini 4 Neon" },
                    { "group": "more", "name": "More", "options": [
                        { "value": "gemini-4-carbon", "name": "Gemini 4 Carbon" },
                    ] },
                ],
            }],
        });
        let find = |wanted: &str| find_setting(&state, SettingKind::Model, wanted);
        assert!(find("gemini-4-neon").unwrap().current);
        let grouped = find("Gemini 4 Carbon").unwrap();
        assert_eq!(grouped.method, "session/set_config_option");
        assert_eq!(grouped.params, json!({ "configId": "model", "value": "gemini-4-carbon" }));
        assert!(!grouped.is_confirmed_by(&state));
        let older = find("gemini-4-neon-low").unwrap();
        assert_eq!(older.method, "session/set_model");
        assert_eq!(older.params, json!({ "modelId": "gemini-4-neon-low" }));
        assert!(find("nope").is_none());
        assert!(!has_settings(&state, SettingKind::Mode));
    }

    #[test]
    fn dismissing_a_permission_request_never_allows_it() {
        let request = permission_request();
        let options = permission_options(&request["params"]);
        assert_eq!(options.len(), 2);
        assert_eq!(options[0].label, "");
        let selected =
            |id: &str| json!({ "outcome": { "outcome": "selected", "optionId": id } });
        let allow = PromptAnswer::Option { option_id: "allow".into() };
        assert_eq!(permission_outcome(&options, &allow, false), selected("allow"));
        assert_eq!(permission_outcome(&options, &allow, true), cancelled_outcome());
        let dismissed = PromptAnswer::Dismissed;
        assert_eq!(permission_outcome(&options, &dismissed, false), selected("deny"));
        assert_eq!(permission_outcome(&options[..1], &dismissed, false), cancelled_outcome());
    }

    #[test]
    fn a_file_change_is_shown_as_its_changed_lines() {
        let tool_call = json!({
            "kind": "edit",
            "rawInput": { "Path": "/project/a.txt" },
            "content": [{
                "type": "diff", "path": "/project/a.txt",
                "oldText": "1\n2\n3\n4\ntwo\n6\n", "newText": "1\n2\n3\n4\nthree\n6\n",
            }],
        });
        assert_eq!(
            tool_call_detail(&tool_call),
            "/project/a.txt\n  2\n  3\n  4\n- two\n+ three\n  6"
        );
        assert_eq!(diff_text("/n", "", "a\nb\n"), "/n\n+ a\n+ b");
    }

    #[test]
    fn questions_map_to_the_form_and_back() {
        let params = json!({
            "sessionId": SESSION,
            "mode": "form",
            "message": "The agent has 2 questions.",
            "requestedSchema": { "type": "object", "properties": {
                "q1": { "type": "string", "title": "Which color?", "oneOf": [
                    { "const": "1", "title": "Red" }, { "const": "2", "title": "Blue" },
                ] },
                "q1_other": { "type": "string", "title": "Other" },
                "q2": { "type": "array", "title": "Which sizes?", "items": { "anyOf": [
                    { "const": "1", "title": "S" }, { "const": "2", "title": "M" },
                ] } },
                "q2_other": { "type": "string", "title": "Other" },
            } },
        });
        let (prompt, fields) = elicitation_form(&params).unwrap();
        let PromptBody::Questions { questions } = &prompt.body else {
            panic!("not a question");
        };
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].question, "Which color?");
        assert!(questions[1].multi_select && questions[1].allow_other);

        let answers = |replies: &[(&str, &[&str])]| PromptAnswer::Answers {
            answers: replies
                .iter()
                .map(|(id, values)| {
                    (id.to_string(), values.iter().map(|value| value.to_string()).collect())
                })
                .collect(),
        };
        assert_eq!(
            form_result(&fields, &answers(&[("q1", &["Blue"]), ("q2", &["S", "XL"])])),
            json!({ "action": "accept", "content": { "q1": "2", "q2": ["1"], "q2_other": "XL" } })
        );
        assert_eq!(form_result(&fields, &answers(&[]))["action"], "decline");
        assert_eq!(form_result(&fields, &PromptAnswer::Dismissed)["action"], "cancel");
        assert!(elicitation_form(&json!({ "mode": "url" })).is_none());
    }

    #[test]
    fn stop_reasons_decide_the_outcome() {
        assert_eq!(stop_outcome("end_turn"), (true, None));
        assert_eq!(stop_outcome("cancelled"), (false, None));
        for reason in ["refusal", "max_tokens", "max_turn_requests", "something_new"] {
            let (finished, notice) = stop_outcome(reason);
            assert!(finished && notice.is_some());
        }
    }

    #[test]
    fn a_conversation_is_opened_from_the_data_directory_that_owns_it() {
        let home = std::env::temp_dir().join(format!("asv-acp-{}", uuid::Uuid::new_v4()));
        let gemini = home.join(".gemini");
        let profile = home.join(".cc-switch").join("agy").join("p1");
        let roots: Vec<PathBuf> = vec![
            gemini.join("antigravity"),
            gemini.join("antigravity-cli"),
            profile.join("antigravity-cli"),
        ];
        let ids = [
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-000000000002",
            "00000000-0000-4000-8000-000000000003",
        ];
        for (root, id) in roots.iter().zip(ids) {
            let store = root.join("conversations");
            std::fs::create_dir_all(&store).unwrap();
            std::fs::write(store.join(format!("{id}.db")), "").unwrap();
        }
        let args = |id: &str| {
            antigravity::conversation_root(&roots, id)
                .map(|root| antigravity_root_args(&root, Some(&gemini)))
        };
        let found = ids.map(args);
        let unknown = args("00000000-0000-4000-8000-000000000009");
        let escaping = args("../conversations/x");
        let _ = std::fs::remove_dir_all(&home);

        assert_eq!(found[0], Some(vec!["--app-data-dir=antigravity".to_string()]));
        assert_eq!(found[1], Some(Vec::new()));
        assert_eq!(
            found[2],
            Some(vec![format!("--gemini-dir={}", profile.to_string_lossy())])
        );
        assert_eq!(unknown, None);
        assert_eq!(escaping, None);
    }
}
