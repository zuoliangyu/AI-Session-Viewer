//! In-app chat turns run through the shared `codex app-server`.

use std::future::Future;

use futures_util::stream::{FuturesUnordered, StreamExt};
use serde_json::{json, Map, Value};
use tokio::sync::watch;

use crate::chat_cli::{ChatEvent, ChatSink, TurnRequest};
use crate::chat_prompt::{
    ChatPrompt, ChatPrompts, PromptAnswer, PromptBody, PromptOption, PromptOptionKind,
    PromptQuestion, QuestionChoice,
};
use crate::cli_config;
use crate::codex_app_server::{
    str_field, CodexAppServer, CodexTurn, ServerRequest, ThreadPolicy, TurnEvent,
};

/// Run a Codex turn: open (or resume) the thread, report its id and history,
/// then stream notifications until the turn ends, showing Codex's approvals
/// and questions meanwhile. Cancellation or a gone client interrupts the turn.
/// A failed turn is an `Err` carrying Codex's own message; `Ok(false)` means
/// stopped.
pub(crate) async fn run_codex_turn(
    request: TurnRequest<'_>,
    prompts: &ChatPrompts,
    sink: impl ChatSink,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool, String> {
    let credentials =
        cli_config::resolve_credentials("codex", Some(request.api_key), Some(request.base_url))?;
    let project_dir = request.project_dir;
    let server = CodexAppServer::global();
    let model = (!request.model.is_empty()).then_some(request.model);
    let policy = ThreadPolicy::new(request.permission_mode, prompts.is_interactive());
    let mut opened = server
        .open_thread(&credentials, project_dir, model, request.resume_session_id, policy)
        .await?;
    if *cancel.borrow() {
        return Ok(false);
    }
    if !sink.send(ChatEvent::SessionId(opened.thread_id.clone())).await {
        return Ok(false);
    }
    let history = std::mem::take(&mut opened.history_turns);
    if !history.is_null() && !sink.send(ChatEvent::History(history)).await {
        return Ok(false);
    }
    let Some(mut turn) = server
        .start_turn(&credentials, &opened, request.prompt, model, Some(project_dir), cancel)
        .await?
    else {
        return Ok(false);
    };
    if *cancel.borrow() {
        turn.interrupt().await?;
        return Ok(false);
    }
    // Closes the open prompts when the turn is over, for whatever reason.
    let (close, closing) = watch::channel(false);
    let mut asking = FuturesUnordered::new();
    loop {
        let event = tokio::select! {
            event = turn.next_event() => event,
            Some(_) = asking.next() => continue,
            _ = cancel.changed() => {
                stop(&mut turn, &close, &mut asking).await?;
                return Ok(false);
            }
        };
        let notification = match event {
            Ok(TurnEvent::Notification(notification)) => notification,
            Ok(TurnEvent::Request(request)) => {
                asking.push(handle_request(request, prompts, &sink, &closing));
                continue;
            }
            Err(error) => {
                let _ = stop(&mut turn, &close, &mut asking).await;
                return Err(error);
            }
        };
        let outcome = notification.turn_outcome();
        let failure = notification.failure_message();
        if outcome.is_some() {
            // Before the event that makes the client stop listening.
            dismiss_all(&close, &mut asking).await;
        }
        let delivered = sink
            .send(ChatEvent::Notification {
                method: notification.method,
                params: notification.params,
            })
            .await;
        if !delivered {
            stop(&mut turn, &close, &mut asking).await?;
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

/// Close every open prompt. Returns the requests Codex may still wait for;
/// dropping them refuses them.
async fn dismiss_all<F>(
    close: &watch::Sender<bool>,
    asking: &mut FuturesUnordered<F>,
) -> Vec<ServerRequest>
where
    F: Future<Output = Option<ServerRequest>>,
{
    close.send_replace(true);
    let mut unanswered = Vec::new();
    while let Some(request) = asking.next().await {
        unanswered.extend(request);
    }
    unanswered
}

async fn stop<F>(
    turn: &mut CodexTurn,
    close: &watch::Sender<bool>,
    asking: &mut FuturesUnordered<F>,
) -> Result<(), String>
where
    F: Future<Output = Option<ServerRequest>>,
{
    let unanswered = dismiss_all(close, asking).await;
    let stopped = turn.interrupt().await;
    // Refusing them earlier could end the turn before the interrupt, which
    // Codex then rejects. Now only those of subagents are still open.
    drop(unanswered);
    stopped
}

/// Show one request to the user and send the reply. Hands the request back
/// when the turn is closing before there is an answer.
async fn handle_request(
    mut request: ServerRequest,
    prompts: &ChatPrompts,
    sink: &impl ChatSink,
    closing: &watch::Receiver<bool>,
) -> Option<ServerRequest> {
    let shown = build_prompt(&request.method, &request.params, request.file_changes.as_ref());
    let Some((prompt, reply)) = shown else {
        let notice = request.decline();
        sink.send(ChatEvent::Notification {
            method: notice.method,
            params: notice.params,
        })
        .await;
        return None;
    };
    let prompt_id = prompt.id.clone();
    let ask = prompts.ask(prompt, sink, closing);
    tokio::pin!(ask);
    let answer = tokio::select! {
        // `ask` has to register the prompt before it can be dismissed.
        biased;
        answer = &mut ask => answer,
        () = request.withdrawn() => {
            // Fails when the user answered at the same moment.
            let _ = prompts.answer(&prompt_id, PromptAnswer::Dismissed);
            ask.await;
            return None;
        }
    };
    if answer == PromptAnswer::Dismissed {
        if *closing.borrow() {
            return Some(request);
        }
        request.decline();
        return None;
    }
    match reply.result(&answer) {
        Some(result) => request.respond(result),
        None => {
            request.decline();
            sink.send(ChatEvent::Notice(
                "回答不符合请求的格式，已按拒绝处理。".to_string(),
            ))
            .await;
        }
    }
    None
}

// ── Codex requests as prompts ──

/// How the user's answer becomes the `result` Codex expects.
enum Reply {
    /// The result of each option; the option ids are their indexes.
    Options(Vec<Value>),
    /// `item/tool/requestUserInput`.
    Answers,
    /// An MCP form.
    Form(Vec<FormField>),
}

struct FormField {
    name: String,
    kind: FieldKind,
    required: bool,
}

#[derive(Clone, Copy)]
enum FieldKind {
    Text,
    Integer,
    Number,
    Boolean,
    List,
}

const YES: &str = "是";
const NO: &str = "否";

impl Reply {
    /// `None` when the answer does not fit the request.
    fn result(&self, answer: &PromptAnswer) -> Option<Value> {
        match (self, answer) {
            (Reply::Options(results), PromptAnswer::Option { option_id }) => {
                results.get(option_id.parse::<usize>().ok()?).cloned()
            }
            (Reply::Answers, PromptAnswer::Answers { answers }) => {
                let answers: Map<String, Value> = answers
                    .iter()
                    .map(|(id, answers)| (id.clone(), json!({ "answers": answers })))
                    .collect();
                Some(json!({ "answers": answers }))
            }
            (Reply::Form(fields), PromptAnswer::Answers { answers }) => {
                let mut content = Map::new();
                for field in fields {
                    match answers.get(&field.name).filter(|values| !values.is_empty()) {
                        Some(values) => {
                            content.insert(field.name.clone(), field.kind.value(values)?);
                        }
                        None if field.required => return None,
                        None => {}
                    }
                }
                Some(json!({ "action": "accept", "content": content }))
            }
            _ => None,
        }
    }
}

impl FieldKind {
    fn value(self, answers: &[String]) -> Option<Value> {
        let first = answers.first()?;
        match self {
            Self::Text => Some(json!(first)),
            Self::Integer => first.trim().parse::<i64>().ok().map(Value::from),
            Self::Number => {
                let number = first.trim().parse::<f64>().ok()?;
                number.is_finite().then(|| json!(number))
            }
            Self::Boolean => match first.as_str() {
                YES => Some(json!(true)),
                NO => Some(json!(false)),
                _ => None,
            },
            Self::List => Some(json!(answers)),
        }
    }
}

/// The buttons of an approval, each with the result it sends.
#[derive(Default)]
struct Choices {
    options: Vec<PromptOption>,
    results: Vec<Value>,
}

impl Choices {
    fn add(&mut self, kind: PromptOptionKind, label: impl Into<String>, result: Value) {
        self.options.push(PromptOption {
            id: self.results.len().to_string(),
            label: label.into(),
            kind,
        });
        self.results.push(result);
    }

    /// The decisions Codex lists for this request, else `defaults`.
    fn from_decisions(params: &Value, defaults: Vec<Value>) -> Self {
        let decisions = params
            .get("availableDecisions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or(defaults);
        let mut choices = Self::default();
        for decision in decisions {
            if let Some((kind, label)) = describe_decision(&decision) {
                choices.add(kind, label, json!({ "decision": decision }));
            }
        }
        choices
    }

    /// `None` when there is nothing to choose.
    fn into_prompt(self) -> Option<(ChatPrompt, Reply)> {
        if self.options.is_empty() {
            return None;
        }
        let body = PromptBody::Approval {
            options: self.options,
        };
        Some((ChatPrompt::new(body), Reply::Options(self.results)))
    }
}

const FOR_SESSION: &str = "本次会话内允许";
const REFUSE_AND_STOP: &str = "拒绝并停止本轮";

/// Button for a decision of the current or the legacy approval requests; an
/// empty label leaves the wording to the UI. `None` for unknown decisions.
fn describe_decision(decision: &Value) -> Option<(PromptOptionKind, String)> {
    use PromptOptionKind::{AllowAlways, AllowOnce, RejectAlways, RejectOnce};
    if let Some(name) = decision.as_str() {
        return match name {
            "accept" | "approved" => Some((AllowOnce, String::new())),
            "acceptForSession" | "approved_for_session" => {
                Some((AllowAlways, FOR_SESSION.to_string()))
            }
            "decline" => Some((RejectOnce, String::new())),
            "cancel" | "abort" => Some((RejectOnce, REFUSE_AND_STOP.to_string())),
            _ => None,
        };
    }
    if decision.get("denied").is_some() {
        return Some((RejectOnce, String::new()));
    }
    if let Some(prefix) = decision.pointer("/acceptWithExecpolicyAmendment/execpolicy_amendment") {
        let prefix = join_command(prefix).filter(|prefix| !prefix.is_empty())?;
        return Some((AllowAlways, format!("始终允许以此开头的命令：{prefix}")));
    }
    let rule = decision.pointer("/applyNetworkPolicyAmendment/network_policy_amendment")?;
    let host = str_field(rule, "host")?;
    match str_field(rule, "action")? {
        "allow" => Some((AllowAlways, format!("始终允许访问 {host}"))),
        "deny" => Some((RejectAlways, format!("始终禁止访问 {host}"))),
        _ => None,
    }
}

/// An argument list as one line; arguments that would be ambiguous are quoted.
fn join_command(arguments: &Value) -> Option<String> {
    let arguments: Vec<String> = arguments
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(|argument| {
            let plain = !argument.is_empty()
                && !argument.contains(|c: char| c.is_whitespace() || c == '"' || c == '\'');
            if plain {
                argument.to_string()
            } else {
                json!(argument).to_string()
            }
        })
        .collect();
    Some(arguments.join(" "))
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// The prompt for a request and how to reply to it; `None` when the user
/// cannot answer it here.
fn build_prompt(
    method: &str,
    params: &Value,
    file_changes: Option<&Value>,
) -> Option<(ChatPrompt, Reply)> {
    let (mut prompt, reply) = match method {
        "item/commandExecution/requestApproval" => command_prompt(params)?,
        "item/fileChange/requestApproval" => {
            let decisions = ["accept", "acceptForSession", "decline", "cancel"];
            let defaults = decisions.map(Value::from).to_vec();
            file_change_prompt(params, file_changes, defaults)?
        }
        "execCommandApproval" => {
            let (mut prompt, reply) =
                Choices::from_decisions(params, legacy_decisions()).into_prompt()?;
            prompt.tool_name = "shell".to_string();
            prompt.title = "Codex 请求执行命令".to_string();
            prompt.detail = with_cwd(params.get("command").and_then(join_command)?, params);
            (prompt, reply)
        }
        "applyPatchApproval" => {
            file_change_prompt(params, params.get("fileChanges"), legacy_decisions())?
        }
        "item/permissions/requestApproval" => permissions_prompt(params)?,
        "item/tool/requestUserInput" => questions_prompt(params)?,
        "mcpServer/elicitation/request" => elicitation_prompt(params)?,
        _ => return None,
    };
    if let Some(reason) = str_field(params, "reason") {
        prompt.reason = reason.to_string();
    }
    Some((prompt, reply))
}

fn legacy_decisions() -> Vec<Value> {
    vec![
        json!("approved"),
        json!("approved_for_session"),
        json!({ "denied": { "rejection": "rejected by user" } }),
        json!("abort"),
    ]
}

fn with_cwd(command: String, params: &Value) -> String {
    match str_field(params, "cwd") {
        Some(cwd) => format!("{command}\n\n工作目录：{cwd}"),
        None => command,
    }
}

fn command_prompt(params: &Value) -> Option<(ChatPrompt, Reply)> {
    let mut defaults = vec![json!("accept"), json!("acceptForSession")];
    if let Some(prefix) = params
        .get("proposedExecpolicyAmendment")
        .filter(|prefix| prefix.is_array())
    {
        defaults.push(json!({
            "acceptWithExecpolicyAmendment": { "execpolicy_amendment": prefix },
        }));
    }
    defaults.extend([json!("decline"), json!("cancel")]);
    let (mut prompt, reply) = Choices::from_decisions(params, defaults).into_prompt()?;

    prompt.tool_name = "shell".to_string();
    if let Some(network) = params
        .get("networkApprovalContext")
        .filter(|network| network.is_object())
    {
        prompt.title = "Codex 请求访问网络".to_string();
        prompt.detail = format!(
            "{} {}",
            str_field(network, "protocol").unwrap_or_default(),
            str_field(network, "host")?
        );
    } else {
        prompt.title = if str_field(params, "kind") == Some("writeStdin") {
            "Codex 请求向运行中的终端输入内容"
        } else {
            "Codex 请求执行命令"
        }
        .to_string();
        prompt.detail = with_cwd(str_field(params, "command")?.to_string(), params);
    }
    if let Some(extra) = params
        .get("additionalPermissions")
        .filter(|extra| extra.is_object())
    {
        prompt.detail += &format!("\n\n额外权限：\n{}", pretty(extra));
    }
    Some((prompt, reply))
}

fn file_change_prompt(
    params: &Value,
    changes: Option<&Value>,
    defaults: Vec<Value>,
) -> Option<(ChatPrompt, Reply)> {
    let (mut prompt, reply) = Choices::from_decisions(params, defaults).into_prompt()?;
    prompt.tool_name = "fileChange".to_string();
    prompt.title = "Codex 请求修改文件".to_string();
    prompt.detail = changes
        .map(describe_changes)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "（Codex 没有提供改动内容）".to_string());
    if let Some(root) = str_field(params, "grantRoot") {
        prompt.detail += &format!("\n\n同时请求在本次会话内写入：{root}");
    }
    Some((prompt, reply))
}

/// The files and diffs of a `fileChange` item (a list), or of a legacy
/// `applyPatchApproval` (an object by path).
fn describe_changes(changes: &Value) -> String {
    let changes: Vec<(&str, &Value, &str)> = match changes {
        Value::Array(list) => list
            .iter()
            .map(|change| {
                (
                    str_field(change, "path").unwrap_or_default(),
                    change.get("kind").unwrap_or(change),
                    str_field(change, "diff").unwrap_or_default(),
                )
            })
            .collect(),
        Value::Object(by_path) => by_path
            .iter()
            .map(|(path, change)| {
                let text = str_field(change, "unified_diff")
                    .or_else(|| str_field(change, "content"))
                    .unwrap_or_default();
                (path.as_str(), change, text)
            })
            .collect(),
        _ => Vec::new(),
    };
    let described: Vec<String> = changes
        .into_iter()
        .map(|(path, kind, text)| {
            let action = match str_field(kind, "type") {
                Some("add") => "新增",
                Some("delete") => "删除",
                _ => "修改",
            };
            let moved = str_field(kind, "move_path")
                .map(|target| format!(" → {target}"))
                .unwrap_or_default();
            format!("{action} {path}{moved}\n{text}")
        })
        .collect();
    described.join("\n")
}

/// Grants exactly the requested profile; refusing grants an empty one.
fn permissions_prompt(params: &Value) -> Option<(ChatPrompt, Reply)> {
    let requested = params
        .get("permissions")
        .filter(|requested| requested.is_object())?;
    let mut choices = Choices::default();
    choices.add(
        PromptOptionKind::AllowOnce,
        "本轮内允许",
        json!({ "permissions": requested, "scope": "turn" }),
    );
    choices.add(
        PromptOptionKind::AllowAlways,
        FOR_SESSION,
        json!({ "permissions": requested, "scope": "session" }),
    );
    choices.add(
        PromptOptionKind::RejectOnce,
        "",
        json!({ "permissions": {}, "scope": "turn" }),
    );
    let (mut prompt, reply) = choices.into_prompt()?;
    prompt.title = "Codex 请求额外权限".to_string();
    prompt.detail = with_cwd(pretty(requested), params);
    Some((prompt, reply))
}

fn questions_prompt(params: &Value) -> Option<(ChatPrompt, Reply)> {
    let questions: Vec<PromptQuestion> = params
        .get("questions")?
        .as_array()?
        .iter()
        .filter_map(|question| {
            let flag = |key: &str| question.get(key).and_then(Value::as_bool) == Some(true);
            let choices: Vec<QuestionChoice> = question
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    Some(QuestionChoice {
                        label: str_field(option, "label")?.to_string(),
                        description: str_field(option, "description")
                            .unwrap_or_default()
                            .to_string(),
                    })
                })
                .collect();
            Some(PromptQuestion {
                id: str_field(question, "id")?.to_string(),
                header: str_field(question, "header").unwrap_or_default().to_string(),
                question: str_field(question, "question")?.to_string(),
                allow_other: choices.is_empty() || flag("isOther"),
                choices,
                multi_select: false,
                secret: flag("isSecret"),
            })
        })
        .collect();
    if questions.is_empty() {
        return None;
    }
    let mut prompt = ChatPrompt::new(PromptBody::Questions { questions });
    prompt.title = "Codex 向你提问".to_string();
    Some((prompt, Reply::Answers))
}

/// Codex asks for MCP tool approvals through an elicitation with an empty
/// form; `_meta` describes the call and which grants it can remember.
fn elicitation_prompt(params: &Value) -> Option<(ChatPrompt, Reply)> {
    // Other modes open a URL or need a device this client doesn't have.
    if str_field(params, "mode") != Some("form") {
        return None;
    }
    let server = str_field(params, "serverName").unwrap_or_default();
    let message = str_field(params, "message").unwrap_or_default();
    let meta = params.get("_meta").unwrap_or(&Value::Null);
    let approval = str_field(meta, "codex_approval_kind");
    let fields = params.pointer("/requestedSchema/properties")?.as_object()?;

    let (mut prompt, reply) = if fields.is_empty() {
        let is_tool_call = approval == Some("mcp_tool_call");
        // Not a plain yes or no: this client can't do what is asked.
        if (approval.is_some() && !is_tool_call)
            || meta.get("codex_requires_user_input") == Some(&Value::Bool(true))
        {
            return None;
        }
        let mut choices = Choices::default();
        let accept = json!({ "action": "accept", "content": {} });
        choices.add(PromptOptionKind::AllowOnce, "", accept);
        if is_tool_call {
            for (persist, label) in [("session", FOR_SESSION), ("always", "始终允许此工具")] {
                let offered = match meta.get("persist") {
                    Some(Value::Array(list)) => list.iter().any(|scope| scope == persist),
                    Some(scope) => scope == persist,
                    None => false,
                };
                if offered {
                    choices.add(
                        PromptOptionKind::AllowAlways,
                        label,
                        json!({ "action": "accept", "content": {}, "_meta": { "persist": persist } }),
                    );
                }
            }
        }
        let decline = json!({ "action": "decline", "content": null });
        choices.add(PromptOptionKind::RejectOnce, "", decline);
        let (mut prompt, reply) = choices.into_prompt()?;
        if let Some(tool) = str_field(meta, "tool_name") {
            prompt.tool_name = format!("mcp:{server}/{tool}");
        }
        if let Some(arguments) = meta.get("tool_params") {
            prompt.detail = pretty(arguments);
        }
        (prompt, reply)
    } else {
        // A form never stands in for an approval of Codex itself.
        if approval.is_some() {
            return None;
        }
        form_prompt(fields, params.pointer("/requestedSchema/required"))?
    };
    if prompt.tool_name.is_empty() {
        prompt.tool_name = format!("mcp:{server}");
    }
    prompt.title = message.to_string();
    Some((prompt, reply))
}

/// `None` when a field needs more than a text, a number or a choice.
fn form_prompt(
    properties: &Map<String, Value>,
    required: Option<&Value>,
) -> Option<(ChatPrompt, Reply)> {
    let mut questions = Vec::new();
    let mut fields = Vec::new();
    for (name, schema) in properties {
        let (kind, choices) = form_field(schema)?;
        let title = str_field(schema, "title").unwrap_or(name);
        questions.push(PromptQuestion {
            id: name.clone(),
            header: title.to_string(),
            question: str_field(schema, "description").unwrap_or(title).to_string(),
            allow_other: choices.is_empty(),
            choices,
            multi_select: matches!(kind, FieldKind::List),
            secret: false,
        });
        fields.push(FormField {
            name: name.clone(),
            kind,
            required: required
                .and_then(Value::as_array)
                .is_some_and(|required| required.iter().any(|field| field == name)),
        });
    }
    let prompt = ChatPrompt::new(PromptBody::Questions { questions });
    Some((prompt, Reply::Form(fields)))
}

fn form_field(schema: &Value) -> Option<(FieldKind, Vec<QuestionChoice>)> {
    match str_field(schema, "type")? {
        "string" => Some((FieldKind::Text, enum_choices(schema, "oneOf")?)),
        "integer" => Some((FieldKind::Integer, Vec::new())),
        "number" => Some((FieldKind::Number, Vec::new())),
        "boolean" => {
            let choices = [YES, NO].map(|label| QuestionChoice {
                label: label.to_string(),
                description: String::new(),
            });
            Some((FieldKind::Boolean, choices.to_vec()))
        }
        "array" => {
            let choices = enum_choices(schema.get("items")?, "anyOf")?;
            (!choices.is_empty()).then_some((FieldKind::List, choices))
        }
        _ => None,
    }
}

/// The values of an enum schema, empty for free text. The value itself is the
/// label because the label is what comes back; its title goes beside it.
fn enum_choices(schema: &Value, titled: &str) -> Option<Vec<QuestionChoice>> {
    let choice = |value: &str, title: Option<&str>| {
        (!value.is_empty()).then(|| QuestionChoice {
            label: value.to_string(),
            description: title.unwrap_or_default().to_string(),
        })
    };
    if let Some(options) = schema.get(titled) {
        return options
            .as_array()?
            .iter()
            .map(|option| choice(str_field(option, "const")?, str_field(option, "title")))
            .collect();
    }
    let Some(values) = schema.get("enum") else {
        return Some(Vec::new());
    };
    values
        .as_array()?
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let title = schema.get("enumNames").and_then(|names| names.get(index));
            choice(value.as_str()?, title.and_then(Value::as_str))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn options(prompt: &ChatPrompt) -> Vec<(PromptOptionKind, &str)> {
        let PromptBody::Approval { options } = &prompt.body else {
            panic!("not an approval");
        };
        options
            .iter()
            .map(|option| (option.kind, option.label.as_str()))
            .collect()
    }

    fn pick(reply: &Reply, index: usize) -> Value {
        reply
            .result(&PromptAnswer::Option {
                option_id: index.to_string(),
            })
            .unwrap()
    }

    fn answers(values: &[(&str, &[&str])]) -> PromptAnswer {
        let answers: HashMap<String, Vec<String>> = values
            .iter()
            .map(|(id, values)| {
                let values = values.iter().map(|value| value.to_string()).collect();
                (id.to_string(), values)
            })
            .collect();
        PromptAnswer::Answers { answers }
    }

    #[test]
    fn a_command_offers_only_the_decisions_codex_lists() {
        let amendment = json!({
            "acceptWithExecpolicyAmendment": { "execpolicy_amendment": ["git", "commit -m"] },
        });
        let (prompt, reply) = build_prompt(
            "item/commandExecution/requestApproval",
            &json!({
                "command": "git commit",
                "cwd": "/project",
                "reason": "needs to write",
                "availableDecisions": ["accept", amendment, "cancel", "somethingNew"],
            }),
            None,
        )
        .unwrap();
        assert_eq!(prompt.detail, "git commit\n\n工作目录：/project");
        assert_eq!(prompt.reason, "needs to write");
        assert_eq!(
            options(&prompt),
            [
                (PromptOptionKind::AllowOnce, ""),
                (
                    PromptOptionKind::AllowAlways,
                    "始终允许以此开头的命令：git \"commit -m\"",
                ),
                (PromptOptionKind::RejectOnce, REFUSE_AND_STOP),
            ]
        );
        assert_eq!(pick(&reply, 0), json!({ "decision": "accept" }));
        assert_eq!(pick(&reply, 1), json!({ "decision": amendment }));
        assert_eq!(pick(&reply, 2), json!({ "decision": "cancel" }));
        let unknown = PromptAnswer::Option {
            option_id: "3".to_string(),
        };
        assert!(reply.result(&unknown).is_none());
    }

    #[test]
    fn a_command_without_listed_decisions_offers_the_standard_ones() {
        let (prompt, reply) = build_prompt(
            "item/commandExecution/requestApproval",
            &json!({ "command": "ls", "proposedExecpolicyAmendment": null }),
            None,
        )
        .unwrap();
        assert_eq!(prompt.detail, "ls");
        let decisions: Vec<Value> = (0..options(&prompt).len())
            .map(|index| pick(&reply, index)["decision"].clone())
            .collect();
        assert_eq!(decisions, ["accept", "acceptForSession", "decline", "cancel"]);
    }

    #[test]
    fn a_network_request_shows_the_host_and_its_rules() {
        let rule = |action: &str| {
            json!({ "applyNetworkPolicyAmendment": {
                "network_policy_amendment": { "action": action, "host": "example.com" },
            } })
        };
        let (prompt, reply) = build_prompt(
            "item/commandExecution/requestApproval",
            &json!({
                "command": null,
                "networkApprovalContext": { "host": "example.com", "protocol": "https" },
                "availableDecisions": ["accept", rule("allow"), rule("deny")],
            }),
            None,
        )
        .unwrap();
        assert_eq!(prompt.detail, "https example.com");
        assert_eq!(options(&prompt)[2].0, PromptOptionKind::RejectAlways);
        assert_eq!(pick(&reply, 1), json!({ "decision": rule("allow") }));
    }

    #[test]
    fn a_file_change_shows_its_diff() {
        let changes = json!([
            { "path": "a.txt", "kind": { "type": "add" }, "diff": "one\n" },
            { "path": "b.txt", "kind": { "type": "update", "move_path": "c.txt" }, "diff": "@@" },
        ]);
        let (prompt, reply) = build_prompt(
            "item/fileChange/requestApproval",
            &json!({ "itemId": "i", "grantRoot": "/other", "reason": null }),
            Some(&changes),
        )
        .unwrap();
        assert_eq!(
            prompt.detail,
            "新增 a.txt\none\n\n修改 b.txt → c.txt\n@@\n\n同时请求在本次会话内写入：/other"
        );
        assert_eq!(pick(&reply, 1), json!({ "decision": "acceptForSession" }));
        assert_eq!(pick(&reply, 2), json!({ "decision": "decline" }));
    }

    #[test]
    fn legacy_approvals_use_their_own_decisions() {
        let (prompt, reply) = build_prompt(
            "execCommandApproval",
            &json!({ "command": ["ls", "-a"], "cwd": "/p" }),
            None,
        )
        .unwrap();
        assert_eq!(prompt.detail, "ls -a\n\n工作目录：/p");
        assert_eq!(pick(&reply, 0), json!({ "decision": "approved" }));
        assert!(pick(&reply, 2)["decision"]["denied"]["rejection"].is_string());

        let (prompt, reply) = build_prompt(
            "applyPatchApproval",
            &json!({ "fileChanges": { "a.txt": { "type": "delete", "content": "old" } } }),
            None,
        )
        .unwrap();
        assert_eq!(prompt.detail, "删除 a.txt\nold");
        assert_eq!(pick(&reply, 1), json!({ "decision": "approved_for_session" }));
        assert_eq!(pick(&reply, 3), json!({ "decision": "abort" }));
    }

    #[test]
    fn permissions_are_granted_as_requested_or_not_at_all() {
        let requested = json!({ "network": { "enabled": true }, "fileSystem": null });
        let (_, reply) = build_prompt(
            "item/permissions/requestApproval",
            &json!({ "cwd": "/p", "permissions": requested }),
            None,
        )
        .unwrap();
        assert_eq!(pick(&reply, 0), json!({ "permissions": requested, "scope": "turn" }));
        assert_eq!(pick(&reply, 1), json!({ "permissions": requested, "scope": "session" }));
        assert_eq!(pick(&reply, 2), json!({ "permissions": {}, "scope": "turn" }));
    }

    #[test]
    fn questions_are_answered_by_id() {
        let (prompt, reply) = build_prompt(
            "item/tool/requestUserInput",
            &json!({ "questions": [
                { "id": "color", "header": "Color", "question": "Which?", "isOther": true,
                  "options": [{ "label": "Red", "description": "warm" }] },
                { "id": "key", "header": "Key", "question": "Key?", "isSecret": true, "options": null },
            ] }),
            None,
        )
        .unwrap();
        let PromptBody::Questions { questions } = &prompt.body else {
            panic!("not questions");
        };
        assert!(questions[0].allow_other && !questions[0].secret);
        assert_eq!(questions[0].choices[0].label, "Red");
        assert!(questions[1].allow_other && questions[1].secret);
        assert_eq!(
            reply.result(&answers(&[("color", &["Red"])])),
            Some(json!({ "answers": { "color": { "answers": ["Red"] } } }))
        );
    }

    #[test]
    fn an_mcp_tool_approval_offers_the_grants_it_can_remember() {
        let request = |persist: Value| {
            json!({
                "mode": "form",
                "serverName": "notes",
                "message": "Allow it?",
                "_meta": {
                    "codex_approval_kind": "mcp_tool_call",
                    "persist": persist,
                    "tool_name": "send",
                    "tool_params": { "text": "hi" },
                },
                "requestedSchema": { "type": "object", "properties": {} },
            })
        };
        let method = "mcpServer/elicitation/request";
        let (prompt, reply) = build_prompt(method, &request(json!(["session", "always"])), None).unwrap();
        assert_eq!(prompt.tool_name, "mcp:notes/send");
        assert_eq!(prompt.title, "Allow it?");
        assert_eq!(options(&prompt).len(), 4);
        assert_eq!(pick(&reply, 0), json!({ "action": "accept", "content": {} }));
        assert_eq!(pick(&reply, 2)["_meta"], json!({ "persist": "always" }));
        assert_eq!(pick(&reply, 3)["action"], "decline");

        let (prompt, _) = build_prompt(method, &request(json!("session")), None).unwrap();
        assert_eq!(options(&prompt).len(), 3);
        let mut other = request(Value::Null);
        other["_meta"]["codex_approval_kind"] = json!("browser_auth");
        assert!(build_prompt(method, &other, None).is_none());
    }

    #[test]
    fn a_simple_mcp_form_becomes_questions() {
        let form = |properties: Value| {
            json!({
                "mode": "form",
                "serverName": "notes",
                "message": "Where?",
                "_meta": null,
                "requestedSchema": { "type": "object", "properties": properties, "required": ["place"] },
            })
        };
        let method = "mcpServer/elicitation/request";
        let simple = form(json!({
            "place": { "type": "string", "title": "Place" },
            "size": { "type": "string", "oneOf": [{ "const": "s", "title": "Small" }] },
            "loud": { "type": "boolean" },
            "count": { "type": "integer" },
            "tags": { "type": "array", "items": { "type": "string", "enum": ["a", "b"] } },
        }));
        let (_, reply) = build_prompt(method, &simple, None).unwrap();
        let filled = answers(&[
            ("place", &["Here"]),
            ("size", &["s"]),
            ("loud", &[NO]),
            ("count", &["3"]),
            ("tags", &["a", "b"]),
        ]);
        assert_eq!(
            reply.result(&filled),
            Some(json!({ "action": "accept", "content": {
                "place": "Here", "size": "s", "loud": false, "count": 3, "tags": ["a", "b"],
            } }))
        );
        assert!(reply.result(&answers(&[("place", &["Here"])])).is_some());
        assert!(reply.result(&answers(&[("count", &["3"])])).is_none());
        assert!(reply
            .result(&answers(&[("place", &["Here"]), ("count", &["many"])]))
            .is_none());

        let nested = form(json!({ "place": { "type": "object" } }));
        assert!(build_prompt(method, &nested, None).is_none());
        let url = json!({ "mode": "url", "serverName": "notes", "message": "Open", "url": "https://example.com" });
        assert!(build_prompt(method, &url, None).is_none());
    }
}
