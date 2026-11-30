//! Google Antigravity (IDE and CLI) local conversations.
//!
//! Both apps keep their data under `~/.gemini/`:
//! - IDE: `~/.gemini/antigravity/`
//! - CLI: `~/.gemini/antigravity-cli/`
//!
//! Each conversation `<id>` has a readable transcript at
//! `brain/<id>/.system_generated/logs/transcript_full.jsonl` (falling back to
//! `transcript.jsonl`): one JSON "step" per line with `step_index`, `source`
//! (`USER_EXPLICIT` | `MODEL` | `SYSTEM`), `type` (`USER_INPUT`,
//! `PLANNER_RESPONSE`, `GENERIC` tool output, `ERROR_MESSAGE`, …),
//! `created_at`, and type-specific fields (`content`, `thinking`,
//! `tool_calls`, `model`, token counts, `error`).
//!
//! The binary `conversations/<id>.db` trajectories are not parsed. Titles and
//! workspaces come from `conversation_summaries.db` (opened read-only), the
//! `annotations/<id>.pbtxt` title, and the CLI `history.jsonl` prompt log.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde_json::Value;

use crate::models::message::{
    DisplayContentBlock, DisplayMessage, NavigationMessage, PaginatedMessages, RangeMessages,
};
use crate::models::project::ProjectEntry;
use crate::models::session::SessionIndexEntry;
use crate::state::{file_modified_key, FileSignature};

use super::common::{
    cached_page, cached_range, first_user_prompt, group_projects, invalid_only, navigation_from,
    status_for, text_message_count, truncate_chars, ProjectLabel, SnapshotCache,
};

pub const SOURCE: &str = "antigravity";
/// Project id for conversations opened outside any workspace.
pub const NO_WORKSPACE_PROJECT: &str = "<antigravity-no-workspace>";
const NO_WORKSPACE_LABEL: &str = "未关联工作区";
pub(crate) const TRANSCRIPT_FILES: [&str; 2] = ["transcript_full.jsonl", "transcript.jsonl"];
const MAX_TOOL_ARGS: usize = 20_000;
const MAX_TOOL_OUTPUT: usize = 50_000;

pub struct SessionMeta {
    pub id: String,
    pub project_id: String,
}

// ── Locations ──

/// App data directories, in watch order: IDE, CLI, IDE profile, ACP agent.
fn app_roots() -> [Option<PathBuf>; 4] {
    let home = super::gemini::gemini_home();
    ["antigravity", "antigravity-cli", "antigravity-ide", "antigravity-acp"]
        .map(|name| home.as_ref().map(|home| home.join(name)))
}

/// The brain directory of every app root, the roots watched for transcript
/// changes (index-aligned with the watcher tables).
pub fn get_sessions_dirs() -> [Option<PathBuf>; 4] {
    app_roots().map(|root| root.map(|root| root.join("brain")))
}

fn transcript_in(conversation_dir: &Path) -> Option<PathBuf> {
    let logs = conversation_dir.join(".system_generated").join("logs");
    TRANSCRIPT_FILES
        .iter()
        .map(|name| logs.join(name))
        .find(|path| path.is_file())
}

/// `(app root, transcript)` for every conversation that has a transcript.
fn transcript_files() -> Vec<(PathBuf, PathBuf)> {
    let mut found: HashMap<String, (PathBuf, PathBuf, u64)> = HashMap::new();
    for root in app_roots().into_iter().flatten() {
        let Ok(entries) = fs::read_dir(root.join("brain")) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            let Some(id) = dir.file_name().and_then(|name| name.to_str()).map(str::to_string) else {
                continue;
            };
            let Some(transcript) = transcript_in(&dir) else {
                continue;
            };
            let modified = file_modified_key(&transcript).unwrap_or(0);
            // The same id in both apps should not happen; keep the newer one.
            if found.get(&id).is_none_or(|(_, _, existing)| modified > *existing) {
                found.insert(id, (root.clone(), transcript, modified));
            }
        }
    }
    found
        .into_values()
        .map(|(root, transcript, _)| (root, transcript))
        .collect()
}

/// `brain/<id>/.system_generated/logs/<file>` → `<id>`.
fn conversation_id_of(transcript: &Path) -> Option<String> {
    let logs = transcript.parent()?;
    let generated = logs.parent()?;
    Some(generated.parent()?.file_name()?.to_str()?.to_string())
}

/// Which app wrote a conversation, shown next to the session.
fn app_label(root: &Path) -> &'static str {
    match root.file_name().and_then(|name| name.to_str()) {
        Some("antigravity-cli") => "CLI",
        Some("antigravity-acp") => "ACP",
        _ => "IDE",
    }
}

/// Whether a transcript belongs to the Antigravity CLI (`agy`), the only
/// app whose conversations can be resumed from a terminal.
pub fn is_cli_transcript(transcript: &Path) -> bool {
    transcript
        .ancestors()
        .nth(5)
        .is_some_and(|root| app_label(root) == "CLI")
}

// ── Small decoders ──

fn percent_decode(text: &str) -> String {
    fn hex(byte: u8) -> Option<u8> {
        char::from(byte).to_digit(16).map(|digit| digit as u8)
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `file:///C:/Users/me/proj` → `C:\Users\me\proj`; `file:///home/me` → `/home/me`.
fn file_uri_to_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let decoded = percent_decode(rest);
    let bytes = decoded.as_bytes();
    let path = if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        decoded[1..].replace('/', "\\")
    } else {
        decoded
    };
    let trimmed = path.trim_end_matches(['/', '\\']);
    let path = if trimmed.is_empty() || trimmed.ends_with(':') { path.as_str() } else { trimmed };
    (!path.is_empty()).then(|| path.to_string())
}

/// Decode the body of a protobuf text-format string literal (C-style
/// escapes; non-ASCII text is written as octal byte escapes).
fn decode_pbtxt_string(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte != b'\\' || index + 1 >= bytes.len() {
            out.push(byte);
            index += 1;
            continue;
        }
        let next = bytes[index + 1];
        index += 2;
        match next {
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'0'..=b'7' => {
                let mut value = u32::from(next - b'0');
                let mut digits = 1;
                while digits < 3 && index < bytes.len() && (b'0'..=b'7').contains(&bytes[index]) {
                    value = value * 8 + u32::from(bytes[index] - b'0');
                    index += 1;
                    digits += 1;
                }
                out.push((value & 0xff) as u8);
            }
            b'x' => {
                let end = (index + 2).min(bytes.len());
                let hex_len = bytes[index..end]
                    .iter()
                    .take_while(|byte| byte.is_ascii_hexdigit())
                    .count();
                if hex_len == 0 {
                    out.push(b'x');
                } else {
                    let hex = std::str::from_utf8(&bytes[index..index + hex_len]).unwrap_or("0");
                    out.push(u8::from_str_radix(hex, 16).unwrap_or(0));
                    index += hex_len;
                }
            }
            other => out.push(other),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `title:"…"` from `annotations/<id>.pbtxt`.
fn annotation_title(root: &Path, id: &str) -> Option<String> {
    let content = fs::read_to_string(root.join("annotations").join(format!("{id}.pbtxt"))).ok()?;
    let rest = content.split_once("title:")?.1.trim_start();
    let body = rest.strip_prefix('"')?;
    let bytes = body.as_bytes();
    let mut end = 0;
    while end < bytes.len() {
        match bytes[end] {
            b'\\' => end += 2,
            b'"' => break,
            _ => end += 1,
        }
    }
    let title = decode_pbtxt_string(&bytes[..end.min(bytes.len())]);
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_string())
}

/// Normalise Antigravity timestamps (`2026-11-29T13:47:00Z` and SQLite's
/// `2026-11-29 09:09:35.1384788+00:00`) to RFC 3339 UTC so they sort together.
fn normalize_timestamp(value: &str) -> Option<String> {
    use chrono::{DateTime, SecondsFormat, Utc};
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let parsed = DateTime::parse_from_rfc3339(value)
        .or_else(|_| DateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S%.f%:z"))
        .ok()?;
    Some(
        parsed
            .with_timezone(&Utc)
            .to_rfc3339_opts(SecondsFormat::Millis, true),
    )
}

// ── Metadata (summaries DB, CLI history) ──

#[derive(Clone, Default)]
struct Summary {
    title: Option<String>,
    workspace: Option<String>,
    last_modified: Option<String>,
}

impl Summary {
    fn merge(&mut self, other: Summary) {
        if self.title.is_none() {
            self.title = other.title;
        }
        if self.workspace.is_none() {
            self.workspace = other.workspace;
        }
        if other.last_modified > self.last_modified {
            self.last_modified = other.last_modified;
        }
    }
}

fn read_summaries_db(path: &Path) -> HashMap<String, Summary> {
    use rusqlite::{Connection, OpenFlags};
    let Ok(connection) = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return HashMap::new();
    };
    let _ = connection.busy_timeout(std::time::Duration::from_millis(500));
    let Ok(mut statement) = connection.prepare(
        "SELECT conversation_id, title, workspace_uris, last_modified_time FROM conversation_summaries",
    ) else {
        return HashMap::new();
    };
    let Ok(rows) = statement.query_map([], |row| {
        Ok((
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
        ))
    }) else {
        return HashMap::new();
    };
    rows.flatten()
        .filter_map(|(id, title, workspaces, modified)| {
            let id = id.filter(|id| !id.is_empty())?;
            let workspace = workspaces
                .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                .and_then(|uris| uris.iter().find_map(|uri| file_uri_to_path(uri)));
            Some((
                id,
                Summary {
                    title: title.map(|title| title.trim().to_string()).filter(|title| !title.is_empty()),
                    workspace,
                    last_modified: modified.as_deref().and_then(normalize_timestamp),
                },
            ))
        })
        .collect()
}

/// `conversationId` → workspace from the CLI prompt log.
fn read_history_workspaces(path: &Path) -> HashMap<String, Summary> {
    let Ok(file) = fs::File::open(path) else {
        return HashMap::new();
    };
    let mut workspaces = HashMap::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(row) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let (Some(id), Some(workspace)) = (
            row.get("conversationId").and_then(Value::as_str),
            row.get("workspace").and_then(Value::as_str),
        ) else {
            continue;
        };
        if !workspace.is_empty() {
            workspaces.insert(
                id.to_string(),
                Summary {
                    workspace: Some(workspace.to_string()),
                    ..Summary::default()
                },
            );
        }
    }
    workspaces
}

/// Newest mtime of a file and its SQLite `-wal` companion (0 when missing).
fn metadata_key(path: &Path) -> u64 {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    file_modified_key(path)
        .unwrap_or(0)
        .max(file_modified_key(Path::new(&wal)).unwrap_or(0))
}

type MetadataCache = HashMap<PathBuf, (u64, HashMap<String, Summary>)>;

fn metadata_cache() -> &'static Mutex<MetadataCache> {
    static CACHE: OnceLock<Mutex<MetadataCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_metadata(path: PathBuf, read: fn(&Path) -> HashMap<String, Summary>) -> HashMap<String, Summary> {
    let key = metadata_key(&path);
    if key == 0 {
        return HashMap::new();
    }
    let mut cache = metadata_cache().lock();
    if let Some((cached_key, summaries)) = cache.get(&path) {
        if *cached_key == key {
            return summaries.clone();
        }
    }
    let summaries = read(&path);
    cache.insert(path, (key, summaries.clone()));
    summaries
}

/// Merged per-conversation metadata from every app root.
fn load_summaries() -> HashMap<String, Summary> {
    let mut merged: HashMap<String, Summary> = HashMap::new();
    for root in app_roots().into_iter().flatten() {
        let sources = [
            cached_metadata(root.join("conversation_summaries.db"), read_summaries_db),
            cached_metadata(root.join("history.jsonl"), read_history_workspaces),
        ];
        for summaries in sources {
            for (id, summary) in summaries {
                merged.entry(id).or_default().merge(summary);
            }
        }
    }
    merged
}

// ── Transcript parsing ──

/// Steps in `step_index` order. The export may rewrite a step as it finishes,
/// so the last line written for a step wins.
fn read_steps(path: &Path) -> Result<Vec<Value>, String> {
    let file =
        fs::File::open(path).map_err(|e| format!("Failed to open Antigravity transcript: {e}"))?;
    let mut steps: BTreeMap<u64, Value> = BTreeMap::new();
    for (position, line) in BufReader::new(file).lines().map_while(Result::ok).enumerate() {
        let Ok(step) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if !step.is_object() {
            continue;
        }
        let index = step
            .get("step_index")
            .and_then(Value::as_u64)
            .unwrap_or(position as u64);
        steps.insert(index, step);
    }
    Ok(steps.into_values().collect())
}

/// `Gemini 3.8 Flash (High)` → `gemini-3.8-flash`: the model id behind the
/// display name in a "changed setting `Model Selection`" notice.
fn model_from_settings_change(content: &str) -> Option<String> {
    let (_, rest) = content.split_once("`Model Selection` from ")?;
    let (_, target) = rest.split_once(" to ")?;
    let name = target
        .split(". ")
        .next()?
        .lines()
        .next()?
        .trim()
        .trim_end_matches('.');
    let name = name.split_once(" (").map_or(name, |(name, _)| name).trim();
    if name.is_empty() || name.eq_ignore_ascii_case("none") {
        return None;
    }
    Some(name.to_lowercase().split_whitespace().collect::<Vec<_>>().join("-"))
}

fn str_field<'a>(step: &'a Value, key: &str) -> Option<&'a str> {
    step.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
}

fn remove_block(text: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut result = text.to_string();
    while let Some(start) = result.find(&open) {
        let end = result[start..]
            .find(&close)
            .map_or(result.len(), |offset| start + offset + close.len());
        result.replace_range(start..end, "");
    }
    result
}

/// The user's own words: the `<USER_REQUEST>` body without injected metadata.
fn user_request_text(content: &str) -> String {
    if let Some((_, rest)) = content.split_once("<USER_REQUEST>") {
        let body = rest.split_once("</USER_REQUEST>").map_or(rest, |(body, _)| body);
        return body.trim().to_string();
    }
    let mut text = content.to_string();
    for tag in ["ADDITIONAL_METADATA", "USER_SETTINGS_CHANGE"] {
        text = remove_block(&text, tag);
    }
    text.trim().to_string()
}

/// Tool step output without the `Created At:` / `Completed At:` preamble.
fn tool_output_text(content: &str) -> String {
    content
        .lines()
        .skip_while(|line| line.starts_with("Created At:") || line.starts_with("Completed At:"))
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn step_messages(steps: &[Value]) -> Vec<DisplayMessage> {
    let mut messages = Vec::new();
    let mut pending_calls: VecDeque<String> = VecDeque::new();
    let mut selected_model: Option<String> = None;

    for (position, step) in steps.iter().enumerate() {
        let index = step
            .get("step_index")
            .and_then(Value::as_u64)
            .unwrap_or(position as u64);
        let uuid = Some(format!("step-{index}"));
        let timestamp = str_field(step, "created_at").and_then(normalize_timestamp);
        let message = |role: &str, model: Option<String>, content: Vec<DisplayContentBlock>| DisplayMessage {
            uuid: uuid.clone(),
            parent_uuid: None,
            role: role.to_string(),
            timestamp: timestamp.clone(),
            model,
            content,
        };

        match step.get("type").and_then(Value::as_str).unwrap_or("") {
            "USER_INPUT" => {
                pending_calls.clear();
                let content = str_field(step, "content").unwrap_or("");
                if let Some(model) = model_from_settings_change(content) {
                    selected_model = Some(model);
                }
                let text = user_request_text(content);
                if !text.is_empty() {
                    messages.push(message("user", None, vec![DisplayContentBlock::Text { text }]));
                }
            }
            "PLANNER_RESPONSE" => {
                let mut content = Vec::new();
                if let Some(thinking) = str_field(step, "thinking") {
                    content.push(DisplayContentBlock::Reasoning {
                        text: thinking.to_string(),
                    });
                }
                if let Some(text) = str_field(step, "content") {
                    content.push(DisplayContentBlock::Text {
                        text: text.to_string(),
                    });
                }
                for (call_index, call) in step
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let call_id = format!("step-{index}-call-{call_index}");
                    let arguments = call
                        .get("args")
                        .map(|args| serde_json::to_string_pretty(args).unwrap_or_default())
                        .unwrap_or_default();
                    content.push(DisplayContentBlock::FunctionCall {
                        name: str_field(call, "name").unwrap_or("tool").to_string(),
                        arguments: truncate_chars(&arguments, MAX_TOOL_ARGS),
                        call_id: call_id.clone(),
                    });
                    pending_calls.push_back(call_id);
                }
                if !content.is_empty() {
                    messages.push(message(
                        "assistant",
                        str_field(step, "model")
                            .map(str::to_string)
                            .or_else(|| selected_model.clone()),
                        content,
                    ));
                }
            }
            "ERROR_MESSAGE" => {
                if let Some(error) = str_field(step, "error").or_else(|| str_field(step, "content")) {
                    messages.push(message(
                        "assistant",
                        None,
                        vec![DisplayContentBlock::Text {
                            text: format!("⚠️ 错误：{}", truncate_chars(error, MAX_TOOL_OUTPUT)),
                        }],
                    ));
                }
            }
            _ => {
                // GENERIC and other tool-execution steps: results of the
                // planner's tool calls, in call order.
                let output = str_field(step, "content")
                    .map(tool_output_text)
                    .or_else(|| str_field(step, "error").map(|error| format!("[error] {error}")))
                    .unwrap_or_default();
                let call_id = pending_calls.pop_front().unwrap_or_default();
                if !output.is_empty() {
                    messages.push(message(
                        "tool",
                        None,
                        vec![DisplayContentBlock::FunctionCallOutput {
                            call_id,
                            output: truncate_chars(&output, MAX_TOOL_OUTPUT),
                        }],
                    ));
                }
            }
        }
    }
    messages
}

pub fn parse_all_messages(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    Ok(step_messages(&read_steps(path)?))
}

pub(crate) fn parse_navigation_messages(path: &Path) -> Result<Vec<NavigationMessage>, String> {
    navigation_from(parse_all_messages(path))
}

/// Billing streams of every finished planner step. Antigravity reports
/// `input_tokens` without cache reads and `output_tokens` with thinking
/// already included, so nothing is subtracted or added here.
pub(crate) fn transcript_usage(
    path: &Path,
) -> Result<Vec<crate::transcript_stats::TranscriptUsage>, String> {
    use crate::models::pricing::TokenCounts;

    let number = |step: &Value, key: &str| step.get(key).and_then(Value::as_u64).unwrap_or(0);
    let mut selected_model: Option<String> = None;
    let mut usage = Vec::new();
    for (position, step) in read_steps(path)?.iter().enumerate() {
        match step.get("type").and_then(Value::as_str) {
            Some("USER_INPUT") => {
                if let Some(model) =
                    str_field(step, "content").and_then(model_from_settings_change)
                {
                    selected_model = Some(model);
                }
            }
            Some("PLANNER_RESPONSE") => {
                if str_field(step, "status").is_some_and(|status| status != "DONE") {
                    continue;
                }
                let tokens = TokenCounts {
                    input: number(step, "input_tokens"),
                    cache_read: number(step, "cache_read_tokens"),
                    cache_write_5m: number(step, "cache_write_tokens"),
                    cache_write_1h: 0,
                    output: number(step, "output_tokens"),
                };
                if tokens.prompt_tokens() + tokens.output == 0 {
                    continue;
                }
                let index = step
                    .get("step_index")
                    .and_then(Value::as_u64)
                    .unwrap_or(position as u64);
                usage.push(crate::transcript_stats::TranscriptUsage {
                    message_uuid: Some(format!("step-{index}")),
                    timestamp: str_field(step, "created_at")
                        .and_then(normalize_timestamp)
                        .unwrap_or_default(),
                    model: str_field(step, "model")
                        .map(str::to_string)
                        .or_else(|| selected_model.clone())
                        .unwrap_or_else(|| "unknown".to_string()),
                    tokens,
                    ..Default::default()
                });
            }
            _ => {}
        }
    }
    Ok(usage)
}

// ── Session snapshot ──

/// Transcript-derived facts, cached by transcript mtime. Titles and
/// workspaces are joined in on every read because they change elsewhere.
#[derive(Clone)]
struct TranscriptInfo {
    first_prompt: Option<String>,
    message_count: u32,
    created: Option<String>,
    last_step: Option<String>,
    model: Option<String>,
}

fn transcript_info(path: &Path) -> Option<TranscriptInfo> {
    let steps = read_steps(path).ok()?;
    let messages = step_messages(&steps);
    Some(TranscriptInfo {
        first_prompt: first_user_prompt(&messages),
        message_count: text_message_count(&messages),
        created: steps
            .iter()
            .find_map(|step| str_field(step, "created_at"))
            .and_then(normalize_timestamp),
        last_step: steps
            .iter()
            .rev()
            .find_map(|step| str_field(step, "created_at"))
            .and_then(normalize_timestamp),
        model: steps
            .iter()
            .rev()
            .find_map(|step| str_field(step, "model"))
            .map(str::to_string),
    })
}

/// Transcript → its facts (`None` caches an unreadable transcript too).
type TranscriptSnapshot = SnapshotCache<FileSignature, Option<TranscriptInfo>>;

fn transcripts_cache() -> &'static Mutex<TranscriptSnapshot> {
    static CACHE: OnceLock<Mutex<TranscriptSnapshot>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(TranscriptSnapshot::default()))
}

fn project_id_for(summary: Option<&Summary>) -> String {
    summary
        .and_then(|summary| summary.workspace.clone())
        .unwrap_or_else(|| NO_WORKSPACE_PROJECT.to_string())
}

fn session_entry(
    root: &Path,
    transcript: &Path,
    info: &TranscriptInfo,
    summary: Option<&Summary>,
) -> Option<SessionIndexEntry> {
    let session_id = conversation_id_of(transcript)?;
    let workspace = summary.and_then(|summary| summary.workspace.clone());
    let title = summary
        .and_then(|summary| summary.title.clone())
        .or_else(|| annotation_title(root, &session_id));
    let modified = [
        info.last_step.clone(),
        summary.and_then(|summary| summary.last_modified.clone()),
    ]
    .into_iter()
    .flatten()
    .max();
    Some(SessionIndexEntry {
        source: SOURCE.to_string(),
        session_id,
        file_path: transcript.to_string_lossy().into_owned(),
        first_prompt: info.first_prompt.clone(),
        thread_name: title,
        message_count: info.message_count,
        created: info.created.clone(),
        modified,
        git_branch: None,
        project_path: workspace.clone(),
        is_sidechain: None,
        cwd: workspace,
        model_provider: info.model.clone(),
        cli_version: Some(app_label(root).to_string()),
        alias: None,
        tags: None,
        status: status_for(info.message_count),
    })
}

fn load_all_sessions() -> Vec<SessionIndexEntry> {
    let files = transcript_files();
    let summaries = load_summaries();
    let mut cache = transcripts_cache().lock();
    cache.reconcile(
        1,
        files.iter().map(|(_, transcript)| transcript.clone()),
        FileSignature::of,
        |transcript| Some(transcript_info(transcript)),
    );
    files
        .iter()
        .filter_map(|(root, transcript)| {
            let entry = cache.entries.get(transcript.to_string_lossy().as_ref())?;
            let info = entry.value.as_ref()?;
            let summary = conversation_id_of(transcript).and_then(|id| summaries.get(&id));
            session_entry(root, transcript, info, summary)
        })
        .collect()
}

fn entry_project_id(entry: &SessionIndexEntry) -> &str {
    entry.cwd.as_deref().unwrap_or(NO_WORKSPACE_PROJECT)
}

/// Every conversation of every app root, billed from its transcript.
pub(crate) fn usage_sessions() -> Vec<crate::transcript_stats::SessionRef> {
    load_all_sessions()
        .into_iter()
        .map(|entry| crate::transcript_stats::SessionRef {
            project_id: entry_project_id(&entry).to_string(),
            session_id: entry.session_id,
            usage_paths: vec![PathBuf::from(&entry.file_path)],
            file_path: entry.file_path,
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

fn projects_from_sessions(sessions: Vec<SessionIndexEntry>) -> Vec<ProjectEntry> {
    group_projects(
        SOURCE,
        sessions,
        |entry| Some(entry_project_id(entry).to_string()),
        |id, _| {
            if id == NO_WORKSPACE_PROJECT {
                ProjectLabel::virtual_bucket(NO_WORKSPACE_LABEL, NO_WORKSPACE_LABEL)
            } else {
                ProjectLabel::directory(id)
            }
        },
    )
}

pub fn extract_session_meta(path: &Path) -> Option<SessionMeta> {
    let id = conversation_id_of(path)?;
    let summaries = load_summaries();
    Some(SessionMeta {
        project_id: project_id_for(summaries.get(&id)),
        id,
    })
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
    *transcripts_cache().lock() = TranscriptSnapshot::default();
    metadata_cache().lock().clear();
    crate::navigation::clear_cache();
}

/// Snapshots revalidate by mtime on the next read; a file event only needs to
/// drop the navigation index and cached facts of the touched transcripts.
pub fn invalidate_paths(paths: &[PathBuf]) {
    let mut cache = transcripts_cache().lock();
    for path in paths {
        crate::navigation::clear_cache_for_path(path);
        cache.entries.retain(|cached, _| !Path::new(cached).starts_with(path));
    }
}

pub fn get_sessions(project_id: &str) -> Result<Vec<SessionIndexEntry>, String> {
    let mut sessions: Vec<_> = load_all_sessions()
        .into_iter()
        .filter(|entry| entry_project_id(entry) == project_id)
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

/// Antigravity also indexes conversations in its own SQLite databases;
/// removing only the transcript would leave dangling entries in the app.
pub fn delete_project(_project_id: &str) -> Result<super::claude::DeleteResult, String> {
    Err("Antigravity 会话暂不支持删除，请在 Antigravity 中删除".to_string())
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

    #[test]
    fn converts_steps_to_messages_and_pairs_tool_outputs() {
        let steps = vec![
            serde_json::json!({"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","created_at":"2026-11-29T13:47:28Z","content":"<USER_REQUEST>\n画一个 svg\n\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\ntime\n</ADDITIONAL_METADATA>"}),
            serde_json::json!({"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-11-29T13:47:28Z","model":"gemini-x","thinking":"plan","tool_calls":[{"name":"read_file","args":{"Path":"a"}},{"name":"write_file","args":{"Path":"b"}}],"input_tokens":5,"cache_read_tokens":7,"output_tokens":3}),
            serde_json::json!({"step_index":2,"source":"MODEL","type":"GENERIC","created_at":"2026-11-29T13:47:37Z","content":"Created At: x\nCompleted At: y\nfile body"}),
            serde_json::json!({"step_index":3,"source":"MODEL","type":"GENERIC","created_at":"2026-11-29T13:47:38Z","content":"Created At: x\nCompleted At: y\nCreated file."}),
            serde_json::json!({"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","created_at":"2026-11-29T13:52:43Z","model":"gemini-x","content":"画好了"}),
            serde_json::json!({"step_index":5,"source":"SYSTEM","type":"ERROR_MESSAGE","created_at":"2026-11-29T13:52:44Z","error":"API error"}),
        ];
        let messages = step_messages(&steps);
        assert_eq!(messages.len(), 6);
        assert!(matches!(&messages[0].content[0], DisplayContentBlock::Text { text } if text == "画一个 svg"));
        assert_eq!(messages[1].content.len(), 3);
        assert!(matches!(&messages[2].content[0], DisplayContentBlock::FunctionCallOutput { call_id, output } if call_id == "step-1-call-0" && output == "file body"));
        assert!(matches!(&messages[3].content[0], DisplayContentBlock::FunctionCallOutput { call_id, .. } if call_id == "step-1-call-1"));
        assert_eq!(messages[0].timestamp.as_deref(), Some("2026-11-29T13:47:28.000Z"));
        assert_eq!(text_message_count(&messages), 3);
    }

    #[test]
    fn only_cli_transcripts_are_resumable() {
        let transcript = |app: &str| {
            Path::new("/home/me/.gemini")
                .join(app)
                .join("brain/d87cf4ab-c994-4e69-8ba5-932b547ab02a/.system_generated/logs/transcript_full.jsonl")
        };
        assert!(is_cli_transcript(&transcript("antigravity-cli")));
        assert!(!is_cli_transcript(&transcript("antigravity")));
        assert!(!is_cli_transcript(&transcript("antigravity-ide")));
    }

    #[test]
    fn decodes_workspace_uris_and_pbtxt_titles() {
        assert_eq!(
            file_uri_to_path("file:///C:/Users/me/My%20Proj/").as_deref(),
            Some(r"C:\Users\me\My Proj")
        );
        assert_eq!(file_uri_to_path("file:///home/me/proj").as_deref(), Some("/home/me/proj"));
        assert_eq!(
            decode_pbtxt_string(r#"Say \"hi\" \344\275\240\345\245\275"#.as_bytes()),
            "Say \"hi\" 你好"
        );
        assert_eq!(
            normalize_timestamp("2026-11-29 09:09:35.1384788+00:00").as_deref(),
            Some("2026-11-29T09:09:35.138Z")
        );
        assert_eq!(
            model_from_settings_change(
                "The user changed setting `Model Selection` from Gemini 3.1 Pro to Gemini 4 Neon (High). No need to comment"
            )
            .as_deref(),
            Some("gemini-4-neon")
        );
        assert_eq!(
            model_from_settings_change("changed setting `Model Selection` from None to None."),
            None
        );
    }
}
