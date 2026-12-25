use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::Value;

use crate::models::message::{
    DisplayContentBlock, DisplayMessage, PaginatedMessages, RangeMessages,
};
use crate::models::project::ProjectEntry;
use crate::models::session::SessionIndexEntry;

use super::common::{
    cached_page, cached_range, first_user_prompt, group_projects, invalid_only,
    project_short_name, recycle_project_group, status_for, ProjectLabel, SnapshotCache,
};
use crate::state::FileSignature;

/// v2: the shared `SnapshotCache` layout.
const DISK_CACHE_VERSION: u32 = 2;

/// Session file → its entry.
type OmpDiskCache = SnapshotCache<FileSignature, SessionIndexEntry>;

#[derive(Debug, Clone)]
pub struct SessionMeta {
    pub id: String,
    pub cwd: String,
}

#[derive(Debug, Clone)]
struct SessionHeader {
    id: String,
    cwd: String,
    title: Option<String>,
    timestamp: Option<String>,
}

fn sessions_cache() -> &'static Mutex<Option<OmpDiskCache>> {
    static CACHE: OnceLock<Mutex<Option<OmpDiskCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn disk_cache_path() -> Option<PathBuf> {
    crate::app_dir::cache_file("omp-list-cache.json")
}

fn read_disk_cache() -> OmpDiskCache {
    disk_cache_path()
        .and_then(|path| crate::app_dir::read_json_cache::<OmpDiskCache>(&path))
        .filter(|cache| cache.version == DISK_CACHE_VERSION)
        .unwrap_or_default()
}

fn save_disk_cache(cache: &OmpDiskCache) {
    if let Some(path) = disk_cache_path() {
        let _ = crate::app_dir::write_json_cache(&path, cache);
    }
}

fn active_profile() -> Option<String> {
    let profile = std::env::var("OMP_PROFILE")
        .ok()
        .or_else(|| std::env::var("PI_PROFILE").ok())?;
    let profile = profile.trim();
    if profile.is_empty() || profile == "default" {
        return None;
    }
    let valid = profile.len() <= 64
        && profile != "."
        && profile != ".."
        && !profile.ends_with('.')
        && profile.chars().enumerate().all(|(index, character)| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || (index > 0 && matches!(character, '.' | '_' | '-'))
        });
    valid.then(|| profile.to_string())
}

fn configured_agent_dir(
    home: &Path,
    profile: Option<&str>,
    agent_override: Option<PathBuf>,
    config_dir: Option<PathBuf>,
) -> PathBuf {
    if profile.is_none() {
        if let Some(agent_dir) = agent_override.filter(|path| !path.as_os_str().is_empty()) {
            return agent_dir;
        }
    }

    let mut root = home.join(config_dir.unwrap_or_else(|| PathBuf::from(".omp")));
    if let Some(profile) = profile {
        root = root.join("profiles").join(profile);
    }
    root.join("agent")
}

fn xdg_sessions_dir(
    profile: Option<&str>,
    xdg_data_home: Option<PathBuf>,
    xdg_supported: bool,
) -> Option<PathBuf> {
    if !xdg_supported {
        return None;
    }
    let mut root = xdg_data_home
        .filter(|path| !path.as_os_str().is_empty())?
        .join("omp");
    if let Some(profile) = profile {
        root = root.join("profiles").join(profile);
    }
    root.exists().then(|| root.join("sessions"))
}

/// Return OMP's active non-XDG agent directory. Configuration files such as
/// `models.yml` remain here even when session data has migrated to XDG.
pub fn get_agent_dir() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let profile = active_profile();
    Some(configured_agent_dir(
        &home,
        profile.as_deref(),
        std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from),
        std::env::var_os("PI_CONFIG_DIR").map(PathBuf::from),
    ))
}

/// Resolve the OMP session data directory, including named profiles and an
/// initialized XDG data root on Linux/macOS.
pub fn get_sessions_dir() -> Option<PathBuf> {
    let profile = active_profile();
    let agent_override = std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from);
    let agent_dir = get_agent_dir()?;

    // A custom default-profile agent directory is isolated from XDG. Named
    // profiles ignore this override, matching OMP's own DirResolver.
    let uses_custom_agent = profile.is_none()
        && agent_override
            .as_ref()
            .is_some_and(|path| !path.as_os_str().is_empty());
    if !uses_custom_agent {
        if let Some(path) = xdg_sessions_dir(
            profile.as_deref(),
            std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
            cfg!(any(target_os = "linux", target_os = "macos")),
        ) {
            return Some(path);
        }
    }

    Some(agent_dir.join("sessions"))
}

fn is_session_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
}

fn session_files_in(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };

    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if is_session_file(&path) {
            files.push(path);
            continue;
        }
        if !path.is_dir()
            || root
                .join(entry.file_name())
                .with_extension("jsonl")
                .is_file()
        {
            continue;
        }
        if let Ok(project_entries) = fs::read_dir(path) {
            files.extend(
                project_entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| is_session_file(path)),
            );
        }
    }
    files
}

pub(crate) fn session_files() -> Vec<PathBuf> {
    get_sessions_dir()
        .as_deref()
        .map(session_files_in)
        .unwrap_or_default()
}

fn trim_to_nonempty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn parse_session_header(path: &Path) -> Option<SessionHeader> {
    let file = fs::File::open(path).ok()?;
    let mut lines = BufReader::new(file).lines();
    let first = lines.next()?.ok()?;
    let first: Value = serde_json::from_str(first.trim()).ok()?;
    let (title_override, header) = if first.get("type").and_then(Value::as_str) == Some("title") {
        let title = trim_to_nonempty(first.get("title").and_then(Value::as_str));
        let next = lines.next()?.ok()?;
        (title, serde_json::from_str::<Value>(next.trim()).ok()?)
    } else {
        (None, first)
    };

    if header.get("type").and_then(Value::as_str) != Some("session") {
        return None;
    }
    let id = trim_to_nonempty(header.get("id").and_then(Value::as_str))?;
    let cwd = trim_to_nonempty(header.get("cwd").and_then(Value::as_str))?;
    let title =
        title_override.or_else(|| trim_to_nonempty(header.get("title").and_then(Value::as_str)));
    let timestamp = header
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.with_timezone(&Utc).to_rfc3339());

    Some(SessionHeader {
        id,
        cwd,
        title,
        timestamp,
    })
}

pub fn extract_session_meta(path: &Path) -> Option<SessionMeta> {
    let header = parse_session_header(path)?;
    Some(SessionMeta {
        id: header.id,
        cwd: header.cwd,
    })
}

fn json_value_text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return trim_to_nonempty(Some(text));
    }
    let text = value
        .as_array()?
        .iter()
        .filter_map(|block| match block {
            Value::String(text) => trim_to_nonempty(Some(text)),
            Value::Object(_) => block
                .get("text")
                .and_then(Value::as_str)
                .and_then(|text| trim_to_nonempty(Some(text))),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    trim_to_nonempty(Some(&text))
}

fn json_argument_text(value: &Value) -> String {
    value
        .as_str()
        .map(ToString::to_string)
        .unwrap_or_else(|| serde_json::to_string(value).unwrap_or_default())
}

fn display_blocks(content: &Value, navigation_only: bool) -> Vec<DisplayContentBlock> {
    match content {
        Value::String(text) => trim_to_nonempty(Some(text))
            .map(|text| vec![DisplayContentBlock::Text { text }])
            .unwrap_or_default(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| {
                let block_type = block.get("type")?.as_str()?;
                match block_type {
                    "text" => trim_to_nonempty(block.get("text").and_then(Value::as_str))
                        .map(|text| DisplayContentBlock::Text { text }),
                    "thinking" => trim_to_nonempty(
                        block
                            .get("thinking")
                            .or_else(|| block.get("text"))
                            .and_then(Value::as_str),
                    )
                    .map(|thinking| DisplayContentBlock::Thinking { thinking }),
                    "toolCall" => {
                        let id = trim_to_nonempty(block.get("id").and_then(Value::as_str))?;
                        let name = trim_to_nonempty(
                            block
                                .get("name")
                                .or_else(|| block.get("toolName"))
                                .and_then(Value::as_str),
                        )?;
                        let input = if navigation_only {
                            String::new()
                        } else {
                            block
                                .get("arguments")
                                .or_else(|| block.get("input"))
                                .map(json_argument_text)
                                .unwrap_or_default()
                        };
                        Some(DisplayContentBlock::ToolUse { id, name, input })
                    }
                    _ => None,
                }
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn display_message_from_entry(entry: &Value) -> Option<DisplayMessage> {
    project_message_from_entry(entry, false)
}

fn project_message_from_entry(entry: &Value, navigation_only: bool) -> Option<DisplayMessage> {
    if entry.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let message = entry.get("message")?;
    let role = message.get("role")?.as_str()?;
    let (role, model, content) = match role {
        "user" => ("user", None, display_blocks(message.get("content")?, navigation_only)),
        "assistant" => (
            "assistant",
            message
                .get("model")
                .or_else(|| message.get("modelId"))
                .and_then(Value::as_str)
                .map(ToString::to_string),
            display_blocks(message.get("content")?, navigation_only),
        ),
        "toolResult" => {
            let tool_use_id = trim_to_nonempty(
                message
                    .get("toolCallId")
                    .or_else(|| message.get("toolUseId"))
                    .and_then(Value::as_str),
            )?;
            let content = json_value_text(message.get("content")?)?;
            let is_error = message
                .get("isError")
                .or_else(|| message.get("error"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            (
                "tool",
                None,
                vec![DisplayContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                }],
            )
        }
        _ => return None,
    };

    (!content.is_empty()).then_some(DisplayMessage {
        uuid: entry
            .get("id")
            .or_else(|| message.get("id"))
            .and_then(Value::as_str)
            .map(ToString::to_string),
        parent_uuid: None,
        role: role.to_string(),
        timestamp: message
            .get("timestamp")
            .or_else(|| entry.get("timestamp"))
            .and_then(Value::as_str)
            .map(ToString::to_string),
        model,
        content,
    })
}

fn nearest_visible_parent(
    parent_id: Option<&str>,
    parents_by_id: &HashMap<String, String>,
    visible_ids: &HashSet<String>,
) -> Option<String> {
    let mut current = parent_id?;
    for _ in 0..=parents_by_id.len() {
        if visible_ids.contains(current) {
            return Some(current.to_string());
        }
        current = parents_by_id.get(current)?;
    }
    None
}

fn display_messages(entries: Vec<Value>) -> Vec<DisplayMessage> {
    let parents_by_id: HashMap<_, _> = entries
        .iter()
        .filter_map(|entry| {
            Some((
                trim_to_nonempty(entry.get("id")?.as_str())?,
                trim_to_nonempty(entry.get("parentId")?.as_str())?,
            ))
        })
        .collect();
    let mut messages: Vec<_> = entries
        .iter()
        .filter_map(display_message_from_entry)
        .collect();
    let visible_ids: HashSet<_> = messages
        .iter()
        .filter_map(|message| message.uuid.clone())
        .collect();

    for message in &mut messages {
        message.parent_uuid = nearest_visible_parent(
            message
                .uuid
                .as_deref()
                .and_then(|id| parents_by_id.get(id).map(String::as_str)),
            &parents_by_id,
            &visible_ids,
        );
    }
    messages
}

pub fn parse_all_messages(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    let file =
        fs::File::open(path).map_err(|error| format!("Failed to open OMP session: {error}"))?;
    let mut entries = Vec::new();
    super::common::for_each_utf8_line(BufReader::new(file), |_, line| {
        if let Ok(entry) = serde_json::from_str::<Value>(line) {
            entries.push(entry);
        }
    })
    .map_err(|error| format!("Failed to read OMP session: {error}"))?;
    Ok(display_messages(entries))
}

pub(crate) fn parse_navigation_messages(
    path: &Path,
) -> Result<Vec<crate::models::message::NavigationMessage>, String> {
    use crate::models::message::NavigationMessage;

    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut parents_by_id = HashMap::new();
    let mut messages = Vec::new();
    super::common::for_each_utf8_line(BufReader::new(file), |_, line| {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if let (Some(id), Some(parent)) = (
            trim_to_nonempty(entry.get("id").and_then(Value::as_str)),
            trim_to_nonempty(entry.get("parentId").and_then(Value::as_str)),
        ) {
            parents_by_id.insert(id, parent);
        }
        if let Some(message) = project_message_from_entry(&entry, true) {
            messages.push(NavigationMessage::from_display(&message));
        }
    })
    .map_err(|error| error.to_string())?;
    let visible_ids = messages.iter().filter_map(|message| message.uuid.clone()).collect();
    for message in &mut messages {
        message.parent_uuid = nearest_visible_parent(
            message.uuid.as_deref().and_then(|id| parents_by_id.get(id).map(String::as_str)),
            &parents_by_id,
            &visible_ids,
        );
    }
    Ok(messages)
}

fn file_modified_iso(path: &Path) -> Option<String> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    Some(DateTime::<Utc>::from(modified).to_rfc3339())
}

fn session_entry(path: &Path) -> Option<SessionIndexEntry> {
    let header = parse_session_header(path)?;
    let messages = parse_all_messages(path).ok()?;

    Some(SessionIndexEntry {
        source: "omp".to_string(),
        session_id: header.id,
        file_path: path.to_string_lossy().into_owned(),
        first_prompt: first_user_prompt(&messages),
        thread_name: header.title,
        // OMP counts every message, tool-only turns included.
        message_count: messages.len() as u32,
        created: header.timestamp,
        modified: file_modified_iso(path),
        git_branch: None,
        project_path: Some(header.cwd.clone()),
        is_sidechain: None,
        cwd: Some(header.cwd),
        model_provider: None,
        cli_version: None,
        alias: None,
        tags: None,
        status: status_for(messages.len() as u32),
        ..Default::default()
    })
}

fn reconcile_cache(cache: &mut OmpDiskCache, files: Vec<PathBuf>) -> bool {
    cache.reconcile(DISK_CACHE_VERSION, files, FileSignature::of, session_entry)
}

pub(crate) fn load_all_sessions() -> Vec<SessionIndexEntry> {
    let mut state = sessions_cache().lock();
    let mut cache = state.take().unwrap_or_else(read_disk_cache);
    if reconcile_cache(&mut cache, session_files()) {
        save_disk_cache(&cache);
    }
    let sessions = cache.values().cloned().collect();
    *state = Some(cache);
    sessions
}

fn rebuild_all_sessions() -> Vec<SessionIndexEntry> {
    let mut cache = OmpDiskCache::default();
    reconcile_cache(&mut cache, session_files());
    save_disk_cache(&cache);
    let sessions = cache.values().cloned().collect();
    *sessions_cache().lock() = Some(cache);
    sessions
}

fn projects_from_sessions(sessions: Vec<SessionIndexEntry>) -> Vec<ProjectEntry> {
    group_projects("omp", sessions, |session| session.cwd.clone(), |id, _| {
        ProjectLabel::directory(id)
    })
}

pub fn get_projects() -> Result<Vec<ProjectEntry>, String> {
    Ok(projects_from_sessions(load_all_sessions()))
}

pub fn refresh_projects_cache() -> Result<Vec<ProjectEntry>, String> {
    get_projects()
}

pub fn rebuild_projects_cache() -> Result<Vec<ProjectEntry>, String> {
    Ok(projects_from_sessions(rebuild_all_sessions()))
}

pub fn invalidate_sessions_cache() {
    *sessions_cache().lock() = None;
    crate::navigation::clear_cache();
}

pub fn invalidate_paths(paths: &[PathBuf]) {
    let Some(root) = get_sessions_dir() else {
        return;
    };
    if paths.iter().any(|path| path.starts_with(&root)) {
        invalidate_sessions_cache();
    }
}

pub fn get_sessions(project_id: &str) -> Result<Vec<SessionIndexEntry>, String> {
    let mut sessions: Vec<_> = load_all_sessions()
        .into_iter()
        .filter(|session| session.cwd.as_deref() == Some(project_id))
        .collect();
    sessions.sort_by(|left, right| right.modified.cmp(&left.modified));
    Ok(sessions)
}
/// Resolve a session id to the on-disk file OMP can resume directly.
///
/// OMP session ids are stored in files whose names also contain a timestamp,
/// and the CLI may use a profile-specific session directory. Looking up the
/// session through the same provider scan avoids relying on the CLI's implicit
/// directory resolution.
pub fn find_session_file(project_id: &str, session_id: &str) -> Option<PathBuf> {
    get_sessions(project_id)
        .ok()?
        .into_iter()
        .find(|session| session.session_id == session_id)
        .map(|session| PathBuf::from(session.file_path))
}

pub fn refresh_sessions_cache(project_id: &str) -> Result<Vec<SessionIndexEntry>, String> {
    get_sessions(project_id)
}

pub fn get_invalid_sessions(project_id: &str) -> Result<Vec<SessionIndexEntry>, String> {
    Ok(invalid_only(get_sessions(project_id)?))
}

pub fn delete_project(project_id: &str) -> Result<super::claude::DeleteResult, String> {
    if project_id.trim().is_empty() {
        return Err("Invalid project id".to_string());
    }
    // OMP sessions of one project may sit next to other projects' files, so
    // collect them (plus artifact dirs) into one grouped recycle-bin entry
    // instead of one "session" row each.
    let mut sessions = Vec::new();
    for session in get_sessions(project_id)? {
        let path = match crate::paths::validate_session_file("omp", &session.file_path) {
            Ok(path) => path,
            Err(_) => continue,
        };
        let Some(metadata) = extract_session_meta(&path) else {
            continue;
        };
        if metadata.cwd != project_id || metadata.id != session.session_id {
            continue;
        }
        let Ok(artifact_dir) = crate::recyclebin::session_artifact_dir(&path) else {
            continue;
        };
        let mut paths = vec![path];
        paths.extend(artifact_dir);
        sessions.push((paths, session.session_id));
    }
    let result = recycle_project_group("omp", project_id, project_short_name(project_id), sessions);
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

pub fn parse_messages_range(
    path: &Path,
    start: usize,
    end: usize,
) -> Result<RangeMessages, String> {
    cached_range(path, start, end, parse_all_messages)
}

// ── Usage (cc-switch rules) ──

/// A session's sub-agents write `<session>/<agent>.jsonl` next to it; their
/// requests are billed to the parent session.
fn subagent_files(session_file: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(session_file.with_extension("")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect()
}

pub(crate) fn usage_session_for_file(path: &Path) -> Option<crate::transcript_stats::SessionRef> {
    let meta = extract_session_meta(path)?;
    let mut usage_paths = vec![path.to_path_buf()];
    usage_paths.extend(subagent_files(path));
    Some(crate::transcript_stats::SessionRef {
        project_id: meta.cwd,
        session_id: meta.id,
        file_path: path.to_string_lossy().into_owned(),
        usage_paths,
    })
}

pub(crate) fn usage_sessions() -> Vec<crate::transcript_stats::SessionRef> {
    // Oldest first: a fork copies its parent's entries, and the shared
    // accounting bills a repeated entry to the first session that has it.
    let mut sessions: Vec<(Option<String>, crate::transcript_stats::SessionRef)> = session_files()
        .iter()
        .filter_map(|path| {
            let started = parse_session_header(path)?.timestamp;
            Some((started, usage_session_for_file(path)?))
        })
        .collect();
    sort_oldest_first(&mut sessions);
    sessions.into_iter().map(|(_, session)| session).collect()
}

/// Sessions without a start time come last; the path breaks ties, so the
/// order never depends on the directory listing.
fn sort_oldest_first(sessions: &mut [(Option<String>, crate::transcript_stats::SessionRef)]) {
    sessions.sort_by(|(a_time, a), (b_time, b)| {
        (a_time.is_none(), a_time, &a.file_path).cmp(&(b_time.is_none(), b_time, &b.file_path))
    });
}

/// Requests of one Oh My Pi transcript. Usage rides on assistant and
/// tool-result `message` entries, `compaction` / `branch_summary` entries,
/// and top-level `model_usage` entries (auto-thinking judges, job widgets).
/// `input` excludes cache reads/writes; the logged `cost` (its `total`, or the
/// sum of its parts) is preferred over local pricing. An entry repeated with
/// the same id and timestamp is billed once, also across files: forking
/// copies the parent's entries with both unchanged.
pub(crate) fn transcript_usage(
    path: &Path,
) -> Result<Vec<crate::transcript_stats::TranscriptUsage>, String> {
    use crate::models::pricing::TokenCounts;
    use crate::transcript_stats::TranscriptUsage;

    let file = fs::File::open(path).map_err(|error| format!("Failed to open OMP session: {error}"))?;
    let mut usage = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();

    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        if !line.contains("\"usage\"") {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
        // `carrier` holds provider/model/duration: the nested message for
        // message entries, the entry itself for `model_usage`.
        let (kind, counters, carrier) = match entry_type {
            "message" => {
                let Some(message) = entry.get("message") else { continue };
                match message.get("role").and_then(Value::as_str) {
                    Some("assistant") => ("assistant", message.get("usage"), Some(message)),
                    Some("toolResult") => ("tool_result", message.get("usage"), None),
                    _ => continue,
                }
            }
            "compaction" | "branch_summary" => (entry_type, entry.get("usage"), None),
            "model_usage" => ("model_usage", entry.get("usage"), Some(&entry)),
            _ => continue,
        };
        let Some(counters) = counters.filter(|counters| counters.is_object()) else {
            continue;
        };

        let number = |key: &str| counters.get(key).and_then(Value::as_u64).unwrap_or(0);
        let tokens = TokenCounts {
            input: number("input"),
            cache_read: number("cacheRead"),
            cache_write_5m: number("cacheWrite"),
            cache_write_1h: 0,
            output: number("output"),
        };
        let cost = |key: &str| {
            counters
                .get("cost")
                .and_then(|cost| cost.get(key))
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .max(0.0)
        };
        let reported = match cost("total") {
            total if total > 0.0 => total,
            _ => cost("input") + cost("output") + cost("cacheRead") + cost("cacheWrite"),
        };
        if tokens.prompt_tokens() + tokens.output == 0 && reported <= 0.0 {
            continue;
        }

        let id = entry.get("id").and_then(Value::as_str).unwrap_or("").to_string();
        let timestamp = super::common::rfc3339_from_json(entry.get("timestamp"))
            .or_else(|| super::common::rfc3339_from_json(carrier.and_then(|c| c.get("timestamp"))))
            .unwrap_or_default();
        if !id.is_empty() && !seen.insert((kind.to_string(), id.clone(), timestamp.clone())) {
            continue;
        }
        // Without a timestamp the short ids alone could collide.
        let dedup_key =
            (!id.is_empty() && !timestamp.is_empty()).then(|| format!("{kind}\n{id}\n{timestamp}"));

        let text = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(ToString::to_string)
        };
        let model = carrier
            .and_then(|carrier| {
                text(carrier.get("responseModel")).or_else(|| text(carrier.get("model")))
            })
            .unwrap_or_else(|| "unknown".to_string());
        let duration_ms = carrier
            .and_then(|carrier| carrier.get("duration"))
            .and_then(Value::as_f64)
            .filter(|ms| *ms > 0.0)
            .map(|ms| ms.round() as u64);

        usage.push(TranscriptUsage {
            message_uuid: (!id.is_empty()).then_some(id),
            timestamp,
            model,
            tokens,
            reported_cost_usd: (reported > 0.0).then_some(reported),
            reported_cost_partial: false,
            duration_ms,
            dedup_key,
        });
    }
    Ok(usage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_dir() -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("ai-session-viewer-omp-{unique}"))
    }

    #[test]
    fn parses_titled_project_session_and_skips_artifact_transcripts() {
        let root = temporary_dir();
        let project_dir = root.join("project");
        fs::create_dir_all(project_dir.join("session-1")).unwrap();
        let title =
            serde_json::json!({"type": "title", "v": 1, "title": "Fixed title", "pad": " "});
        let header = serde_json::json!({
            "type": "session",
            "version": 1,
            "id": "session-1",
            "cwd": "/work/example",
            "title": "Stale header title",
            "timestamp": "2026-09-01T10:00:00.000Z"
        });
        let entries = [
            serde_json::json!({"type": "message", "message": {"role": "user", "content": "First prompt"}}),
            serde_json::json!({"type": "message", "message": {"role": "assistant", "model": "test", "content": [
                {"type": "thinking", "thinking": "reasoning"},
                {"type": "text", "text": "Answer"},
                {"type": "toolCall", "id": "call-1", "name": "read", "arguments": {"path": "src/main.rs"}}
            ]}}),
            serde_json::json!({"type": "message", "message": {"role": "toolResult", "toolCallId": "call-1", "content": [{"type": "text", "text": "file content"}]}}),
            serde_json::json!({"type": "status", "status": "complete"}),
        ];
        let session_path = project_dir.join("session-1.jsonl");
        let content = std::iter::once(title)
            .chain(std::iter::once(header))
            .chain(entries)
            .map(|entry| entry.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&session_path, format!("{content}\n")).unwrap();
        fs::write(
            project_dir.join("session-1").join("child.jsonl"),
            "not a project session",
        )
        .unwrap();

        let entry = session_entry(&session_path).unwrap();
        assert_eq!(entry.session_id, "session-1");
        assert_eq!(entry.thread_name.as_deref(), Some("Fixed title"));
        assert_eq!(entry.first_prompt.as_deref(), Some("First prompt"));
        assert_eq!(entry.message_count, 3);

        let messages = parse_all_messages(&session_path).unwrap();
        assert_eq!(messages.len(), 3);
        assert!(matches!(
            messages[1].content[0],
            DisplayContentBlock::Thinking { .. }
        ));
        assert!(matches!(
            messages[1].content[2],
            DisplayContentBlock::ToolUse { .. }
        ));
        assert!(matches!(
            messages[2].content[0],
            DisplayContentBlock::ToolResult { .. }
        ));
        assert_eq!(messages[2].role, "tool");

        let initial_range = parse_messages_range(&session_path, 0, 2).unwrap();
        assert_eq!(initial_range.total, 3);
        assert_eq!(initial_range.messages.len(), 2);
        assert_eq!(initial_range.messages[0].role, "user");
        assert_eq!(initial_range.messages[1].role, "assistant");

        let tool_range = parse_messages_range(&session_path, 2, 3).unwrap();
        assert_eq!(tool_range.messages.len(), 1);
        assert_eq!(tool_range.messages[0].role, "tool");
        assert_eq!(session_files_in(&root), vec![session_path.clone()]);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn preserves_rewind_branches_through_invisible_events() {
        let messages = display_messages(vec![
            serde_json::json!({"type": "message", "id": "user-1", "parentId": null, "message": {"role": "user", "content": "First"}}),
            serde_json::json!({"type": "message", "id": "assistant-1", "parentId": "user-1", "message": {"role": "assistant", "content": "Base reply"}}),
            serde_json::json!({"type": "title_change", "id": "title-change", "parentId": "assistant-1"}),
            serde_json::json!({"type": "message", "id": "user-2", "parentId": "title-change", "message": {"role": "user", "content": "Continue"}}),
            serde_json::json!({"type": "message", "id": "rewind-branch", "parentId": "assistant-1", "message": {"role": "user", "content": "Rewind here"}}),
        ]);

        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0].parent_uuid, None);
        assert_eq!(messages[1].parent_uuid.as_deref(), Some("user-1"));
        assert_eq!(messages[2].parent_uuid.as_deref(), Some("assistant-1"));
        assert_eq!(messages[3].parent_uuid.as_deref(), Some("assistant-1"));

        let questions = crate::models::message::question_index(&messages);
        assert_eq!(questions.len(), 3);
        assert_eq!(questions[1].parent_message_index, Some(0));
        assert_eq!(questions[2].parent_message_index, Some(0));
    }

    #[test]
    fn rejects_header_without_id_or_cwd() {
        let root = temporary_dir();
        fs::create_dir_all(&root).unwrap();
        let path = root.join("invalid.jsonl");
        fs::write(&path, r#"{"type":"session","id":"only-id"}"#).unwrap();
        assert!(parse_session_header(&path).is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn named_profile_ignores_default_agent_override() {
        let root = temporary_dir();
        let home = root.join("home");
        let agent_dir = configured_agent_dir(
            &home,
            Some("work"),
            Some(root.join("custom-agent")),
            Some(PathBuf::from(".omp-alt")),
        );

        assert_eq!(
            agent_dir,
            home.join(".omp-alt")
                .join("profiles")
                .join("work")
                .join("agent")
        );
    }

    #[test]
    fn xdg_session_root_is_flattened_and_profile_specific() {
        let root = temporary_dir();
        let xdg_data = root.join("data");
        let profile_root = xdg_data.join("omp").join("profiles").join("work");
        fs::create_dir_all(&profile_root).unwrap();

        assert_eq!(
            xdg_sessions_dir(Some("work"), Some(xdg_data), true),
            Some(profile_root.join("sessions"))
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn xdg_session_root_requires_initialized_app_directory() {
        let root = temporary_dir();
        let xdg_data = root.join("data");

        assert_eq!(xdg_sessions_dir(None, Some(xdg_data), true), None);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn usage_carriers_prefer_logged_cost_and_skip_repeats() {
        let root = std::env::temp_dir().join(format!(
            "ai-session-viewer-omp-usage-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("session.jsonl");
        let assistant = serde_json::json!({"type": "message", "id": "a1", "timestamp": "2026-10-29T13:26:00.000Z",
            "message": {"role": "assistant", "provider": "openai", "model": "gpt-4o", "duration": 1234.4,
                "usage": {"input": 100, "output": 20, "cacheRead": 50, "cacheWrite": 5, "totalTokens": 175,
                    "cost": {"input": 0.1, "output": 0.2, "cacheRead": 0, "cacheWrite": 0, "total": 0}}}});
        let rows = [
            serde_json::json!({"type": "session", "id": "s", "cwd": "/w"}),
            assistant.clone(),
            assistant,
            serde_json::json!({"type": "model_usage", "id": "judge-1", "timestamp": "2026-10-29T13:26:53.160Z",
                "provider": "workbuddy", "model": "deepseek-v4.1-flash",
                "usage": {"input": 312, "output": 110, "cacheRead": 2432, "cacheWrite": 0, "cost": {"total": 0.000240192}}}),
            serde_json::json!({"type": "compaction", "id": "c1", "timestamp": "2026-10-29T13:29:00.000Z",
                "usage": {"input": 11, "output": 12, "cacheRead": 2, "cacheWrite": 3, "cost": {"total": 0}}}),
            serde_json::json!({"type": "message", "message": {"role": "user", "usage": {"input": 9}}}),
        ];
        fs::write(&path, rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();
        let sub_dir = root.join("session");
        fs::create_dir_all(&sub_dir).unwrap();
        fs::write(sub_dir.join("agent.jsonl"), "").unwrap();

        let usage = transcript_usage(&path).unwrap();
        assert_eq!(usage.len(), 3);
        let first = &usage[0];
        assert_eq!(first.model, "gpt-4o");
        assert_eq!((first.tokens.input, first.tokens.cache_read, first.tokens.cache_write_5m), (100, 50, 5));
        assert!((first.reported_cost_usd.unwrap() - 0.3).abs() < 1e-12);
        assert_eq!(first.duration_ms, Some(1234));
        assert_eq!(usage[1].model, "deepseek-v4.1-flash");
        assert_eq!(usage[2].model, "unknown");
        assert_eq!(usage[2].reported_cost_usd, None);

        // A fork copies entries unchanged: same key, billed to the older session.
        let fork = root.join("fork.jsonl");
        fs::write(&fork, fs::read_to_string(&path).unwrap()).unwrap();
        let copied = transcript_usage(&fork).unwrap();
        let keys = |usage: &[crate::transcript_stats::TranscriptUsage]| -> Vec<Option<String>> {
            usage.iter().map(|entry| entry.dedup_key.clone()).collect()
        };
        assert!(usage.iter().all(|entry| entry.dedup_key.is_some()));
        assert_eq!(keys(&copied), keys(&usage));
        let reference = |name: &str| crate::transcript_stats::SessionRef {
            project_id: "/w".to_string(),
            session_id: name.to_string(),
            file_path: name.to_string(),
            usage_paths: Vec::new(),
        };
        let mut sessions = vec![
            (None, reference("undated")),
            (Some("2026-10-30T00:00:00+00:00".to_string()), reference("fork")),
            (Some("2026-10-29T00:00:00+00:00".to_string()), reference("parent")),
        ];
        sort_oldest_first(&mut sessions);
        let order: Vec<&str> = sessions.iter().map(|(_, session)| session.session_id.as_str()).collect();
        assert_eq!(order, ["parent", "fork", "undated"]);

        let session = usage_session_for_file(&path).unwrap();
        assert_eq!(session.project_id, "/w");
        assert_eq!(session.usage_paths.len(), 2);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn skips_invalid_utf8_lines_without_dropping_later_messages() {
        let path = std::env::temp_dir().join(format!("asv-omp-utf8-{}.jsonl", uuid::Uuid::new_v4()));
        let mut raw = Vec::new();
        raw.extend_from_slice(
            b"{\"type\":\"message\",\"id\":\"m1\",\"message\":{\"role\":\"user\",\"content\":\"first\"}}\n",
        );
        raw.extend_from_slice(b"\xff\xfe invalid utf8\n");
        raw.extend_from_slice(
            b"{\"type\":\"message\",\"id\":\"m2\",\"parentId\":\"m1\",\"message\":{\"role\":\"assistant\",\"content\":\"second\"}}\n",
        );
        fs::write(&path, raw).unwrap();

        let messages = parse_all_messages(&path).unwrap();
        let nav = parse_navigation_messages(&path).unwrap();
        let _ = fs::remove_file(&path);

        assert_eq!(messages.len(), 2);
        assert_eq!(nav.len(), 2);
        assert!(matches!(
            &messages[1].content[0],
            DisplayContentBlock::Text { text } if text == "second"
        ));
    }
}
