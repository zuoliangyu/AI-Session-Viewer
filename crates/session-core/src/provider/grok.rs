use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde_json::Value;

use crate::models::message::{
    DisplayContentBlock, DisplayMessage, PaginatedMessages, RangeMessages,
};
use crate::models::project::ProjectEntry;
use crate::models::session::SessionIndexEntry;
use crate::state::FileSignature;

use super::common::{
    first_user_prompt, group_projects, invalid_only, project_short_name, recycle_project_group,
    status_for, text_message_count, ProjectLabel, SnapshotCache,
};

pub(crate) const CHAT_HISTORY_FILE: &str = "chat_history.jsonl";
const UNROOTED_PROJECT: &str = "<grok-unrooted>";
/// v3: the shared `SnapshotCache` layout with `FileSignature` pairs.
const DISK_CACHE_VERSION: u32 = 3;

/// Session directory → its entry, signed by (summary, history).
type GrokDiskCache = SnapshotCache<(FileSignature, FileSignature), SessionIndexEntry>;

fn sessions_cache() -> &'static Mutex<Option<GrokDiskCache>> {
    static CACHE: OnceLock<Mutex<Option<GrokDiskCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn disk_cache_path() -> Option<PathBuf> {
    crate::app_dir::cache_file("grok-list-cache.json")
}

fn read_disk_cache() -> GrokDiskCache {
    disk_cache_path()
        .and_then(|path| crate::app_dir::read_json_cache::<GrokDiskCache>(&path))
        .filter(|cache| cache.version == DISK_CACHE_VERSION)
        .unwrap_or_default()
}

fn save_disk_cache(cache: &GrokDiskCache) {
    if let Some(path) = disk_cache_path() {
        let _ = crate::app_dir::write_json_cache(&path, cache);
    }
}

pub struct SessionMeta {
    pub id: String,
    pub cwd: Option<String>,
}

/// `$GROK_HOME/sessions`, else `~/.grok/sessions`; an empty value counts as unset.
pub fn get_sessions_dir() -> Option<PathBuf> {
    std::env::var_os("GROK_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|home| home.join(".grok")))
        .map(|home| home.join("sessions"))
}

pub(crate) fn session_dirs() -> Vec<PathBuf> {
    let Some(root) = get_sessions_dir() else {
        return Vec::new();
    };
    let Ok(projects) = fs::read_dir(root) else {
        return Vec::new();
    };

    projects
        .flatten()
        .filter_map(|project| fs::read_dir(project.path()).ok())
        .flat_map(|sessions| sessions.flatten().map(|session| session.path()))
        .filter(|path| {
            path.join("summary.json").is_file() && path.join(CHAT_HISTORY_FILE).is_file()
        })
        .collect()
}

pub fn extract_session_meta(chat_history_path: &Path) -> Option<SessionMeta> {
    let summary_path = chat_history_path.parent()?.join("summary.json");
    let summary: Value = serde_json::from_str(&fs::read_to_string(summary_path).ok()?).ok()?;
    let info = summary.get("info")?;
    Some(SessionMeta {
        id: info.get("id")?.as_str()?.to_string(),
        cwd: info
            .get("cwd")
            .and_then(Value::as_str)
            .map(ToString::to_string),
    })
}

fn text_content(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return (!text.trim().is_empty()).then(|| text.to_string());
    }

    let text = value
        .as_array()?
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .filter(|text| !text.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

/// Grok CLI stores injected context (`<user_info>`, `<system-reminder>`) as
/// ordinary user rows and wraps the real prompt in `<user_query>`.
fn visible_user_text(text: String) -> Option<String> {
    if let Some((_, rest)) = text.split_once("<user_query>") {
        let query = rest.split_once("</user_query>").map_or(rest, |(query, _)| query);
        let query = query.trim();
        return (!query.is_empty()).then(|| query.to_string());
    }
    let trimmed = text.trim_start();
    if trimmed.starts_with("<system-reminder>") || trimmed.starts_with("<user_info>") {
        return None;
    }
    Some(text)
}

fn display_message_from_row(row: &Value) -> Option<DisplayMessage> {
    let row_type = row.get("type")?.as_str()?;
    let (role, model, content) = match row_type {
        "user"
            if row
                .get("synthetic_reason")
                .and_then(Value::as_str)
                .is_none() =>
        {
            (
                "user",
                None,
                DisplayContentBlock::Text {
                    text: visible_user_text(text_content(row.get("content")?)?)?,
                },
            )
        }
        "assistant" => (
            "assistant",
            row.get("model_id")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            DisplayContentBlock::Text {
                text: text_content(row.get("content")?)?,
            },
        ),
        "reasoning" => (
            "assistant",
            None,
            DisplayContentBlock::Reasoning {
                text: text_content(row.get("summary")?)?,
            },
        ),
        _ => return None,
    };

    Some(DisplayMessage {
        uuid: None,
        parent_uuid: None,
        role: role.to_string(),
        timestamp: None,
        model,
        content: vec![content],
    })
}

pub fn parse_all_messages(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    let file =
        fs::File::open(path).map_err(|error| format!("Failed to open Grok session: {error}"))?;
    let mut messages = Vec::new();
    super::common::for_each_utf8_line(BufReader::new(file), |index, line| {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let Some(mut message) = display_message_from_row(&row) else {
            return;
        };
        message.uuid = Some(crate::fork::line_message_id(index, &row));
        messages.push(message);
    })
    .map_err(|error| format!("Failed to read Grok session: {error}"))?;
    Ok(messages)
}

pub(crate) fn parse_navigation_messages(
    path: &Path,
) -> Result<Vec<crate::models::message::NavigationMessage>, String> {
    use crate::models::message::NavigationMessage;

    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut messages = Vec::new();
    super::common::for_each_utf8_line(BufReader::new(file), |index, line| {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let Some(message) = display_message_from_row(&row) else {
            return;
        };
        let mut message = NavigationMessage::from_display(&message);
        message.uuid = Some(crate::fork::line_message_id(index, &row));
        messages.push(message);
    })
    .map_err(|error| error.to_string())?;
    Ok(messages)
}

fn session_entry(dir: &Path) -> Option<SessionIndexEntry> {
    let summary: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("summary.json")).ok()?).ok()?;
    let info = summary.get("info")?;
    let session_id = info.get("id")?.as_str()?.to_string();
    let cwd = info
        .get("cwd")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let file_path = dir.join(CHAT_HISTORY_FILE);

    let messages = parse_all_messages(&file_path).unwrap_or_default();
    let message_count = text_message_count(&messages);
    let first_prompt = first_user_prompt(&messages);

    Some(SessionIndexEntry {
        source: "grok".to_string(),
        session_id,
        file_path: file_path.to_string_lossy().into_owned(),
        first_prompt,
        thread_name: summary
            .get("session_summary")
            .and_then(Value::as_str)
            .filter(|title| !title.trim().is_empty())
            .map(ToString::to_string),
        message_count,
        created: summary
            .get("created_at")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        modified: summary
            .get("updated_at")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        git_branch: None,
        project_path: cwd.clone(),
        is_sidechain: None,
        cwd,
        model_provider: summary
            .get("current_model_id")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        cli_version: None,
        alias: None,
        tags: None,
        status: status_for(message_count),
        ..Default::default()
    })
}

/// Both files of a session directory: a changed title (summary) or a new
/// message (history) rescans it.
fn session_signature(dir: &Path) -> Option<(FileSignature, FileSignature)> {
    Some((
        FileSignature::of(&dir.join("summary.json"))?,
        FileSignature::of(&dir.join(CHAT_HISTORY_FILE))?,
    ))
}

fn reconcile_sessions_cache_with(
    cache: &mut GrokDiskCache,
    dirs: Vec<PathBuf>,
    scan: impl FnMut(&Path) -> Option<SessionIndexEntry>,
) -> bool {
    cache.reconcile(DISK_CACHE_VERSION, dirs, session_signature, scan)
}

fn reconcile_sessions_cache(cache: &mut GrokDiskCache, dirs: Vec<PathBuf>) -> bool {
    reconcile_sessions_cache_with(cache, dirs, session_entry)
}

fn sessions_from_cache(cache: &GrokDiskCache) -> Vec<SessionIndexEntry> {
    cache.values().cloned().collect()
}

pub(crate) fn load_all_sessions() -> Vec<SessionIndexEntry> {
    let mut state = sessions_cache().lock();
    let mut cache = state.take().unwrap_or_else(read_disk_cache);
    if reconcile_sessions_cache(&mut cache, session_dirs()) {
        save_disk_cache(&cache);
    }
    let sessions = sessions_from_cache(&cache);
    *state = Some(cache);
    sessions
}

fn rebuild_all_sessions() -> Vec<SessionIndexEntry> {
    let mut cache = GrokDiskCache::default();
    reconcile_sessions_cache(&mut cache, session_dirs());
    save_disk_cache(&cache);
    let sessions = sessions_from_cache(&cache);
    *sessions_cache().lock() = Some(cache);
    sessions
}

fn projects_from_sessions(sessions: Vec<SessionIndexEntry>) -> Vec<ProjectEntry> {
    group_projects(
        "grok",
        sessions,
        |entry| Some(entry.cwd.clone().unwrap_or_else(|| UNROOTED_PROJECT.to_string())),
        |id, _| {
            if id == UNROOTED_PROJECT {
                ProjectLabel::virtual_bucket(id, id)
            } else {
                ProjectLabel::directory(id)
            }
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
    Ok(projects_from_sessions(rebuild_all_sessions()))
}

pub fn invalidate_sessions_cache() {
    *sessions_cache().lock() = None;
    crate::navigation::clear_cache();
}

fn changed_session_dirs(paths: &[PathBuf]) -> HashSet<PathBuf> {
    paths
        .iter()
        .filter_map(|path| {
            let file_name = path.file_name().and_then(|name| name.to_str());
            if file_name == Some("summary.json") || file_name == Some(CHAT_HISTORY_FILE) {
                path.parent().map(Path::to_path_buf)
            } else if path.join("summary.json").exists() || path.join(CHAT_HISTORY_FILE).exists() {
                Some(path.clone())
            } else {
                None
            }
        })
        .collect()
}

/// Update only changed Grok session directories when the shared snapshot is
/// already warm. A cold snapshot is reconciled lazily against the disk cache.
pub fn invalidate_paths(paths: &[PathBuf]) {
    let changed_dirs = changed_session_dirs(paths);
    for dir in &changed_dirs {
        crate::navigation::clear_cache_for_path(&dir.join(CHAT_HISTORY_FILE));
    }
    if changed_dirs.is_empty() {
        return;
    }

    let snapshot = {
        let mut state = sessions_cache().lock();
        let Some(cache) = state.as_mut() else {
            return;
        };
        for dir in changed_dirs {
            cache.refresh(&dir, session_signature, session_entry);
        }
        cache.clone()
    };
    save_disk_cache(&snapshot);
}

pub fn get_sessions(project_id: &str) -> Result<Vec<SessionIndexEntry>, String> {
    let mut sessions: Vec<_> = load_all_sessions()
        .into_iter()
        .filter(|entry| entry.cwd.as_deref().unwrap_or(UNROOTED_PROJECT) == project_id)
        .collect();
    sessions.sort_by(|left, right| right.modified.cmp(&left.modified));
    Ok(sessions)
}

pub fn refresh_sessions_cache(project_id: &str) -> Result<Vec<SessionIndexEntry>, String> {
    // Project refresh and file watchers rebuild/invalidate the shared snapshot.
    // Reuse it here so one frontend refresh cycle never parses every history twice.
    get_sessions(project_id)
}

pub fn get_invalid_sessions(project_id: &str) -> Result<Vec<SessionIndexEntry>, String> {
    Ok(invalid_only(get_sessions(project_id)?))
}

pub fn delete_project(project_id: &str) -> Result<super::claude::DeleteResult, String> {
    if project_id.is_empty() {
        return Err("Invalid project id".to_string());
    }

    // Each Grok session is its own directory; recycle the whole project as
    // one grouped entry instead of one row per session directory.
    let sessions = get_sessions(project_id)?
        .into_iter()
        .filter(|session| Path::new(&session.file_path).exists())
        .filter_map(|session| {
            let dir = Path::new(&session.file_path).parent()?.to_path_buf();
            Some((vec![dir], session.session_id))
        })
        .collect();
    let result = recycle_project_group("grok", project_id, project_short_name(project_id), sessions);
    invalidate_sessions_cache();
    result
}

pub fn parse_session_messages(
    path: &Path,
    page: usize,
    page_size: usize,
    from_end: bool,
) -> Result<PaginatedMessages, String> {
    super::common::cached_page(path, page, page_size, from_end, parse_all_messages)
}

pub fn parse_messages_range(
    path: &Path,
    start: usize,
    end: usize,
) -> Result<RangeMessages, String> {
    super::common::cached_range(path, start, end, parse_all_messages)
}

// ── Usage (cc-switch rules) ──

const UPDATES_FILE: &str = "updates.jsonl";

/// `sessions/` and `archived_sessions/` under the Grok home.
pub(crate) fn usage_roots() -> Vec<PathBuf> {
    let Some(sessions) = get_sessions_dir() else {
        return Vec::new();
    };
    let archived = sessions.parent().map(|home| home.join("archived_sessions"));
    std::iter::once(sessions).chain(archived).collect()
}

/// Project/session ids of a session directory, from its `summary.json`.
fn usage_session_ref(dir: &Path) -> Option<crate::transcript_stats::SessionRef> {
    let updates = dir.join(UPDATES_FILE);
    if !updates.is_file() {
        return None;
    }
    let info = fs::read_to_string(dir.join("summary.json"))
        .ok()
        .and_then(|content| serde_json::from_str::<Value>(&content).ok())
        .and_then(|summary| summary.get("info").cloned());
    let text = |key: &str| {
        info.as_ref()
            .and_then(|info| info.get(key))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
    };
    Some(crate::transcript_stats::SessionRef {
        project_id: text("cwd").unwrap_or_else(|| UNROOTED_PROJECT.to_string()),
        session_id: text("id")
            .or_else(|| dir.file_name()?.to_str().map(ToString::to_string))?,
        file_path: dir.join(CHAT_HISTORY_FILE).to_string_lossy().into_owned(),
        usage_paths: vec![updates],
    })
}

/// Every session (live or archived) that recorded usage.
pub(crate) fn usage_sessions() -> Vec<crate::transcript_stats::SessionRef> {
    usage_roots()
        .iter()
        .filter_map(|root| fs::read_dir(root).ok())
        .flat_map(|projects| projects.flatten())
        .filter_map(|project| fs::read_dir(project.path()).ok())
        .flat_map(|sessions| sessions.flatten())
        .filter_map(|session| usage_session_ref(&session.path()))
        .collect()
}

pub(crate) fn usage_session_for_file(
    chat_history: &Path,
) -> Option<crate::transcript_stats::SessionRef> {
    let mut session = usage_session_ref(chat_history.parent()?)?;
    session.file_path = chat_history.to_string_lossy().into_owned();
    Some(session)
}

/// Requests from a session's `updates.jsonl`. Each `turn_completed` event
/// (`_x.ai/session/update`) carries that user prompt's own totals per model
/// in `usage.modelUsage` — billed at face value, never diffed against the
/// previous turn, and the next turn starts from zero. `inputTokens` includes
/// `cachedReadTokens`; `reasoningTokens` is already inside `outputTokens`.
/// The CLI's own cost (`costUsdTicks`, 1 tick = 1e-10 USD) is preferred; a
/// re-written event for the same prompt and model replaces the earlier one.
pub(crate) fn transcript_usage(
    path: &Path,
) -> Result<Vec<crate::transcript_stats::TranscriptUsage>, String> {
    use crate::models::pricing::TokenCounts;
    use crate::transcript_stats::TranscriptUsage;

    let file = fs::File::open(path).map_err(|error| format!("Failed to open Grok usage: {error}"))?;
    let mut usage: Vec<TranscriptUsage> = Vec::new();
    let mut index_by_key: HashMap<(String, String), usize> = HashMap::new();

    for (line_index, line) in BufReader::new(file).lines().enumerate() {
        let Ok(line) = line else { continue };
        if !line.contains("\"usage\"") {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if record.get("method").and_then(Value::as_str) != Some("_x.ai/session/update") {
            continue;
        }
        let update = record.get("params").and_then(|params| params.get("update"));
        // Only turn totals; other updates that happen to carry usage would
        // double-count a turn in progress.
        let kind = update
            .and_then(|update| update.get("sessionUpdate"))
            .and_then(Value::as_str);
        if kind.is_some_and(|kind| kind != "turn_completed") {
            continue;
        }
        let Some(turn) = update
            .and_then(|update| update.get("usage"))
            .filter(|usage| usage.is_object())
        else {
            continue;
        };
        let Some(timestamp) = super::common::rfc3339_from_json(record.get("timestamp")) else {
            continue;
        };
        let prompt = update
            .and_then(|update| update.get("prompt_id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map_or_else(|| format!("line{line_index}"), ToString::to_string);
        let turn_partial = turn.get("costIsPartial").and_then(Value::as_bool).unwrap_or(false);

        let mut per_model: Vec<(String, &Value)> = turn
            .get("modelUsage")
            .and_then(Value::as_object)
            .map(|models| models.iter().map(|(model, counters)| (model.clone(), counters)).collect())
            .unwrap_or_default();
        if per_model.is_empty() {
            per_model.push(("unknown".to_string(), turn));
        }
        per_model.sort_by(|left, right| left.0.cmp(&right.0));

        for (model, counters) in per_model {
            let number = |key: &str| counters.get(key).and_then(Value::as_u64).unwrap_or(0);
            let input = number("inputTokens");
            let cached = number("cachedReadTokens").min(input);
            let output = number("outputTokens");
            if input == 0 && output == 0 {
                continue;
            }
            let ticks = number("costUsdTicks");
            let entry = TranscriptUsage {
                message_uuid: None,
                timestamp: timestamp.clone(),
                tokens: TokenCounts {
                    input: input - cached,
                    cache_read: cached,
                    output,
                    ..TokenCounts::default()
                },
                reported_cost_usd: (ticks > 0).then_some(ticks as f64 / 1e10),
                reported_cost_partial: turn_partial
                    || counters.get("costIsPartial").and_then(Value::as_bool).unwrap_or(false),
                duration_ms: Some(number("apiDurationMs")).filter(|ms| *ms > 0),
                model: model.clone(),
                dedup_key: None,
            };
            match index_by_key.get(&(prompt.clone(), model.clone())) {
                Some(&index) => usage[index] = entry,
                None => {
                    index_by_key.insert((prompt.clone(), model), usage.len());
                    usage.push(entry);
                }
            }
        }
    }
    Ok(usage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn write_session(dir: &Path, id: &str, cwd: &str, text: Option<&str>) {
        fs::create_dir_all(dir).unwrap();
        let summary = serde_json::json!({
            "info": { "id": id, "cwd": cwd },
            "created_at": "2026-08-27T00:00:00Z",
            "updated_at": "2026-08-27T00:00:00Z"
        });
        fs::write(dir.join("summary.json"), summary.to_string()).unwrap();
        let history = text
            .map(|text| serde_json::json!({ "type": "user", "content": text }).to_string())
            .unwrap_or_default();
        fs::write(dir.join(CHAT_HISTORY_FILE), history).unwrap();
    }

    #[test]
    fn parses_visible_history_and_paginates_from_end() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ai-session-viewer-grok-{}-{unique}.jsonl",
            std::process::id()
        ));
        let rows = [
            serde_json::json!({"type":"system","content":"hidden"}),
            serde_json::json!({"type":"user","content":[{"type":"text","text":"hello"}]}),
            serde_json::json!({"type":"user","content":[{"type":"text","text":"hidden"}],"synthetic_reason":"system_reminder"}),
            serde_json::json!({"type":"reasoning","summary":[{"type":"summary_text","text":"thinking"}]}),
            serde_json::json!({"type":"assistant","content":"world","model_id":"grok-test"}),
        ];
        fs::write(
            &path,
            rows.iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();

        assert_eq!(text_message_count(&parse_all_messages(&path).unwrap()), 2);
        let page = parse_session_messages(&path, 0, 2, true).unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.messages.len(), 2);
        assert!(page.has_more);

        fs::remove_file(path).unwrap();
    }

    #[test]
    fn hides_injected_context_and_unwraps_user_query() {
        let row = |text: &str| serde_json::json!({"type":"user","content":[{"type":"text","text":text}]});
        assert!(display_message_from_row(&row("<user_info>\nOS: windows\n</user_info>")).is_none());
        assert!(display_message_from_row(&row("\n\n<system-reminder>\nctx\n</system-reminder>")).is_none());
        let message = display_message_from_row(&row("<user_query>\n只回复 ok\n</user_query>")).unwrap();
        assert!(matches!(&message.content[0], DisplayContentBlock::Text { text } if text == "只回复 ok"));
    }

    #[test]
    fn project_count_excludes_empty_sessions() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ai-session-viewer-grok-project-count-{}-{unique}",
            std::process::id()
        ));
        let empty = root.join("empty");
        let valid = root.join("valid");
        let cwd = r"C:\projects\grok-count-test";
        write_session(&empty, "empty", cwd, None);
        write_session(&valid, "valid", cwd, Some("有效会话"));

        let projects = projects_from_sessions(vec![
            session_entry(&empty).unwrap(),
            session_entry(&valid).unwrap(),
        ]);

        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].session_count, 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reconcile_reuses_unchanged_sessions_and_rescans_only_changes() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ai-session-viewer-grok-cache-{}-{unique}",
            std::process::id()
        ));
        let first = root.join("first");
        let second = root.join("second");
        write_session(&first, "first", r"C:\projects\first", Some("one"));
        write_session(&second, "second", r"C:\projects\second", Some("two"));
        let dirs = vec![first.clone(), second.clone()];

        let mut cache = GrokDiskCache::default();
        assert!(reconcile_sessions_cache(&mut cache, dirs.clone()));
        assert_eq!(cache.entries.len(), 2);

        let mut scans = 0;
        let changed = reconcile_sessions_cache_with(&mut cache, dirs.clone(), |dir| {
            scans += 1;
            session_entry(dir)
        });
        assert!(!changed);
        assert_eq!(scans, 0);

        fs::write(
            first.join(CHAT_HISTORY_FILE),
            serde_json::json!({ "type": "user", "content": "changed" }).to_string(),
        )
        .unwrap();
        filetime::set_file_mtime(
            first.join(CHAT_HISTORY_FILE),
            filetime::FileTime::from_unix_time(2_000_000_000, 0),
        )
        .unwrap();

        scans = 0;
        let changed = reconcile_sessions_cache_with(&mut cache, dirs, |dir| {
            scans += 1;
            session_entry(dir)
        });
        assert!(changed);
        assert_eq!(scans, 1);

        fs::remove_dir_all(&second).unwrap();
        scans = 0;
        let changed = reconcile_sessions_cache_with(&mut cache, vec![first], |dir| {
            scans += 1;
            session_entry(dir)
        });
        assert!(changed);
        assert_eq!(scans, 0);
        assert_eq!(cache.entries.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn turn_completed_usage_is_billed_at_face_value_per_model() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("asv-grok-updates-{unique}.jsonl"));
        let turn = |prompt: &str, input: u64, cached: u64, output: u64, ticks: u64| {
            serde_json::json!({
                "timestamp": 1_795_943_287,
                "method": "_x.ai/session/update",
                "params": {"update": {"sessionUpdate": "turn_completed", "prompt_id": prompt, "usage": {
                    "modelUsage": {"grok-4.5-build": {
                        "inputTokens": input, "outputTokens": output, "cachedReadTokens": cached,
                        "reasoningTokens": 3, "apiDurationMs": 5342, "costUsdTicks": ticks
                    }}
                }}}
            })
        };
        let rows = [
            turn("p1", 16632, 0, 104, 338_880_000),
            // Identical second turn: a second real request, not a snapshot.
            turn("p2", 16632, 0, 104, 338_880_000),
            serde_json::json!({"method": "_x.ai/session/update", "timestamp": 1_795_943_300,
                "params": {"update": {"sessionUpdate": "agent_message_chunk", "usage": {"inputTokens": 9}}}}),
            // A re-written event for p2 replaces the earlier one.
            turn("p2", 20000, 4000, 200, 0),
        ];
        fs::write(&path, rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();

        let usage = transcript_usage(&path).unwrap();
        assert_eq!(usage.len(), 2);
        assert_eq!(usage[0].model, "grok-4.5-build");
        assert_eq!(usage[0].tokens.input, 16632);
        assert!((usage[0].reported_cost_usd.unwrap() - 0.033888).abs() < 1e-12);
        assert_eq!(usage[0].duration_ms, Some(5342));
        assert_eq!(usage[0].timestamp, "2026-11-29T09:08:07.000Z");
        assert_eq!((usage[1].tokens.input, usage[1].tokens.cache_read), (16000, 4000));
        assert_eq!(usage[1].reported_cost_usd, None);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn skips_invalid_utf8_lines_without_dropping_later_messages() {
        let path = std::env::temp_dir().join(format!("asv-grok-utf8-{}.jsonl", uuid::Uuid::new_v4()));
        let mut raw = Vec::new();
        raw.extend_from_slice(b"{\"type\":\"user\",\"content\":\"first\"}\n");
        raw.extend_from_slice(b"\xff\xfe bad utf8\n");
        raw.extend_from_slice(b"{\"type\":\"assistant\",\"content\":\"second\"}\n");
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
