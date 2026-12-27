//! In-app chat turns run through the Claude CLI's stream-json protocol.
//!
//! One process per turn. stdin carries the user message and, when the client
//! can answer prompts, the control protocol: the CLI asks `can_use_tool` on
//! stdout and waits for our `control_response`.

use std::collections::HashMap;
use std::process::Stdio;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, watch};
use tokio::time::{timeout, Instant};

use crate::chat_cli::{
    apply_cli_env, kill_process_tree, validate_model, validate_session_id, ChatEvent, ChatSink,
    TurnRequest,
};
use crate::chat_prompt::{
    ChatPrompt, ChatPrompts, PermissionMode, PromptAnswer, PromptBody, PromptOption,
    PromptOptionKind, PromptQuestion, QuestionChoice,
};
use crate::{cli, cli_config};

/// How long the CLI may take to answer `initialize`; one that predates the
/// control protocol never does.
const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long an interrupted turn may take to report its end, and then to exit.
const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the CLI may take to exit once its stdin is closed.
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long output may trail in after the CLI is gone.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Finished background work makes the CLI start another turn within this time.
const FOLLOW_UP_WAIT: Duration = Duration::from_secs(5);

const INITIALIZE_ID: &str = "initialize";
const INTERRUPT_ID: &str = "interrupt";

const ALLOW: &str = "allow";
const ALLOW_ALWAYS: &str = "allow_always";
const REJECT: &str = "reject";

/// Longest text shown for one approval, in characters.
const MAX_DETAIL_CHARS: usize = 60_000;

/// Arguments for one headless Claude turn. The prompt is not among them: it
/// goes over stdin. Client-supplied values are validated and attached with
/// `=`, so none of them can be read as an option of its own.
fn claude_args(
    model: &str,
    mode: PermissionMode,
    interactive: bool,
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
        [
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            "--verbose",
        ]
        .map(String::from),
    );
    if interactive {
        args.extend(["--permission-prompt-tool", "stdio"].map(String::from));
    }
    match mode {
        PermissionMode::Full => args.push("--dangerously-skip-permissions".to_string()),
        PermissionMode::AcceptEdits => args.push("--permission-mode=acceptEdits".to_string()),
        // "default" is the asking mode by the name every version accepts. It
        // only replaces the user's `defaultMode`; their rules still apply.
        PermissionMode::Ask if interactive => {
            args.push("--permission-mode=default".to_string());
        }
        // Nobody to ask: leave the mode to the user's settings.
        PermissionMode::Ask => {}
    }
    Ok(args)
}

/// Run a Claude turn: spawn the CLI with the shared environment, stream its
/// stdout/stderr lines to `sink`, and pass its approvals and questions to
/// `prompts`. When `cancel` fires the turn is interrupted and the process
/// tree ended. Returns whether it succeeded.
pub(crate) async fn run_claude_turn(
    turn: TurnRequest<'_>,
    prompts: &ChatPrompts,
    sink: impl ChatSink,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool, String> {
    let cli_path = if turn.claude_path.is_empty() {
        cli::find_cli("claude")?
    } else {
        turn.claude_path.to_string()
    };
    let credentials =
        cli_config::resolve_credentials("claude", Some(turn.api_key), Some(turn.base_url))?;
    let mut cmd = Command::new(&cli_path);
    cmd.args(claude_args(
        turn.model,
        turn.permission_mode,
        prompts.is_interactive(),
        turn.resume_session_id,
    )?);
    apply_cli_env(&mut cmd, "claude", &cli_path, &credentials)?;
    cmd.current_dir(turn.project_dir);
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
        .map_err(|error| format!("Failed to spawn CLI process: {error}"))?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err("Failed to open the CLI's pipes".to_string());
    };
    let mut lines = BufReader::new(stdout).lines();
    let (input, frames) = mpsc::unbounded_channel();
    let writer = tokio::spawn(write_frames(stdin, frames));
    let mut stderr_task = tokio::spawn(forward_stderr(stderr, sink.clone()));
    let mut dialogue = Dialogue::new(prompts, sink, cancel.clone(), input, turn.prompt);

    let mut exited = None;
    let mut drain_until = None;
    let end = loop {
        let deadline = drain_until.or_else(|| dialogue.deadline());
        // Open prompts come before new lines, so that a prompt is registered
        // by the time the CLI may withdraw it.
        let step = tokio::select! {
            biased;
            _ = cancel.changed() => Step::Stop,
            answered = dialogue.asking.next(), if !dialogue.asking.is_empty() => {
                Step::Answered(answered)
            }
            line = lines.next_line() => Step::Line(line.unwrap_or_default()),
            status = child.wait(), if exited.is_none() => {
                Step::Exited(status.is_ok_and(|status| status.success()))
            }
            _ = sleep_until(deadline) => Step::TimedOut,
        };
        match step {
            Step::Stop => break End::Stopped,
            Step::Answered(Some((request_id, answer))) => dialogue.on_answer(&request_id, &answer),
            Step::Answered(None) => {}
            Step::Line(Some(line)) => match dialogue.on_line(line).await {
                Ok(true) => {}
                Ok(false) => break End::Stopped,
                Err(message) => break End::Failed(message),
            },
            Step::Line(None) => break End::Closed,
            Step::Exited(success) => {
                exited = Some(success);
                // Something it started may still hold its stdout open.
                drain_until = Some(Instant::now() + DRAIN_TIMEOUT);
            }
            Step::TimedOut if drain_until.is_some() => break End::Closed,
            Step::TimedOut => match dialogue.phase {
                Phase::Starting(_) => {
                    break End::Failed(format!(
                        "Claude CLI 在 {} 秒内没有响应对话协议，可能版本过旧，请升级 Claude Code 后重试",
                        INITIALIZE_TIMEOUT.as_secs()
                    ));
                }
                Phase::Running => dialogue.close_input(),
                Phase::Closing(_) => break End::Closed,
            },
        }
    };

    dialogue.dismiss_open().await;
    let outcome = match end {
        End::Stopped => {
            stop(&mut child, &mut dialogue, &mut lines).await;
            Ok(false)
        }
        End::Failed(message) => {
            kill_process_tree(&mut child).await;
            Err(message)
        }
        End::Closed => {
            dialogue.input = None;
            if exited.is_none() {
                if let Ok(status) = timeout(EXIT_TIMEOUT, child.wait()).await {
                    exited = Some(status.is_ok_and(|status| status.success()));
                }
            }
            match exited {
                Some(success) => Ok(success),
                None => {
                    kill_process_tree(&mut child).await;
                    Ok(dialogue.succeeded)
                }
            }
        }
    };
    writer.abort();
    if timeout(DRAIN_TIMEOUT, &mut stderr_task).await.is_err() {
        stderr_task.abort();
        let _ = stderr_task.await;
    }
    outcome
}

/// What the turn's loop reacts to.
enum Step {
    Stop,
    Answered(Option<(String, PromptAnswer)>),
    Line(Option<String>),
    Exited(bool),
    TimedOut,
}

/// Why the turn's loop ended.
enum End {
    /// Cancelled, or the client is gone.
    Stopped,
    Failed(String),
    /// The CLI finished, or should have.
    Closed,
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Write queued frames to the CLI. Its own task, so a large answer never
/// keeps the turn from reading stdout; stdin closes with the channel.
async fn write_frames(mut stdin: ChildStdin, mut frames: mpsc::UnboundedReceiver<String>) {
    while let Some(mut frame) = frames.recv().await {
        frame.push('\n');
        if stdin.write_all(frame.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            break;
        }
    }
}

async fn forward_stderr(stderr: ChildStderr, sink: impl ChatSink) {
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if !sink.send(ChatEvent::Stderr(line)).await {
            break;
        }
    }
}

/// Stop a turn: interrupt it so the CLI records that in the session, then
/// make sure the process tree is gone. Its remaining output is not shown.
async fn stop<S: ChatSink>(
    child: &mut Child,
    dialogue: &mut Dialogue<S>,
    lines: &mut Lines<BufReader<ChildStdout>>,
) {
    if dialogue.can_interrupt() {
        dialogue.send(&control_request(INTERRUPT_ID, "interrupt"));
        let settled = async {
            while let Ok(Some(line)) = lines.next_line().await {
                let message: Value = serde_json::from_str(&line).unwrap_or_default();
                if message["type"].as_str() == Some("result") {
                    break;
                }
            }
        };
        if timeout(INTERRUPT_TIMEOUT, settled).await.is_ok() {
            dialogue.input = None;
            if timeout(INTERRUPT_TIMEOUT, child.wait()).await.is_ok() {
                return;
            }
        }
    }
    kill_process_tree(child).await;
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// Waiting for the answer to `initialize`, until the given time.
    Starting(Instant),
    Running,
    /// stdin is closed; the CLI should exit by the given time.
    Closing(Instant),
}

/// A `can_use_tool` request the user has not answered yet.
struct OpenRequest {
    prompt_id: String,
    request: Value,
}

/// Our side of the stream-json conversation with one CLI process.
struct Dialogue<S: ChatSink> {
    prompts: ChatPrompts,
    sink: S,
    cancel: watch::Receiver<bool>,
    /// Frames for the CLI's stdin; `None` once it is closed.
    input: Option<mpsc::UnboundedSender<String>>,
    /// Sent once the CLI has answered `initialize`.
    user_message: Value,
    phase: Phase,
    /// The last turn reported its result and no other has begun.
    idle: bool,
    /// Whether the last result was a success.
    succeeded: bool,
    /// Background agents and commands still at work.
    background_tasks: usize,
    last_activity: Instant,
    /// By the CLI's request id.
    open: HashMap<String, OpenRequest>,
    asking: FuturesUnordered<BoxFuture<'static, (String, PromptAnswer)>>,
}

impl<S: ChatSink> Dialogue<S> {
    fn new(
        prompts: &ChatPrompts,
        sink: S,
        cancel: watch::Receiver<bool>,
        input: mpsc::UnboundedSender<String>,
        prompt: &str,
    ) -> Self {
        let now = Instant::now();
        let mut dialogue = Self {
            prompts: prompts.clone(),
            sink,
            cancel,
            input: Some(input),
            user_message: json!({
                "type": "user",
                "session_id": "",
                "message": { "role": "user", "content": prompt },
                "parent_tool_use_id": null,
            }),
            phase: Phase::Running,
            idle: false,
            succeeded: false,
            background_tasks: 0,
            last_activity: now,
            open: HashMap::new(),
            asking: FuturesUnordered::new(),
        };
        if prompts.is_interactive() {
            dialogue.phase = Phase::Starting(now + INITIALIZE_TIMEOUT);
            dialogue.send(&control_request(INITIALIZE_ID, "initialize"));
        } else {
            // With stdin closed the CLI refuses whatever would need asking.
            dialogue.send(&dialogue.user_message);
            dialogue.input = None;
        }
        dialogue
    }

    fn send(&self, frame: &Value) {
        if let Some(input) = &self.input {
            // Fails only when the CLI is gone, which its stdout reports.
            let _ = input.send(frame.to_string());
        }
    }

    /// When to act if nothing happens until then.
    fn deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Starting(at) | Phase::Closing(at) => Some(at),
            // No limit while background work runs: it may take long and still
            // ask for approval. The user can stop the turn.
            Phase::Running
                if self.prompts.is_interactive()
                    && self.idle
                    && self.asking.is_empty()
                    && self.background_tasks == 0 =>
            {
                Some(self.last_activity + FOLLOW_UP_WAIT)
            }
            Phase::Running => None,
        }
    }

    fn close_input(&mut self) {
        self.input = None;
        self.phase = Phase::Closing(Instant::now() + EXIT_TIMEOUT);
    }

    fn can_interrupt(&self) -> bool {
        self.input.is_some() && self.phase == Phase::Running && !self.idle
    }

    /// Handle one stdout line. `Ok(false)` once the client is gone; an `Err`
    /// ends the turn with that message.
    async fn on_line(&mut self, line: String) -> Result<bool, String> {
        let message: Value = serde_json::from_str(&line).unwrap_or_default();
        let kind = message["type"].as_str().unwrap_or_default();
        if kind != "keep_alive" {
            self.last_activity = Instant::now();
        }
        match kind {
            "control_request" => self.on_request(&message),
            "control_response" => self.on_response(&message["response"])?,
            "control_cancel_request" => {
                self.withdraw(message["request_id"].as_str().unwrap_or_default());
            }
            _ => {
                if !self.sink.send(ChatEvent::Stdout(line)).await {
                    return Ok(false);
                }
                self.track(&message);
            }
        }
        Ok(true)
    }

    /// Follow whether the CLI is at work, to know when to close its stdin.
    fn track(&mut self, message: &Value) {
        match (message["type"].as_str(), message["subtype"].as_str()) {
            (Some("system"), Some("init")) => {
                self.idle = false;
                if matches!(self.phase, Phase::Closing(_)) {
                    self.phase = Phase::Running;
                }
            }
            (Some("system"), Some("background_tasks_changed")) => {
                self.background_tasks = message["tasks"].as_array().map_or(0, |tasks| {
                    tasks
                        .iter()
                        .filter(|task| task["ambient"].as_bool() != Some(true))
                        .count()
                });
            }
            (Some("result"), _) => {
                self.idle = true;
                self.succeeded = message["is_error"].as_bool() != Some(true);
                // Background work may still ask for approval, and its end
                // starts another turn: keep stdin open for both.
                let settled = self.asking.is_empty()
                    && self.background_tasks == 0
                    && message["queued_turn_count"].as_u64().unwrap_or(0) == 0;
                if settled && self.prompts.is_interactive() {
                    self.close_input();
                }
            }
            _ => {}
        }
    }

    fn on_response(&mut self, response: &Value) -> Result<(), String> {
        let starting = matches!(self.phase, Phase::Starting(_));
        if !starting || response["request_id"].as_str() != Some(INITIALIZE_ID) {
            return Ok(());
        }
        if response["subtype"].as_str() == Some("error") {
            let error = response["error"].as_str().unwrap_or("未知错误");
            return Err(format!("Claude CLI 初始化失败：{error}"));
        }
        self.phase = Phase::Running;
        self.send(&self.user_message);
        Ok(())
    }

    fn on_request(&mut self, message: &Value) {
        let id = message["request_id"].as_str().unwrap_or_default().to_string();
        let request = &message["request"];
        let subtype = request["subtype"].as_str().unwrap_or_default();
        if subtype != "can_use_tool" {
            // The CLI waits for every request, so refuse what we don't know.
            let error = format!("Unsupported control request: {subtype}");
            self.send(&control_error(&id, &error));
            return;
        }
        let prompt = permission_prompt(request);
        self.open.insert(
            id.clone(),
            OpenRequest {
                prompt_id: prompt.id.clone(),
                request: request.clone(),
            },
        );
        let (prompts, sink, cancel) =
            (self.prompts.clone(), self.sink.clone(), self.cancel.clone());
        self.asking.push(Box::pin(async move {
            let answer = prompts.ask(prompt, &sink, &cancel).await;
            (id, answer)
        }));
    }

    fn on_answer(&mut self, request_id: &str, answer: &PromptAnswer) {
        self.last_activity = Instant::now();
        // A withdrawn request takes no answer.
        if let Some(open) = self.open.remove(request_id) {
            let response = permission_response(&open.request, answer);
            self.send(&control_success(request_id, &response));
        }
    }

    /// The CLI no longer waits for this request.
    fn withdraw(&mut self, request_id: &str) {
        if let Some(open) = self.open.remove(request_id) {
            let _ = self.prompts.answer(&open.prompt_id, PromptAnswer::Dismissed);
        }
    }

    /// Close every prompt still shown, without answering the CLI.
    async fn dismiss_open(&mut self) {
        for (_, open) in self.open.drain() {
            let _ = self.prompts.answer(&open.prompt_id, PromptAnswer::Dismissed);
        }
        while self.asking.next().await.is_some() {}
    }
}

// ── Protocol frames ──

fn control_request(id: &str, subtype: &str) -> Value {
    json!({
        "type": "control_request",
        "request_id": id,
        "request": { "subtype": subtype },
    })
}

fn control_success(request_id: &str, response: &Value) -> Value {
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request_id, "response": response },
    })
}

fn control_error(request_id: &str, error: &str) -> Value {
    json!({
        "type": "control_response",
        "response": { "subtype": "error", "request_id": request_id, "error": error },
    })
}

/// The answer to a `can_use_tool` request.
fn permission_response(request: &Value, answer: &PromptAnswer) -> Value {
    let input = &request["input"];
    let deny = |message: &str| json!({ "behavior": "deny", "message": message });
    match answer {
        PromptAnswer::Option { option_id } if option_id == ALLOW => {
            json!({ "behavior": "allow", "updatedInput": input })
        }
        PromptAnswer::Option { option_id } if option_id == ALLOW_ALWAYS => json!({
            "behavior": "allow",
            "updatedInput": input,
            "updatedPermissions": request["permission_suggestions"],
        }),
        PromptAnswer::Option { .. } => deny("用户拒绝了此操作"),
        PromptAnswer::Answers { answers } => match question_answers(input, answers) {
            Some(answers) => {
                let mut updated = input.clone();
                updated["answers"] = answers;
                json!({ "behavior": "allow", "updatedInput": updated })
            }
            None => deny("用户没有回答问题"),
        },
        PromptAnswer::Dismissed if request["tool_name"].as_str() == Some("AskUserQuestion") => {
            deny("用户关闭了问题，没有回答")
        }
        PromptAnswer::Dismissed => deny("用户没有批准此操作"),
    }
}

/// `AskUserQuestion` answers as the CLI expects them: by question text,
/// several picks joined with ", ". `None` when nothing was answered.
fn question_answers(input: &Value, answers: &HashMap<String, Vec<String>>) -> Option<Value> {
    let mut by_question = serde_json::Map::new();
    for (index, question) in input["questions"].as_array()?.iter().enumerate() {
        let picked: Vec<&str> = answers
            .get(&index.to_string())
            .into_iter()
            .flatten()
            .map(|answer| answer.trim())
            .filter(|answer| !answer.is_empty())
            .collect();
        if let (Some(text), false) = (question["question"].as_str(), picked.is_empty()) {
            by_question.insert(text.to_string(), Value::String(picked.join(", ")));
        }
    }
    (!by_question.is_empty()).then_some(Value::Object(by_question))
}

// ── What the user is shown ──

/// The prompt for a `can_use_tool` request.
fn permission_prompt(request: &Value) -> ChatPrompt {
    let tool_name = request["tool_name"].as_str().unwrap_or_default();
    let input = &request["input"];
    if tool_name == "AskUserQuestion" {
        let questions = parse_questions(input);
        if !questions.is_empty() {
            let mut prompt = ChatPrompt::new(PromptBody::Questions { questions });
            prompt.tool_name = tool_name.to_string();
            return prompt;
        }
    }

    let option = |id: &str, label: String, kind| PromptOption {
        id: id.to_string(),
        label,
        kind,
    };
    let mut options = vec![option(ALLOW, String::new(), PromptOptionKind::AllowOnce)];
    if let Some(suggestions) = permanent_suggestions(request) {
        let label = always_label(suggestions);
        options.push(option(ALLOW_ALWAYS, label, PromptOptionKind::AllowAlways));
    }
    options.push(option(REJECT, String::new(), PromptOptionKind::RejectOnce));

    let mut prompt = ChatPrompt::new(PromptBody::Approval { options });
    prompt.tool_name = tool_name.to_string();
    prompt.title = if tool_name == "ExitPlanMode" {
        "Claude 已拟好计划，是否开始执行？".to_string()
    } else {
        ["title", "description"]
            .iter()
            .filter_map(|key| request[*key].as_str())
            .map(plain_text)
            .find(|text| !text.is_empty())
            .unwrap_or_else(|| {
                let name = request["display_name"].as_str().unwrap_or(tool_name);
                format!("Claude 想使用 {}", plain_text(name))
            })
    };
    prompt.detail = cap_detail(tool_detail(tool_name, input));
    prompt.reason = ask_reason(request);
    prompt
}

fn parse_questions(input: &Value) -> Vec<PromptQuestion> {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let questions = input["questions"].as_array().map(Vec::as_slice).unwrap_or_default();
    questions
        .iter()
        .enumerate()
        .map(|(index, question)| PromptQuestion {
            id: index.to_string(),
            header: text(&question["header"]),
            question: text(&question["question"]),
            choices: question["options"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|choice| QuestionChoice {
                    label: text(&choice["label"]),
                    description: text(&choice["description"]),
                })
                .collect(),
            multi_select: question["multiSelect"].as_bool().unwrap_or(false),
            allow_other: true,
            secret: false,
        })
        .collect()
}

/// The CLI's proposed permission updates, when it lets them be offered.
fn permanent_suggestions(request: &Value) -> Option<&[Value]> {
    let refused = ["suppress_always_allow_rule", "auto_mode_unchecked"]
        .iter()
        .any(|key| request[*key].as_bool() == Some(true));
    request["permission_suggestions"]
        .as_array()
        .map(Vec::as_slice)
        .filter(|suggestions| !refused && !suggestions.is_empty())
}

/// Says what "always" covers and where it is kept. A `session` update ends
/// with the process, which here means with the turn.
fn always_label(suggestions: &[Value]) -> String {
    fn list(values: &Value, name: fn(&Value) -> String) -> String {
        let values = values.as_array().map(Vec::as_slice).unwrap_or_default();
        values.iter().map(name).collect::<Vec<_>>().join("、")
    }
    let parts: Vec<String> = suggestions
        .iter()
        .map(|update| {
            let what = match update["type"].as_str().unwrap_or_default() {
                "addRules" | "replaceRules" => list(&update["rules"], |rule| {
                    let tool = rule["toolName"].as_str().unwrap_or_default();
                    match rule["ruleContent"].as_str() {
                        Some(content) => format!("{tool}({content})"),
                        None => tool.to_string(),
                    }
                }),
                "addDirectories" => {
                    let directories = list(&update["directories"], |directory| {
                        directory.as_str().unwrap_or_default().to_string()
                    });
                    format!("访问 {directories}")
                }
                "setMode" => match update["mode"].as_str().unwrap_or_default() {
                    "acceptEdits" => "修改文件".to_string(),
                    mode => format!("切换到 {mode} 模式"),
                },
                other => other.to_string(),
            };
            let scope = match update["destination"].as_str() {
                Some("localSettings" | "projectSettings") => "写入项目设置",
                Some("userSettings") => "写入用户设置",
                _ => "仅本轮",
            };
            format!("{what}（{scope}）")
        })
        .collect();
    format!("始终允许：{}", plain_text(&parts.join("；")))
}

/// What the tool would do, readable where the input's shape is known.
fn tool_detail(tool_name: &str, input: &Value) -> String {
    let field = |key: &str| input[key].as_str();
    let known = match tool_name {
        "Bash" | "PowerShell" => field("command").map(str::to_string),
        "ExitPlanMode" => field("plan").map(str::to_string),
        "Write" => field("file_path")
            .zip(field("content"))
            .map(|(path, content)| format!("{path}\n\n{content}")),
        "Edit" => field("file_path")
            .zip(field("old_string").zip(field("new_string")))
            .map(|(path, (old, new))| {
                let scope = if input["replace_all"].as_bool() == Some(true) {
                    "（替换所有匹配）"
                } else {
                    ""
                };
                let marked = |sign: char, text: &str| {
                    text.lines().map(|line| format!("\n{sign}{line}")).collect::<String>()
                };
                format!("{path}{scope}\n{}{}", marked('-', old), marked('+', new))
            }),
        _ => None,
    };
    known.unwrap_or_else(|| serde_json::to_string_pretty(input).unwrap_or_default())
}

/// Shorten an extreme text in the middle: the end of a command matters as
/// much as its start.
fn cap_detail(detail: String) -> String {
    let total = detail.chars().count();
    if total <= MAX_DETAIL_CHARS {
        return detail;
    }
    let tail = MAX_DETAIL_CHARS / 4;
    let head = MAX_DETAIL_CHARS - tail;
    let start: String = detail.chars().take(head).collect();
    let end: String = detail.chars().skip(total - tail).collect();
    let omitted = total - MAX_DETAIL_CHARS;
    format!("{start}\n\n……（内容过长，此处省略 {omitted} 个字符）……\n\n{end}")
}

/// Why the CLI asks, and what else the user should know before allowing.
fn ask_reason(request: &Value) -> String {
    let mut reasons = Vec::new();
    if let Some(reason) = request["decision_reason"].as_str() {
        reasons.push(plain_text(reason));
    }
    if request["decision_reason_type"].as_str() == Some("rule")
        || request["matched_ask_rule"].is_object()
    {
        reasons.push("权限规则要求先询问".to_string());
    }
    if let Some(path) = request["blocked_path"].as_str() {
        reasons.push(format!("涉及路径：{}", plain_text(path)));
    }
    if request["input"]["dangerouslyDisableSandbox"].as_bool() == Some(true) {
        reasons.push("将在沙箱外运行".to_string());
    }
    if request["agent_id"].is_string() {
        reasons.push("由子代理发起".to_string());
    }
    reasons.retain(|reason| !reason.is_empty());
    reasons.join("\n")
}

/// The CLI's texts may carry terminal escapes; drop them.
fn plain_text(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.next_if_eq(&'[').is_some() {
                // Parameters, then one final byte.
                while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
            }
        } else if c == '\n' || !c.is_control() {
            plain.push(c);
        }
    }
    plain.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "0198c0de-1234-7abc-8def-0123456789ab";

    #[derive(Clone)]
    struct TestSink(mpsc::UnboundedSender<ChatEvent>);

    impl ChatSink for TestSink {
        fn send(&self, event: ChatEvent) -> impl std::future::Future<Output = bool> + Send {
            std::future::ready(self.0.send(event).is_ok())
        }
    }

    struct Harness {
        dialogue: Dialogue<TestSink>,
        prompts: ChatPrompts,
        frames: mpsc::UnboundedReceiver<String>,
        events: mpsc::UnboundedReceiver<ChatEvent>,
        _cancel: watch::Sender<bool>,
    }

    impl Harness {
        fn new(interactive: bool) -> Self {
            let prompts = ChatPrompts::new(interactive);
            let (input, frames) = mpsc::unbounded_channel();
            let (event_tx, events) = mpsc::unbounded_channel();
            let (cancel_tx, cancel) = watch::channel(false);
            Self {
                dialogue: Dialogue::new(&prompts, TestSink(event_tx), cancel, input, "--help"),
                prompts,
                frames,
                events,
                _cancel: cancel_tx,
            }
        }

        /// An interactive dialogue whose user message has been sent.
        async fn started() -> Self {
            let mut harness = Self::new(true);
            assert_eq!(harness.frame()["request"]["subtype"], "initialize");
            harness
                .line(json!({ "type": "control_response", "response": {
                    "subtype": "success", "request_id": INITIALIZE_ID, "response": {},
                } }))
                .await;
            assert_eq!(harness.frame()["message"]["content"], "--help");
            harness
        }

        async fn line(&mut self, line: Value) {
            assert_eq!(self.dialogue.on_line(line.to_string()).await, Ok(true));
        }

        fn frame(&mut self) -> Value {
            serde_json::from_str(&self.frames.try_recv().expect("no frame sent")).unwrap()
        }

        /// Poll the open prompts once, which shows them.
        fn show(&mut self) -> ChatPrompt {
            use futures_util::FutureExt;
            assert!(self.dialogue.asking.next().now_or_never().is_none());
            match self.events.try_recv() {
                Ok(ChatEvent::Prompt(prompt)) => prompt,
                other => panic!("no prompt shown: {other:?}"),
            }
        }
    }

    fn bash_request() -> Value {
        json!({
            "subtype": "can_use_tool",
            "tool_name": "Bash",
            "display_name": "Bash",
            "input": { "command": "npm test", "description": "Run the tests" },
            "description": "Run the tests",
            "decision_reason": "\u{1b}[1mneeds approval\u{1b}[0m",
            "permission_suggestions": [{
                "type": "addRules",
                "rules": [{ "toolName": "Bash", "ruleContent": "npm test" }],
                "behavior": "allow",
                "destination": "localSettings",
            }],
        })
    }

    fn question_request() -> Value {
        json!({
            "subtype": "can_use_tool",
            "tool_name": "AskUserQuestion",
            "input": { "questions": [
                {
                    "question": "Which color?",
                    "header": "Color",
                    "options": [{ "label": "Red", "description": "Warm" }],
                    "multiSelect": false,
                },
                {
                    "question": "Which fruits?",
                    "header": "Fruits",
                    "options": [
                        { "label": "Apple", "description": "" },
                        { "label": "Plum", "description": "" },
                    ],
                    "multiSelect": true,
                },
            ] },
        })
    }

    fn pick(id: &str) -> PromptAnswer {
        PromptAnswer::Option { option_id: id.to_string() }
    }

    fn option_ids(prompt: &ChatPrompt) -> Vec<&str> {
        match &prompt.body {
            PromptBody::Approval { options } => {
                options.iter().map(|option| option.id.as_str()).collect()
            }
            PromptBody::Questions { .. } => panic!("not an approval"),
        }
    }

    #[test]
    fn args_follow_the_mode_and_never_carry_the_prompt() {
        let args = |mode, interactive| {
            claude_args("claude-x-latest", mode, interactive, Some(SESSION)).unwrap()
        };
        let has = |args: &[String], arg: &str| args.iter().any(|a| a == arg);

        let ask = args(PermissionMode::Ask, true);
        assert_eq!(ask[..2], [format!("--resume={SESSION}"), "-p".to_string()]);
        assert!(has(&ask, "--model=claude-x"));
        assert!(has(&ask, "--input-format"));
        assert!(has(&ask, "--permission-prompt-tool"));
        assert!(has(&ask, "--permission-mode=default"));
        assert!(!has(&ask, "--dangerously-skip-permissions"));

        let silent = args(PermissionMode::Ask, false);
        assert!(!has(&silent, "--permission-prompt-tool"));
        assert!(!silent.iter().any(|arg| arg.starts_with("--permission-mode")));

        assert!(has(&args(PermissionMode::AcceptEdits, true), "--permission-mode=acceptEdits"));
        assert!(has(&args(PermissionMode::Full, true), "--dangerously-skip-permissions"));
    }

    #[test]
    fn client_values_cannot_become_options() {
        let args = |model: &str, id: Option<&str>| claude_args(model, PermissionMode::Ask, true, id);
        for id in [
            "",
            "abc",
            "--dangerously-skip-permissions",
            "{0198c0de-1234-7abc-8def-0123456789ab}",
            "0198c0de12347abc8def0123456789ab",
            "0198c0de-1234-7abc-8def-0123456789ab --debug",
        ] {
            assert!(args("", Some(id)).is_err(), "{id}");
        }
        assert!(args("--mcp-config=x", None).is_err());
        assert!(args("a\nb", None).is_err());
        assert!(args("vendor/claude-x[1m]", None).is_ok());
    }

    #[test]
    fn an_approval_shows_the_command_and_what_always_covers() {
        let prompt = permission_prompt(&bash_request());
        assert_eq!(prompt.tool_name, "Bash");
        assert_eq!(prompt.title, "Run the tests");
        assert_eq!(prompt.detail, "npm test");
        assert_eq!(prompt.reason, "needs approval");
        assert_eq!(option_ids(&prompt), [ALLOW, ALLOW_ALWAYS, REJECT]);
        let PromptBody::Approval { options } = &prompt.body else { unreachable!() };
        assert_eq!(options[1].label, "始终允许：Bash(npm test)（写入项目设置）");

        // Without suggestions, or when the CLI forbids it, there is no "always".
        let mut request = bash_request();
        request["suppress_always_allow_rule"] = json!(true);
        assert_eq!(option_ids(&permission_prompt(&request)), [ALLOW, REJECT]);
        request["suppress_always_allow_rule"] = json!(false);
        request["permission_suggestions"] = json!([]);
        assert_eq!(option_ids(&permission_prompt(&request)), [ALLOW, REJECT]);
    }

    #[test]
    fn details_are_readable_and_capped() {
        let edit = json!({ "file_path": "a.txt", "old_string": "one\ntwo", "new_string": "three" });
        assert_eq!(tool_detail("Edit", &edit), "a.txt\n\n-one\n-two\n+three");
        let write = json!({ "file_path": "a.txt", "content": "hi" });
        assert_eq!(tool_detail("Write", &write), "a.txt\n\nhi");
        assert_eq!(tool_detail("ExitPlanMode", &json!({ "plan": "# Plan" })), "# Plan");
        assert_eq!(tool_detail("mcp__x__y", &json!({ "a": 1 })), "{\n  \"a\": 1\n}");

        let capped = cap_detail(format!("{}尾", "长".repeat(MAX_DETAIL_CHARS)));
        assert!(capped.contains("省略 1 个字符"));
        assert!(capped.ends_with('尾'));
    }

    #[test]
    fn answers_become_permission_results() {
        let request = bash_request();
        let allow = permission_response(&request, &pick(ALLOW));
        assert_eq!(allow, json!({ "behavior": "allow", "updatedInput": request["input"] }));
        let always = permission_response(&request, &pick(ALLOW_ALWAYS));
        assert_eq!(always["behavior"], "allow");
        assert_eq!(always["updatedPermissions"], request["permission_suggestions"]);
        for answer in [pick(REJECT), PromptAnswer::Dismissed] {
            let denied = permission_response(&request, &answer);
            assert_eq!(denied["behavior"], "deny");
            assert!(denied["message"].as_str().is_some_and(|message| !message.is_empty()));
        }
    }

    #[test]
    fn questions_are_answered_by_their_text() {
        let request = question_request();
        let prompt = permission_prompt(&request);
        let PromptBody::Questions { questions } = &prompt.body else {
            panic!("not questions");
        };
        assert_eq!(questions[0].choices[0].label, "Red");
        assert!(!questions[0].multi_select && questions[1].multi_select);

        let answers = HashMap::from([
            (questions[0].id.clone(), vec!["青色".to_string()]),
            (questions[1].id.clone(), vec!["Apple".to_string(), "Plum".to_string()]),
        ]);
        let response = permission_response(&request, &PromptAnswer::Answers { answers });
        assert_eq!(response["behavior"], "allow");
        assert_eq!(response["updatedInput"]["questions"], request["input"]["questions"]);
        assert_eq!(
            response["updatedInput"]["answers"],
            json!({ "Which color?": "青色", "Which fruits?": "Apple, Plum" })
        );

        let nothing = PromptAnswer::Answers { answers: HashMap::new() };
        assert_eq!(permission_response(&request, &nothing)["behavior"], "deny");
        assert_eq!(permission_response(&request, &PromptAnswer::Dismissed)["behavior"], "deny");
    }

    #[tokio::test]
    async fn an_approval_round_trip_stays_off_the_stream() {
        let mut harness = Harness::started().await;
        let request = bash_request();
        harness
            .line(json!({ "type": "control_request", "request_id": "r1", "request": request }))
            .await;
        let prompt = harness.show();
        harness.prompts.answer(&prompt.id, pick(ALLOW)).unwrap();
        let (id, answer) = harness.dialogue.asking.next().await.unwrap();
        harness.dialogue.on_answer(&id, &answer);
        let frame = harness.frame();
        assert_eq!(frame["type"], "control_response");
        assert_eq!(frame["response"]["request_id"], "r1");
        assert_eq!(frame["response"]["response"]["behavior"], "allow");
        assert_eq!(harness.events.try_recv().ok(), Some(ChatEvent::PromptResolved(prompt.id)));
        assert!(harness.events.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_withdrawn_request_closes_its_prompt_unanswered() {
        let mut harness = Harness::started().await;
        let request = bash_request();
        harness
            .line(json!({ "type": "control_request", "request_id": "r1", "request": request }))
            .await;
        let prompt = harness.show();
        harness.line(json!({ "type": "control_cancel_request", "request_id": "r1" })).await;
        let (id, answer) = harness.dialogue.asking.next().await.unwrap();
        assert_eq!(answer, PromptAnswer::Dismissed);
        harness.dialogue.on_answer(&id, &answer);
        assert!(harness.frames.try_recv().is_err());
        assert_eq!(harness.events.try_recv().ok(), Some(ChatEvent::PromptResolved(prompt.id)));
    }

    #[tokio::test]
    async fn an_unknown_control_request_is_refused() {
        let mut harness = Harness::started().await;
        harness
            .line(json!({
                "type": "control_request",
                "request_id": "r9",
                "request": { "subtype": "something_new" },
            }))
            .await;
        let frame = harness.frame();
        assert_eq!(frame["response"]["subtype"], "error");
        assert_eq!(frame["response"]["request_id"], "r9");
        assert!(harness.events.try_recv().is_err());
    }

    #[tokio::test]
    async fn stdin_closes_after_the_result_once_background_work_is_done() {
        let mut harness = Harness::started().await;
        let tasks = |tasks: Value| {
            json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": tasks })
        };
        let result = json!({ "type": "result", "is_error": false });
        harness.line(tasks(json!([{ "task_type": "local_agent" }]))).await;
        harness.line(result.clone()).await;
        assert!(harness.dialogue.input.is_some());
        assert!(harness.dialogue.deadline().is_none());
        harness.line(tasks(json!([]))).await;
        assert!(harness.dialogue.deadline().is_some());
        harness.line(json!({ "type": "system", "subtype": "init" })).await;
        assert!(harness.dialogue.deadline().is_none());
        harness.line(result).await;
        assert!(harness.dialogue.input.is_none());
        assert!(harness.dialogue.succeeded);
        assert!(matches!(harness.dialogue.phase, Phase::Closing(_)));
    }

    #[tokio::test]
    async fn without_a_client_to_ask_stdin_closes_at_once() {
        let mut harness = Harness::new(false);
        assert_eq!(harness.frame()["type"], "user");
        assert!(harness.dialogue.input.is_none());
        assert!(harness.dialogue.deadline().is_none());
    }

    #[tokio::test]
    async fn a_refused_initialize_ends_the_turn() {
        let mut harness = Harness::new(true);
        let line = json!({ "type": "control_response", "response": {
            "subtype": "error", "request_id": INITIALIZE_ID, "error": "nope",
        } });
        let outcome = harness.dialogue.on_line(line.to_string()).await;
        assert!(outcome.is_err_and(|message| message.contains("nope")));
    }
}
