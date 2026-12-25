//! Gemini CLI local sessions.
//!
//! Gemini CLI keeps one directory per project under `~/.gemini/tmp/<name>/`
//! (older releases used the SHA-256 of the project root as `<name>`). The
//! project root is recorded in `<name>/.project_root` (newer releases) or in
//! `~/.gemini/projects.json` (`{ "projects": { "<root>": "<name>" } }`).
//!
//! Chats live in `<name>/chats/`:
//! - `session-*.jsonl` (current): first line is the conversation header
//!   (`sessionId`, `projectHash`, `startTime`, `kind`), then one message record
//!   per line; `{"$set": {...}}` rows update header fields, and a record that
//!   repeats an earlier `id` replaces it (tool calls finishing later).
//! - `session-*.json` (legacy): one ConversationRecord with a `messages` array.
//!
//! Message records: `type` is `user` | `gemini` | `info` | `warning` | `error`;
//! `content` is a string or a list of Gemini `Part`s; `gemini` rows may carry
//! `thoughts`, `toolCalls`, `tokens` and `model`.

use std::collections::HashMap;
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde_json::{Map, Value};

use crate::models::message::{
    DisplayContentBlock, DisplayMessage, NavigationMessage, PaginatedMessages, RangeMessages,
};
use crate::models::project::ProjectEntry;
use crate::models::session::SessionIndexEntry;
use crate::state::FileSignature;

use super::common::{
    cached_page, cached_range, first_user_prompt, group_projects, invalid_only, navigation_from,
    recycle_project_group, status_for, text_message_count, truncate_chars, ProjectLabel,
    SnapshotCache,
};

pub const SOURCE: &str = "gemini";
const CHATS_DIR: &str = "chats";
const MAX_TOOL_ARGS: usize = 20_000;
const MAX_TOOL_OUTPUT: usize = 50_000;

pub struct SessionMeta {
    pub id: String,
    /// The `~/.gemini/tmp/<name>` directory name.
    pub project_id: String,
}

// ── Locations ──

/// `~/.gemini` (or `$GEMINI_CLI_HOME/.gemini`), shared with Antigravity. An
/// empty variable counts as unset.
pub(crate) fn gemini_home() -> Option<PathBuf> {
    std::env::var_os("GEMINI_CLI_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .map(|home| home.join(".gemini"))
}

/// `~/.gemini/tmp`, the root watched for Gemini CLI session changes.
pub fn get_sessions_dir() -> Option<PathBuf> {
    gemini_home().map(|home| home.join("tmp"))
}

pub(crate) fn is_session_file_name(name: &str) -> bool {
    name.starts_with("session-") && (name.ends_with(".jsonl") || name.ends_with(".json"))
}

/// Every chat file under `~/.gemini/tmp/*/chats/`. A legacy `.json` that a
/// resume migrated to a same-named `.jsonl` is skipped so it is not counted
/// twice.
pub(crate) fn session_files() -> Vec<PathBuf> {
    let Some(root) = get_sessions_dir() else {
        return Vec::new();
    };
    let Ok(projects) = fs::read_dir(root) else {
        return Vec::new();
    };
    projects
        .flatten()
        .filter_map(|project| fs::read_dir(project.path().join(CHATS_DIR)).ok())
        .flat_map(|chats| chats.flatten().map(|entry| entry.path()))
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(is_session_file_name)
                && !(path.extension().is_some_and(|ext| ext == "json")
                    && path.with_extension("jsonl").is_file())
        })
        .collect()
}

/// `path` and the legacy `.json` that [`session_files`] hides behind it.
pub(crate) fn session_copies(path: &Path) -> Vec<PathBuf> {
    let mut files = vec![path.to_path_buf()];
    if path.extension().is_some_and(|ext| ext == "jsonl") {
        files.extend(Some(path.with_extension("json")).filter(|legacy| legacy.is_file()));
    }
    files
}

fn project_id_of(path: &Path) -> Option<String> {
    let chats = path.parent()?;
    if chats.file_name()?.to_str()? != CHATS_DIR {
        return None;
    }
    Some(chats.parent()?.file_name()?.to_str()?.to_string())
}

/// `<root>` → `<name>` from `~/.gemini/projects.json`, inverted.
fn project_registry() -> HashMap<String, String> {
    let Some(path) = gemini_home().map(|home| home.join("projects.json")) else {
        return HashMap::new();
    };
    let Ok(content) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&content) else {
        return HashMap::new();
    };
    value
        .get("projects")
        .and_then(Value::as_object)
        .map(|projects| {
            projects
                .iter()
                .filter_map(|(root, name)| Some((name.as_str()?.to_string(), root.clone())))
                .collect()
        })
        .unwrap_or_default()
}

fn read_project_root_file(dir: &Path) -> Option<String> {
    let root = fs::read_to_string(dir.join(".project_root")).ok()?;
    let root = root.trim();
    (!root.is_empty()).then(|| root.to_string())
}

/// The real project directory for `~/.gemini/tmp/<project_id>`, if known.
fn project_root(project_id: &str, registry: &HashMap<String, String>) -> Option<String> {
    let home = gemini_home()?;
    read_project_root_file(&home.join("tmp").join(project_id))
        .or_else(|| read_project_root_file(&home.join("history").join(project_id)))
        .or_else(|| registry.get(project_id).cloned())
}

// ── Parsing ──

/// Text of a Gemini `PartListUnion` (string, Part, or list of either).
fn parts_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(parts_text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(part) => part
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

/// Text of a tool result: `functionResponse.response.{output,error}` parts,
/// plain text parts, or the whole value pretty-printed.
fn tool_result_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(tool_result_text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(part) => {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                return text.to_string();
            }
            if let Some(response) = part
                .get("functionResponse")
                .and_then(|function| function.get("response"))
            {
                for key in ["output", "error", "content"] {
                    if let Some(text) = response.get(key).and_then(Value::as_str) {
                        return text.to_string();
                    }
                }
                return serde_json::to_string_pretty(response).unwrap_or_default();
            }
            serde_json::to_string_pretty(value).unwrap_or_default()
        }
        other => other.to_string(),
    }
}

/// Gemini CLI injects workspace context as the first user record.
fn is_injected_context(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("<session_context>")
        || trimmed.starts_with("This is the Gemini CLI. We are setting up the context")
}

struct ParsedSession {
    header: Map<String, Value>,
    /// The conversation as it stands, after rewinds and checkpoints.
    records: Vec<Value>,
    /// Every reply with token usage that ever appeared, latest version per
    /// message id. A rewind drops a reply from the conversation, but it has
    /// been paid for already.
    billed: Vec<Value>,
}

/// Keep `record` in `billed` when it carries usage. Records without an id
/// (possible in old files) are identified by their content, so a checkpoint
/// repeating them does not bill them twice.
fn push_billed(billed: &mut Vec<Value>, index_by_key: &mut HashMap<String, usize>, record: &Value) {
    if record.get("type").and_then(Value::as_str) != Some("gemini")
        || !record.get("tokens").is_some_and(Value::is_object)
    {
        return;
    }
    let key = string_field(record, "id").unwrap_or_else(|| record.to_string());
    match index_by_key.get(&key) {
        Some(&index) => billed[index] = record.clone(),
        None => {
            index_by_key.insert(key, billed.len());
            billed.push(record.clone());
        }
    }
}

fn push_record(records: &mut Vec<Value>, index_by_id: &mut HashMap<String, usize>, record: Value) {
    let id = record.get("id").and_then(Value::as_str).map(ToString::to_string);
    match id.as_ref().and_then(|id| index_by_id.get(id)) {
        Some(&index) => records[index] = record,
        None => {
            if let Some(id) = id {
                index_by_id.insert(id, records.len());
            }
            records.push(record);
        }
    }
}

fn parse_session_file(path: &Path) -> Result<ParsedSession, String> {
    let mut billed = Vec::new();
    let mut billed_index: HashMap<String, usize> = HashMap::new();
    let is_legacy = path.extension().and_then(|ext| ext.to_str()) == Some("json");
    if is_legacy {
        let content =
            fs::read_to_string(path).map_err(|e| format!("Failed to open Gemini session: {e}"))?;
        let Value::Object(mut header) = serde_json::from_str::<Value>(&content)
            .map_err(|e| format!("Gemini 会话文件损坏：{e}"))?
        else {
            return Err("Gemini 会话文件格式无效".to_string());
        };
        let messages = header.remove("messages");
        let mut records = Vec::new();
        let mut index_by_id = HashMap::new();
        if let Some(Value::Array(messages)) = messages {
            for record in messages {
                push_billed(&mut billed, &mut billed_index, &record);
                push_record(&mut records, &mut index_by_id, record);
            }
        }
        return Ok(ParsedSession { header, records, billed });
    }

    let file = fs::File::open(path).map_err(|e| format!("Failed to open Gemini session: {e}"))?;
    let mut header = Map::new();
    let mut records = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    super::common::for_each_utf8_line(BufReader::new(file), |_, line| {
        let Ok(Value::Object(row)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let Some(Value::Object(set)) = row.get("$set") {
            let mut set = set.clone();
            // A `$set` carrying `messages` is a checkpoint of the whole log.
            if let Some(messages) = set.remove("messages") {
                records.clear();
                index_by_id.clear();
                for record in messages.as_array().into_iter().flatten() {
                    push_billed(&mut billed, &mut billed_index, record);
                    push_record(&mut records, &mut index_by_id, record.clone());
                }
            }
            header.extend(set);
            return;
        }
        if let Some(target) = row.get("$rewindTo").and_then(Value::as_str) {
            // Drop the target and everything after it (all of it if unknown).
            let index = index_by_id.get(target).copied().unwrap_or(0);
            records.truncate(index);
            index_by_id.retain(|_, position| *position < index);
            return;
        }
        if row.contains_key("type") {
            let record = Value::Object(row);
            push_billed(&mut billed, &mut billed_index, &record);
            push_record(&mut records, &mut index_by_id, record);
        } else if row.contains_key("sessionId") {
            header.extend(row);
        }
    })
    .map_err(|e| format!("Failed to read Gemini session: {e}"))?;
    Ok(ParsedSession { header, records, billed })
}

fn string_field(record: &Value, key: &str) -> Option<String> {
    record
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn record_id(index: usize, record: &Value) -> String {
    string_field(record, "id").unwrap_or_else(|| crate::fork::line_message_id(index, record))
}

fn thoughts_text(record: &Value) -> Option<String> {
    let text = record
        .get("thoughts")?
        .as_array()?
        .iter()
        .filter_map(|thought| {
            let subject = thought.get("subject").and_then(Value::as_str).unwrap_or("").trim();
            let description = thought
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            match (subject.is_empty(), description.is_empty()) {
                (true, true) => None,
                (false, true) => Some(format!("**{subject}**")),
                (true, false) => Some(description.to_string()),
                (false, false) => Some(format!("**{subject}**\n{description}")),
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    (!text.is_empty()).then_some(text)
}

/// Convert one record into zero or more display messages: a `gemini` record
/// with tool calls becomes the assistant turn followed by one `tool` message
/// per call result.
fn display_messages(index: usize, record: &Value) -> Vec<DisplayMessage> {
    let Some(kind) = record.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };
    let id = record_id(index, record);
    let timestamp = string_field(record, "timestamp");
    let message = |role: &str, uuid: String, model: Option<String>, content| DisplayMessage {
        uuid: Some(uuid),
        parent_uuid: None,
        role: role.to_string(),
        timestamp: timestamp.clone(),
        model,
        content,
    };

    match kind {
        "user" => {
            let text = record
                .get("displayContent")
                .map(parts_text)
                .filter(|text| !text.trim().is_empty())
                .or_else(|| record.get("content").map(parts_text))
                .unwrap_or_default();
            if text.trim().is_empty() || is_injected_context(&text) {
                return Vec::new();
            }
            vec![message("user", id, None, vec![DisplayContentBlock::Text { text }])]
        }
        "gemini" => {
            let model = string_field(record, "model");
            let mut content = Vec::new();
            if let Some(text) = thoughts_text(record) {
                content.push(DisplayContentBlock::Reasoning { text });
            }
            let text = record.get("content").map(parts_text).unwrap_or_default();
            if !text.trim().is_empty() {
                content.push(DisplayContentBlock::Text { text });
            }
            let mut outputs = Vec::new();
            for (call_index, call) in record
                .get("toolCalls")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let call_id = string_field(call, "id").unwrap_or_else(|| format!("{id}-{call_index}"));
                let name = string_field(call, "name")
                    .or_else(|| string_field(call, "displayName"))
                    .unwrap_or_else(|| "tool".to_string());
                let arguments = call
                    .get("args")
                    .map(|args| serde_json::to_string_pretty(args).unwrap_or_default())
                    .unwrap_or_default();
                content.push(DisplayContentBlock::FunctionCall {
                    name,
                    arguments: truncate_chars(&arguments, MAX_TOOL_ARGS),
                    call_id: call_id.clone(),
                });

                let mut output = call
                    .get("result")
                    .map(tool_result_text)
                    .filter(|text| !text.trim().is_empty())
                    .or_else(|| {
                        call.get("resultDisplay")
                            .filter(|display| !display.is_null())
                            .map(|display| match display.as_str() {
                                Some(text) => text.to_string(),
                                None => serde_json::to_string_pretty(display).unwrap_or_default(),
                            })
                    })
                    .unwrap_or_default();
                let status = call.get("status").and_then(Value::as_str).unwrap_or("");
                if matches!(status, "error" | "cancelled") {
                    output = format!("[{status}] {output}");
                }
                if !output.trim().is_empty() {
                    outputs.push(message(
                        "tool",
                        format!("{id}-tool-{call_index}"),
                        None,
                        vec![DisplayContentBlock::FunctionCallOutput {
                            call_id,
                            output: truncate_chars(&output, MAX_TOOL_OUTPUT),
                        }],
                    ));
                }
            }
            if content.is_empty() {
                return outputs;
            }
            let mut messages = vec![message("assistant", id, model, content)];
            messages.extend(outputs);
            messages
        }
        "error" | "warning" => {
            let text = record.get("content").map(parts_text).unwrap_or_default();
            if text.trim().is_empty() {
                return Vec::new();
            }
            let label = if kind == "error" { "错误" } else { "警告" };
            vec![message(
                "assistant",
                id,
                None,
                vec![DisplayContentBlock::Text {
                    text: format!("⚠️ {label}：{text}"),
                }],
            )]
        }
        _ => Vec::new(),
    }
}

fn messages_from_records(records: &[Value]) -> Vec<DisplayMessage> {
    records
        .iter()
        .enumerate()
        .flat_map(|(index, record)| display_messages(index, record))
        .collect()
}

pub fn parse_all_messages(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    Ok(messages_from_records(&parse_session_file(path)?.records))
}

pub(crate) fn parse_navigation_messages(path: &Path) -> Result<Vec<NavigationMessage>, String> {
    navigation_from(parse_all_messages(path))
}

/// Billing streams of every model reply (one per record id), including replies
/// a rewind removed from the conversation. Gemini reports
/// `input` = promptTokenCount *including* `cached`, and bills `thoughts` at the
/// output rate; `tool` (toolUsePromptTokenCount) is billed as prompt input.
/// `total` = input + output + thoughts + tool.
pub(crate) fn transcript_usage(
    path: &Path,
) -> Result<Vec<crate::transcript_stats::TranscriptUsage>, String> {
    use crate::models::pricing::TokenCounts;

    let parsed = parse_session_file(path)?;
    let number = |tokens: &Value, key: &str| tokens.get(key).and_then(Value::as_u64).unwrap_or(0);
    // The message a request links to; rewound replies are no longer shown.
    let shown_ids: HashMap<String, String> = parsed
        .records
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let key = string_field(record, "id").unwrap_or_else(|| record.to_string());
            (key, record_id(index, record))
        })
        .collect();
    Ok(parsed
        .billed
        .iter()
        .filter_map(|record| {
            let usage = record.get("tokens")?;
            let input = number(usage, "input");
            let cached = number(usage, "cached").min(input);
            let tokens = TokenCounts {
                input: input - cached + number(usage, "tool"),
                cache_read: cached,
                cache_write_5m: 0,
                cache_write_1h: 0,
                output: number(usage, "output") + number(usage, "thoughts"),
            };
            (tokens.prompt_tokens() + tokens.output > 0).then(|| {
                crate::transcript_stats::TranscriptUsage {
                    message_uuid: string_field(record, "id")
                        .or_else(|| Some(record.to_string()))
                        .and_then(|key| shown_ids.get(&key).cloned()),
                    timestamp: string_field(record, "timestamp").unwrap_or_default(),
                    model: string_field(record, "model").unwrap_or_else(|| "unknown".to_string()),
                    tokens,
                    ..Default::default()
                }
            })
        })
        .collect())
}

/// Every session in the snapshot, each billed from its own chat file.
pub(crate) fn usage_sessions() -> Vec<crate::transcript_stats::SessionRef> {
    load_all_sessions()
        .into_iter()
        .filter_map(|entry| {
            Some(crate::transcript_stats::SessionRef {
                project_id: project_id_of(Path::new(&entry.file_path))?,
                session_id: entry.session_id,
                usage_paths: vec![PathBuf::from(&entry.file_path)],
                file_path: entry.file_path,
            })
        })
        .collect()
}

pub(crate) fn usage_session_for_file(path: &Path) -> Option<crate::transcript_stats::SessionRef> {
    let meta = extract_session_meta(path)?;
    Some(crate::transcript_stats::SessionRef {
        project_id: meta.project_id,
        session_id: meta.id,
        file_path: path.to_string_lossy().into_owned(),
        usage_paths: vec![path.to_path_buf()],
    })
}

pub fn extract_session_meta(path: &Path) -> Option<SessionMeta> {
    let project_id = project_id_of(path)?;
    let parsed = parse_session_file(path).ok()?;
    let id = parsed
        .header
        .get("sessionId")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .or_else(|| path.file_stem()?.to_str().map(ToString::to_string))?;
    Some(SessionMeta { id, project_id })
}

fn session_entry(path: &Path, roots: &HashMap<String, Option<String>>) -> Option<SessionIndexEntry> {
    let project_id = project_id_of(path)?;
    let parsed = parse_session_file(path).ok()?;
    let messages = messages_from_records(&parsed.records);
    let message_count = text_message_count(&messages);
    let header_str = |key: &str| {
        parsed
            .header
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
    };
    let session_id = header_str("sessionId")
        .or_else(|| path.file_stem()?.to_str().map(ToString::to_string))?;
    let modified = header_str("lastUpdated")
        .or_else(|| messages.iter().rev().find_map(|message| message.timestamp.clone()));
    let cwd = roots.get(&project_id).cloned().flatten();
    let model = parsed
        .records
        .iter()
        .rev()
        .find_map(|record| string_field(record, "model"));

    Some(SessionIndexEntry {
        source: SOURCE.to_string(),
        session_id,
        file_path: path.to_string_lossy().into_owned(),
        first_prompt: first_user_prompt(&messages),
        thread_name: header_str("summary"),
        message_count,
        created: header_str("startTime"),
        modified,
        git_branch: None,
        project_path: cwd.clone(),
        is_sidechain: header_str("kind").map(|kind| kind != "main"),
        cwd,
        model_provider: model,
        cli_version: None,
        alias: None,
        tags: None,
        status: status_for(message_count),
        ..Default::default()
    })
}

// ── Session snapshot (in-memory, revalidated by file signature) ──

/// Chat file → its entry (`None` caches an unreadable file too).
type SessionSnapshot = SnapshotCache<FileSignature, Option<SessionIndexEntry>>;

fn sessions_cache() -> &'static Mutex<SessionSnapshot> {
    static CACHE: OnceLock<Mutex<SessionSnapshot>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(SessionSnapshot::default()))
}

pub(crate) fn load_all_sessions() -> Vec<SessionIndexEntry> {
    let files = session_files();
    let registry = project_registry();
    let roots: HashMap<String, Option<String>> = files
        .iter()
        .filter_map(|path| project_id_of(path))
        .map(|id| {
            let root = project_root(&id, &registry);
            (id, root)
        })
        .collect();

    let mut cache = sessions_cache().lock();
    cache.reconcile(1, files, FileSignature::of, |path| Some(session_entry(path, &roots)));
    cache.values().flatten().cloned().collect()
}

fn projects_from_sessions(sessions: Vec<SessionIndexEntry>) -> Vec<ProjectEntry> {
    group_projects(
        SOURCE,
        sessions,
        |entry| project_id_of(Path::new(&entry.file_path)),
        |id, sessions| match sessions.iter().find_map(|session| session.cwd.as_deref()) {
            Some(root) => ProjectLabel::directory(root),
            None => ProjectLabel::virtual_bucket(id, id),
        },
    )
}

pub fn get_projects() -> Result<Vec<ProjectEntry>, String> {
    Ok(projects_from_sessions(load_all_sessions()))
}

pub fn refresh_projects_cache() -> Result<Vec<ProjectEntry>, String> {
    get_projects()
}

pub fn rebuild_projects_cache() -> Result<Vec<ProjectEntry>, String> {
    invalidate_sessions_cache();
    get_projects()
}

pub fn invalidate_sessions_cache() {
    *sessions_cache().lock() = SessionSnapshot::default();
    crate::navigation::clear_cache();
}

/// The snapshot revalidates every file by mtime on the next read, so a file
/// event only needs to drop navigation indexes and the touched entries.
pub fn invalidate_paths(paths: &[PathBuf]) {
    let mut cache = sessions_cache().lock();
    for path in paths {
        crate::navigation::clear_cache_for_path(path);
        cache.entries.retain(|cached, _| !Path::new(cached).starts_with(path));
    }
}

pub fn get_sessions(project_id: &str) -> Result<Vec<SessionIndexEntry>, String> {
    let mut sessions: Vec<_> = load_all_sessions()
        .into_iter()
        .filter(|entry| project_id_of(Path::new(&entry.file_path)).as_deref() == Some(project_id))
        .collect();
    sessions.sort_by(|left, right| right.modified.cmp(&left.modified));
    Ok(sessions)
}

pub fn refresh_sessions_cache(project_id: &str) -> Result<Vec<SessionIndexEntry>, String> {
    get_sessions(project_id)
}

pub fn get_invalid_sessions(project_id: &str) -> Result<Vec<SessionIndexEntry>, String> {
    Ok(invalid_only(get_sessions(project_id)?))
}

pub fn delete_project(project_id: &str) -> Result<super::claude::DeleteResult, String> {
    if project_id.is_empty() || project_id.contains(['/', '\\']) || project_id == ".." {
        return Err("Invalid project id".to_string());
    }
    let sessions = get_sessions(project_id)?;
    let project_name = projects_from_sessions(sessions.clone())
        .into_iter()
        .next()
        .map(|project| project.short_name)
        .unwrap_or_else(|| project_id.to_string());
    let sessions = sessions
        .into_iter()
        .map(|session| (session_copies(Path::new(&session.file_path)), session.session_id))
        .collect();
    let result = recycle_project_group(SOURCE, project_id, project_name, sessions);
    invalidate_sessions_cache();
    result
}

pub fn parse_session_messages(
    path: &Path,
    page: usize,
    page_size: usize,
    from_end: bool,
) -> Result<PaginatedMessages, String> {
    cached_page(path, page, page_size, from_end, parse_all_messages)
}

pub fn parse_messages_range(path: &Path, start: usize, end: usize) -> Result<RangeMessages, String> {
    cached_range(path, start, end, parse_all_messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_file(name: &str, content: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ai-session-viewer-gemini-{}-{unique}",
            std::process::id()
        ));
        let chats = dir.join("proj").join(CHATS_DIR);
        fs::create_dir_all(&chats).unwrap();
        let path = chats.join(name);
        fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn parses_jsonl_session_hiding_context_and_replacing_updated_records() {
        let rows = [
            serde_json::json!({"sessionId":"s1","projectHash":"h","startTime":"2026-11-29T09:44:05.943Z","kind":"main"}),
            serde_json::json!({"id":"c","timestamp":"t0","type":"user","content":[{"text":"<session_context>\nctx\n</session_context>"}]}),
            serde_json::json!({"$set":{"lastUpdated":"t1"}}),
            serde_json::json!({"id":"u","timestamp":"t1","type":"user","content":[{"text":"hi"}]}),
            serde_json::json!({"id":"g","timestamp":"t2","type":"gemini","content":"","toolCalls":[{"id":"call","name":"read_file","args":{"path":"a"},"status":"executing"}]}),
            serde_json::json!({"id":"g","timestamp":"t2","type":"gemini","content":"done","model":"gemini-x","thoughts":[{"subject":"Plan","description":"read"}],"toolCalls":[{"id":"call","name":"read_file","args":{"path":"a"},"status":"success","result":[{"functionResponse":{"id":"call","name":"read_file","response":{"output":"file body"}}}]}],"tokens":{"input":10,"output":2,"cached":4,"thoughts":3,"tool":0,"total":15}}),
        ];
        let content = rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        let path = temp_file("session-2026-11-29T09-44-s1.jsonl", &content);

        let messages = parse_all_messages(&path).unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].model.as_deref(), Some("gemini-x"));
        assert!(matches!(&messages[1].content[0], DisplayContentBlock::Reasoning { .. }));
        assert!(matches!(&messages[2].content[0], DisplayContentBlock::FunctionCallOutput { output, .. } if output == "file body"));

        let usage = transcript_usage(&path).unwrap();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].tokens.input, 6);
        assert_eq!(usage[0].tokens.cache_read, 4);
        assert_eq!(usage[0].tokens.output, 5);
        assert_eq!(usage[0].message_uuid.as_deref(), Some("g"));

        let meta = extract_session_meta(&path).unwrap();
        assert_eq!(meta.id, "s1");
        assert_eq!(meta.project_id, "proj");
        fs::remove_dir_all(path.parent().unwrap().parent().unwrap().parent().unwrap()).unwrap();
    }

    #[test]
    fn rewound_replies_leave_the_conversation_but_stay_billed() {
        let reply = |id: &str, output: u64| {
            serde_json::json!({"id":id,"timestamp":"t","type":"gemini","content":id,"model":"m","tokens":{"input":1,"output":output}})
        };
        let user = |id: &str| serde_json::json!({"id":id,"timestamp":"t","type":"user","content":id});
        let rows = [
            serde_json::json!({"sessionId":"s1","kind":"main"}),
            user("u1"),
            reply("g1", 10),
            user("u2"),
            reply("g2", 19),
            // The same reply again with its final numbers replaces the first.
            reply("g2", 20),
            serde_json::json!({"$rewindTo":"u2"}),
            user("u3"),
            reply("g3", 30),
            // A checkpoint repeating the current log bills nothing twice.
            serde_json::json!({"$set":{"messages":[user("u1"), reply("g1", 10), user("u3"), reply("g3", 30)]}}),
        ];
        let content = rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        let path = temp_file("session-rewind.jsonl", &content);

        assert_eq!(parse_all_messages(&path).unwrap().len(), 4);
        let usage = transcript_usage(&path).unwrap();
        let billed: Vec<_> = usage
            .iter()
            .map(|usage| (usage.message_uuid.as_deref(), usage.tokens.output))
            .collect();
        assert_eq!(billed, [(Some("g1"), 10), (None, 20), (Some("g3"), 30)]);
        fs::remove_dir_all(path.parent().unwrap().parent().unwrap().parent().unwrap()).unwrap();
    }

    #[test]
    fn parses_legacy_json_session() {
        let content = serde_json::json!({
            "sessionId": "legacy",
            "startTime": "t0",
            "lastUpdated": "t1",
            "messages": [
                {"id":"u","timestamp":"t0","type":"user","content":"hello"},
                {"id":"g","timestamp":"t1","type":"gemini","content":"world"},
                {"id":"e","timestamp":"t1","type":"error","content":"boom"}
            ]
        })
        .to_string();
        let path = temp_file("session-legacy.json", &content);
        let messages = parse_all_messages(&path).unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(text_message_count(&messages), 3);
        assert_eq!(extract_session_meta(&path).unwrap().id, "legacy");
        fs::remove_dir_all(path.parent().unwrap().parent().unwrap().parent().unwrap()).unwrap();
    }

    #[test]
    fn skips_invalid_utf8_lines_without_dropping_later_messages() {
        let path = temp_file("session-bad-utf8.jsonl", "");
        let mut raw = Vec::new();
        raw.extend_from_slice(b"{\"sessionId\":\"s-utf8\"}\n");
        raw.extend_from_slice(b"{\"id\":\"u1\",\"timestamp\":\"t0\",\"type\":\"user\",\"content\":\"first\"}\n");
        raw.extend_from_slice(b"\xff\xfe bad utf8 line\n");
        raw.extend_from_slice(b"{\"id\":\"g1\",\"timestamp\":\"t1\",\"type\":\"gemini\",\"content\":\"second\"}\n");
        fs::write(&path, raw).unwrap();

        let messages = parse_all_messages(&path).unwrap();
        assert_eq!(messages.len(), 2);
        assert!(matches!(
            &messages[1].content[0],
            DisplayContentBlock::Text { text } if text == "second"
        ));
        fs::remove_dir_all(path.parent().unwrap().parent().unwrap().parent().unwrap()).unwrap();
    }
}
