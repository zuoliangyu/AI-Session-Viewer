use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};

mod usage_cache;

use chrono_tz::Tz;
use parking_lot::Mutex;
use rayon::prelude::*;
use serde_json::Value;

use super::common::{system_time_rfc3339, truncate_ellipsis};
use crate::parser::path_encoder::short_name_from_path;

use crate::models::message::{DisplayContentBlock, DisplayMessage, PaginatedMessages};
use crate::models::project::ProjectEntry;
use crate::models::session::{SessionIndexEntry, SessionStatus};
use crate::models::stats::TokenUsageSummary;
use crate::state::{
    clear_message_cache, clear_message_cache_for_path, file_modified_key, get_cached_full_messages,
    get_cached_page, paginate_from_range, store_full_messages, store_partial_messages,
    tail_window_len,
};

// Bumped to 3 in v2.12.1 to invalidate stale caches built by v2.12.0 and
// earlier — those builds' `extract_session_meta` only scanned the first 5
// JSONL lines and had a too-narrow `is_interactive` allowlist, so projects
// whose `session_meta` row landed past line 5 (or whose `source` field was
// anything other than "cli" / "vscode") silently dropped out of the project
// list. Bumping the version number forces a full rescan on first launch of
// 2.12.1 so the fix actually takes effect without users having to delete
// the cache file by hand.
// Bumped to 5: added the parallel `file_index` (path → session_meta + mtime)
// shared by the project list, session list and invalid-session scans, and
// dropped the old per-project session_count reconciliation. Old caches lack
// the index and use stale semantics, so force a clean rebuild.
// Bumped to 6: session list entries now carry `thread_name` read from
// `~/.codex/session_index.jsonl` (Codex Desktop's human-readable thread title,
// preferred over first_prompt for display). Old cached session lists predate
// the field, so force a rebuild to populate it on first launch of this build.
// Bumped to 7: `file_index` now stores `originator`, used to bucket Codex
// Desktop's synthetic per-chat scratch workspaces (`…/Codex/<date>/<slug>`)
// into a `<codex-direct>/DATE` "直连对话" virtual project. Old indexes lack the
// field, so force a rebuild.
// Bumped to 8: `file_index` now stores a nanosecond mtime key and is reconciled
// against the sessions directory once per process. This picks up rollout files
// created, changed or deleted while AI Session Viewer was not running.
// Bumped to 9: each indexed interactive rollout also stores its visibility
// summary, so project counts and session lists reuse the same mtime-validated
// scan instead of reopening unchanged files.
const DISK_CACHE_VERSION: u32 = 9;
// Session entries before v1 marked every existing rollout as valid. Keep this
// separate from the file-index version so upgrading only drops derived session
// lists instead of forcing an expensive full metadata re-index.
const SESSION_CACHE_VERSION: u32 = 1;

/// Sentinel prefix for project IDs synthesized from sessions with no cwd.
/// Format: `<codex-unrooted>/YYYY-MM-DD`. The angle brackets are invalid in
/// Windows paths, so this can't collide with a real cwd. The Tauri/Axum
/// layers pass project IDs through as opaque strings, so no plumbing changes
/// are required beyond the codex provider itself.
const UNROOTED_PREFIX: &str = "<codex-unrooted>/";

pub fn virtual_project_id(date: &str) -> String {
    format!("{UNROOTED_PREFIX}{date}")
}

pub fn parse_virtual_project_id(id: &str) -> Option<&str> {
    id.strip_prefix(UNROOTED_PREFIX)
}

/// Sentinel prefix for project IDs that bucket Codex Desktop's "direct chat"
/// sessions by date. Codex Desktop creates a throwaway scratch workspace per
/// chat at `…/Codex/<YYYY-MM-DD…>/<slug>`, so each chat would otherwise surface
/// as its own cryptically-named project ("app", "wo-2", "j", …). We collapse
/// them into one `<codex-direct>/YYYY-MM-DD` virtual project per day. Same
/// opaque-string handling as `UNROOTED_PREFIX`.
const DIRECT_PREFIX: &str = "<codex-direct>/";

pub fn direct_project_id(date: &str) -> String {
    format!("{DIRECT_PREFIX}{date}")
}

pub fn parse_direct_project_id(id: &str) -> Option<&str> {
    id.strip_prefix(DIRECT_PREFIX)
}

/// Leading `YYYY-MM-DD` of a path segment (Codex date folders look like
/// `2026-06-24` or `2026-04-22-new-chat`). `None` if it doesn't start with one.
fn leading_date(seg: &str) -> Option<String> {
    let b = seg.as_bytes();
    let ok = b.len() >= 10
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit);
    ok.then(|| seg[..10].to_string())
}

/// If this file is a Codex Desktop "direct chat" — `originator == "Codex
/// Desktop"` AND a cwd shaped like `…/Codex/<date>/…` (or `…/Codex/<date>`) —
/// return its date bucket. Real projects opened in Codex Desktop share the same
/// originator but don't live under the `Codex/<date>` scratch tree, so the path
/// shape is what disambiguates.
fn direct_chat_date_for_cwd(cwd: &str, originator: Option<&str>) -> Option<String> {
    if originator != Some("Codex Desktop") || cwd.is_empty() {
        return None;
    }
    let segs: Vec<&str> = cwd.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    for (i, seg) in segs.iter().enumerate() {
        if seg.eq_ignore_ascii_case("Codex") {
            if let Some(date) = segs.get(i + 1).and_then(|next| leading_date(next)) {
                return Some(date);
            }
        }
    }
    None
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct CodexDiskCache {
    version: u32,
    #[serde(default)]
    session_cache_version: u32,
    #[serde(default)]
    projects: Option<CachedProjects>,
    #[serde(default)]
    sessions_by_project: HashMap<String, CachedSessions>,
    /// One entry per rollout file (session metadata, visibility summary and
    /// file timestamps), built once via a parallel scan and reused by the
    /// project list, session list and invalid-session scans.
    #[serde(default)]
    file_index: Option<Vec<CodexFileMeta>>,
}

/// Persistent per-file record. The mtime key validates both the session metadata
/// and visibility summary, so unchanged rollouts never need to be reopened.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct CodexFileMeta {
    path: String,
    #[serde(default)]
    modified_key: u64,
    id: String,
    cwd: String,
    cli_version: Option<String>,
    model_provider: Option<String>,
    git_branch: Option<String>,
    is_interactive: bool,
    #[serde(default)]
    originator: Option<String>,
    date: Option<String>,
    modified: Option<String>,
    created: Option<String>,
    first_prompt: Option<String>,
    message_count: u32,
    status: SessionStatus,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct CachedProjects {
    entries: Vec<ProjectEntry>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct CachedSessions {
    entries: Vec<SessionIndexEntry>,
}

fn disk_cache_path() -> Option<PathBuf> {
    crate::app_dir::cache_file("codex-list-cache.json")
}

fn read_disk_cache() -> CodexDiskCache {
    let Some(mut cache) = disk_cache_path()
        .and_then(|path| crate::app_dir::read_json_cache::<CodexDiskCache>(&path))
        .filter(|cache| cache.version == DISK_CACHE_VERSION)
    else {
        return CodexDiskCache::default();
    };

    if cache.session_cache_version != SESSION_CACHE_VERSION {
        cache.session_cache_version = SESSION_CACHE_VERSION;
        cache.sessions_by_project.clear();
    }

    if let Some(index) = cache.file_index.take() {
        let (index, changed) = reconcile_file_index(index, scan_all_session_files());
        cache.file_index = Some(index);
        if changed {
            cache.projects = None;
            cache.sessions_by_project.clear();
        }
    }

    cache
}

fn cache_state() -> &'static Mutex<CodexDiskCache> {
    static CACHE_STATE: OnceLock<Mutex<CodexDiskCache>> = OnceLock::new();
    CACHE_STATE.get_or_init(|| Mutex::new(read_disk_cache()))
}

fn file_index_build_lock() -> &'static Mutex<()> {
    static BUILD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    BUILD_LOCK.get_or_init(|| Mutex::new(()))
}

fn get_or_build_singleflight<T, C, B, S>(lock: &Mutex<()>, mut cached: C, build: B, store: S) -> T
where
    C: FnMut() -> Option<T>,
    B: FnOnce() -> T,
    S: FnOnce(&T),
{
    if let Some(value) = cached() {
        return value;
    }

    let _guard = lock.lock();
    if let Some(value) = cached() {
        return value;
    }

    let value = build();
    store(&value);
    value
}

fn save_disk_cache(cache: &CodexDiskCache) {
    if let Some(path) = disk_cache_path() {
        let _ = crate::app_dir::write_json_cache(&path, cache);
    }
}

fn cached_projects() -> Option<Vec<ProjectEntry>> {
    cache_state()
        .lock()
        .projects
        .as_ref()
        .map(|cached| cached.entries.clone())
}

fn store_projects(entries: &[ProjectEntry]) {
    let cache = {
        let mut cache = cache_state().lock();
        cache.version = DISK_CACHE_VERSION;
        cache.session_cache_version = SESSION_CACHE_VERSION;
        cache.projects = Some(CachedProjects {
            entries: entries.to_vec(),
        });
        cache.clone()
    };
    save_disk_cache(&cache);
}

fn cached_project_sessions(cwd: &str) -> Option<Vec<SessionIndexEntry>> {
    cache_state()
        .lock()
        .sessions_by_project
        .get(cwd)
        .map(|cached| cached.entries.clone())
}

fn cached_file_index() -> Option<Vec<CodexFileMeta>> {
    cache_state().lock().file_index.clone()
}

fn store_file_index(index: &[CodexFileMeta]) {
    let cache = {
        let mut cache = cache_state().lock();
        cache.version = DISK_CACHE_VERSION;
        cache.session_cache_version = SESSION_CACHE_VERSION;
        cache.file_index = Some(index.to_vec());
        cache.clone()
    };
    save_disk_cache(&cache);
}

fn store_project_sessions(cwd: &str, entries: &[SessionIndexEntry]) {
    let cache = {
        let mut cache = cache_state().lock();
        cache.version = DISK_CACHE_VERSION;
        cache.session_cache_version = SESSION_CACHE_VERSION;
        cache.sessions_by_project.insert(
            cwd.to_string(),
            CachedSessions {
                entries: entries.to_vec(),
            },
        );
        cache.clone()
    };
    save_disk_cache(&cache);
}

fn clear_disk_cache() {
    if let Some(path) = disk_cache_path() {
        let _ = fs::remove_file(path);
    }
}

pub fn invalidate_sessions_cache() {
    let _guard = file_index_build_lock().lock();
    *cache_state().lock() = CodexDiskCache::default();
    clear_message_cache();
    clear_disk_cache();
    usage_cache::prune_missing();
}

/// Maximum size for text content blocks sent to frontend (20KB)
const MAX_TEXT_BLOCK_SIZE: usize = 20_000;
/// Maximum size for tool output blocks sent to frontend (30KB)
const MAX_OUTPUT_BLOCK_SIZE: usize = 30_000;
/// Maximum size for function call arguments (10KB)
const MAX_ARGS_SIZE: usize = 10_000;

// ── Directory scanning ──

/// `$CODEX_HOME`, else `~/.codex`.
pub fn get_codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".codex")))
}

pub fn get_sessions_dir() -> Option<PathBuf> {
    get_codex_home().map(|h| h.join("sessions"))
}

/// `~/.codex/session_index.jsonl` — Codex Desktop's index of human-readable
/// thread titles, one JSON object per line: `{ "id", "thread_name", "updated_at" }`.
fn session_index_path() -> Option<PathBuf> {
    get_codex_home().map(|h| h.join("session_index.jsonl"))
}

/// Build a `session_id → thread_name` map from `session_index.jsonl`. Read once
/// per session-list build and looked up per entry. Missing file / blank titles
/// are simply absent from the map (callers fall back to `first_prompt`). Cheap:
/// one small file, line-by-line, no full rollout reads.
pub fn load_thread_names() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(path) = session_index_path() else {
        return map;
    };
    let Ok(file) = fs::File::open(&path) else {
        return map;
    };
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { continue };
        let trimmed = line.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let id = row.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let name = row
            .get("thread_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if !id.is_empty() && !name.is_empty() {
            // Last write wins: later lines in the index are newer.
            map.insert(id.to_string(), name.to_string());
        }
    }
    map
}

pub fn scan_all_session_files() -> Vec<PathBuf> {
    let sessions_dir = match get_sessions_dir() {
        Some(d) if d.exists() => d,
        _ => return Vec::new(),
    };

    let mut files: Vec<PathBuf> = Vec::new();

    let year_dirs = match fs::read_dir(&sessions_dir) {
        Ok(d) => d,
        Err(_) => return files,
    };

    for year_entry in year_dirs.flatten() {
        let year_path = year_entry.path();
        if !year_path.is_dir() {
            continue;
        }
        let month_dirs = match fs::read_dir(&year_path) {
            Ok(d) => d,
            Err(_) => continue,
        };
        for month_entry in month_dirs.flatten() {
            let month_path = month_entry.path();
            if !month_path.is_dir() {
                continue;
            }
            let day_dirs = match fs::read_dir(&month_path) {
                Ok(d) => d,
                Err(_) => continue,
            };
            for day_entry in day_dirs.flatten() {
                let day_path = day_entry.path();
                if !day_path.is_dir() {
                    continue;
                }
                let jsonl_files = match fs::read_dir(&day_path) {
                    Ok(d) => d,
                    Err(_) => continue,
                };
                for file_entry in jsonl_files.flatten() {
                    let file_path = file_entry.path();
                    if file_path.extension().map(|e| e == "jsonl").unwrap_or(false) {
                        files.push(file_path);
                    }
                }
            }
        }
    }

    files
}

/// Empty date directories younger than this may be about to receive a rollout.
const EMPTY_DIR_MIN_AGE_SECS: u64 = 300;

fn is_recently_modified(path: &Path, min_age_secs: u64) -> bool {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .and_then(|modified| {
            std::time::SystemTime::now()
                .duration_since(modified)
                .map_err(|error| std::io::Error::other(error.to_string()))
        })
        .map(|age| age.as_secs() < min_age_secs)
        .unwrap_or(true)
}

fn is_dir_entry(entry: &fs::DirEntry) -> bool {
    entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false)
}

fn is_empty_dir(path: &Path) -> bool {
    fs::read_dir(path)
        .map(|mut entries| entries.next().is_none())
        .unwrap_or(false)
}

fn date_component_value(path: &Path, width: usize, min: u32, max: u32) -> Option<u32> {
    let value = path.file_name().and_then(|name| name.to_str())?;
    if value.len() != width || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value
        .parse::<u32>()
        .ok()
        .filter(|number| (min..=max).contains(number))
}

fn is_valid_codex_date(year: u32, month: u32, day: u32) -> bool {
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100)) => {
            29
        }
        2 => 28,
        _ => return false,
    };
    (1..=max_day).contains(&day)
}

/// `(year, month)` pairs Codex may be writing into right now (local and UTC
/// calendars can differ around midnight); their parent directories are kept
/// even when empty.
fn active_months() -> [(u32, u32); 2] {
    use chrono::Datelike;
    let local = chrono::Local::now();
    let utc = chrono::Utc::now();
    [
        (local.year() as u32, local.month()),
        (utc.year() as u32, utc.month()),
    ]
}

/// Remove empty `YYYY/MM/DD` directories older than `min_age_secs`, then the
/// `YYYY/MM` and `YYYY` directories that became empty (except the active
/// months). Returns how many directories were removed. `fs::remove_dir`
/// refuses non-empty directories, so a rollout written in the meantime is
/// never lost.
fn remove_empty_session_dirs(root: &Path, min_age_secs: u64, active: &[(u32, u32)]) -> usize {
    let mut removed = 0usize;
    let Ok(years) = fs::read_dir(root) else {
        return removed;
    };
    for year in years.flatten() {
        let year_path = year.path();
        let Some(year_number) = date_component_value(&year_path, 4, 1, 9999) else {
            continue;
        };
        if !is_dir_entry(&year) {
            continue;
        }
        let Ok(months) = fs::read_dir(&year_path) else {
            continue;
        };
        for month in months.flatten() {
            let month_path = month.path();
            let Some(month_number) = date_component_value(&month_path, 2, 1, 12) else {
                continue;
            };
            if !is_dir_entry(&month) {
                continue;
            }
            let Ok(days) = fs::read_dir(&month_path) else {
                continue;
            };
            for day in days.flatten() {
                let day_path = day.path();
                let Some(day_number) = date_component_value(&day_path, 2, 1, 31) else {
                    continue;
                };
                if is_dir_entry(&day)
                    && is_valid_codex_date(year_number, month_number, day_number)
                    && is_empty_dir(&day_path)
                    && !is_recently_modified(&day_path, min_age_secs)
                    && fs::remove_dir(&day_path).is_ok()
                {
                    removed += 1;
                }
            }
            if !active.contains(&(year_number, month_number))
                && is_empty_dir(&month_path)
                && fs::remove_dir(&month_path).is_ok()
            {
                removed += 1;
            }
        }
        if !active.iter().any(|(year, _)| *year == year_number)
            && is_empty_dir(&year_path)
            && fs::remove_dir(&year_path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// Scan the Codex date tree for empty directories left behind after rollout
/// files were archived or deleted, and remove them. They hold no data, so
/// they're deleted directly instead of cluttering the recycle bin with one
/// entry per directory. Non-empty directories are never touched.
pub fn cleanup_all_orphan_dirs() -> Result<usize, String> {
    let sessions_dir =
        get_sessions_dir().ok_or_else(|| "Cannot find Codex sessions directory".to_string())?;
    if !sessions_dir.exists() {
        return Ok(0);
    }
    Ok(remove_empty_session_dirs(
        &sessions_dir,
        EMPTY_DIR_MIN_AGE_SECS,
        &active_months(),
    ))
}


pub(crate) fn extract_date_from_path(path: &Path) -> Option<String> {
    let components: Vec<&str> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();

    let len = components.len();
    if len >= 4 {
        let day = components[len - 2];
        let month = components[len - 3];
        let year = components[len - 4];

        if year.len() == 4
            && year.chars().all(|c| c.is_ascii_digit())
            && month.len() <= 2
            && month.chars().all(|c| c.is_ascii_digit())
            && day.len() <= 2
            && day.chars().all(|c| c.is_ascii_digit())
        {
            return Some(format!("{}-{:0>2}-{:0>2}", year, month, day));
        }
    }
    None
}

// ── Session metadata ──

pub struct SessionMeta {
    pub id: String,
    pub cwd: String,
    pub cli_version: Option<String>,
    pub model_provider: Option<String>,
    pub git_branch: Option<String>,
    /// Session source: "cli", "vscode", "exec", "mcp", or an object for "subagent".
    /// Only "cli" and "vscode" are interactive sessions that should be shown to users.
    pub is_interactive: bool,
    /// Who created the session, e.g. "Codex Desktop". Used to detect Codex
    /// Desktop's synthetic per-chat scratch workspaces (`…/Codex/<date>/<slug>`)
    /// so they can be bucketed into a "直连对话" virtual project by date.
    pub originator: Option<String>,
}

/// How far into a rollout file we'll scan looking for the `session_meta`
/// row. Most rollouts have it on line 1, but newer codex builds and the
/// app-server can prepend a handful of housekeeping rows. Reading a few
/// dozen lines up front is cheap and avoids "session is searchable but
/// missing from the project list" mismatches.
const SESSION_META_SCAN_LINES: usize = 50;

pub fn extract_session_meta(path: &Path) -> Option<SessionMeta> {
    let file = fs::File::open(path).ok()?;
    let reader = BufReader::new(file);

    for line in reader.lines().take(SESSION_META_SCAN_LINES) {
        let line = match line {
            Ok(l) => l,
            Err(_) => continue,
        };
        // Strip a UTF-8 BOM that can sneak in if a tool re-wrote the file
        // through a Windows text editor; serde_json would otherwise fail
        // on the leading `\u{feff}`.
        let trimmed = line.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            continue;
        }

        let row: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };

        let row_type = row.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if row_type == "session_meta" {
            if let Some(payload) = row.get("payload") {
                let id = payload
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let cwd = payload
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let cli_version = payload
                    .get("cli_version")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let model_provider = payload
                    .get("model_provider")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let git_branch = payload
                    .get("git")
                    .and_then(|g| g.get("branch"))
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let originator = payload
                    .get("originator")
                    .and_then(|v| v.as_str())
                    .map(String::from);

                // Use a *blocklist* rather than an allowlist for the
                // `source` field. Anything we know is non-interactive
                // (`exec`, `mcp`, the `subagent` object) gets hidden from
                // the project list, but new/unknown source names default
                // to "interactive" so the user still sees them. This
                // matches the global-search behaviour, which always
                // indexes the file — keeping the two views in sync.
                let is_interactive = match payload.get("source") {
                    Some(Value::String(s)) => {
                        let s = s.as_str();
                        s != "exec" && s != "mcp"
                    }
                    Some(Value::Object(_)) => false, // subagent object
                    _ => true,                       // missing / unknown shape → assume interactive
                };

                return Some(SessionMeta {
                    id,
                    cwd,
                    cli_version,
                    model_provider,
                    git_branch,
                    is_interactive,
                    originator,
                });
            }
        }
    }
    None
}

// ── Single-pass file scan ──

#[derive(Default)]
struct SessionFileScan {
    first_prompt: Option<String>,
    message_count: u32,
    has_visible_activity: bool,
}

impl SessionFileScan {
    fn status(&self) -> SessionStatus {
        if self.has_visible_activity {
            SessionStatus::Valid
        } else {
            SessionStatus::Empty
        }
    }
}

/// Read a session JSONL file once and extract meta + first_prompt + message count.
fn scan_session_file(path: &Path) -> SessionFileScan {
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(_) => {
            return SessionFileScan {
                first_prompt: None,
                message_count: 0,
                has_visible_activity: false,
            }
        }
    };
    let reader = BufReader::new(file);

    let mut first_prompt: Option<String> = None;
    let mut message_count: u32 = 0;
    let mut has_visible_activity = false;
    let mut meta_found = false;

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => continue,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Fast path: count messages without JSON parsing
        if first_prompt.is_some() && meta_found {
            // Only need message count from here — use cheap string check
            if (trimmed.contains("\"type\":\"response_item\"")
                || trimmed.contains("\"type\": \"response_item\""))
                && (trimmed.contains("\"type\":\"message\"")
                    || trimmed.contains("\"type\": \"message\""))
                && !trimmed.contains("\"developer\"")
                && !trimmed.contains("\"system\"")
            {
                message_count += 1;
                has_visible_activity = true;
            }
            continue;
        }

        // Need to parse JSON for meta or first_prompt
        let row: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let row_type = row.get("type").and_then(|v| v.as_str()).unwrap_or("");

        if !meta_found && row_type == "session_meta" {
            meta_found = true;
            continue;
        }

        if row_type == "response_item" {
            if let Some(payload) = row.get("payload") {
                let payload_type = payload.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if payload_type == "message" {
                    let role = payload.get("role").and_then(|v| v.as_str()).unwrap_or("");
                    if role != "developer" && role != "system" {
                        if first_prompt.is_none() && role == "user" {
                            first_prompt = extract_first_prompt_text(payload)
                                .map(|text| truncate_ellipsis(&text, 200));
                        }
                        if !extract_message_content(payload).is_empty() {
                            message_count += 1;
                            has_visible_activity = true;
                        }
                    }
                } else {
                    let has_visible_content = match payload_type {
                        "function_call" => payload
                            .get("name")
                            .and_then(|value| value.as_str())
                            .is_some_and(|name| !name.trim().is_empty()),
                        "function_call_output" => {
                            payload.get("output").is_some_and(value_has_visible_content)
                        }
                        "reasoning" => extract_reasoning_text(payload)
                            .is_some_and(|text| !text.trim().is_empty()),
                        _ => false,
                    };
                    if has_visible_content {
                        has_visible_activity = true;
                    }
                }
            }
        }
    }

    SessionFileScan {
        first_prompt,
        message_count,
        has_visible_activity,
    }
}

fn extract_first_prompt_text(payload: &Value) -> Option<String> {
    let content = payload.get("content")?.as_array()?;
    for item in content {
        let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if item_type == "input_text" || item_type == "text" {
            let text = item.get("text").and_then(|v| v.as_str())?;
            if !text.trim().is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

/// Visible text of a Codex `reasoning` item.
///
/// Rollouts store it as `summary: [{"type":"summary_text","text":"…"}, …]`;
/// older logs used a `text` field or plain strings. Every part is joined,
/// and items without readable text yield `None` rather than raw JSON.
fn extract_reasoning_text(payload: &Value) -> Option<String> {
    fn part_text(part: &Value) -> Option<&str> {
        part.as_str()
            .or_else(|| part.get("text").and_then(Value::as_str))
    }

    let value = payload.get("text").or_else(|| payload.get("summary"))?;
    let text = match value.as_array() {
        Some(parts) => parts
            .iter()
            .filter_map(part_text)
            .collect::<Vec<&str>>()
            .join("\n"),
        None => part_text(value)?.to_string(),
    };
    (!text.trim().is_empty()).then_some(text)
}

fn value_has_visible_content(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}


/// Read one rollout file's `session_meta` + timestamps into an index entry.
/// `None` when the file has no `session_meta` row (or can't be read).
fn file_meta_for(path: &Path) -> Option<CodexFileMeta> {
    let meta = extract_session_meta(path)?;
    let scan = if meta.is_interactive {
        scan_session_file(path)
    } else {
        SessionFileScan::default()
    };
    let status = scan.status();
    let file_meta = fs::metadata(path).ok();
    let modified = file_meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .map(system_time_rfc3339);
    let created = file_meta
        .as_ref()
        .and_then(|m| m.created().ok())
        .map(system_time_rfc3339);
    Some(CodexFileMeta {
        path: path.to_string_lossy().to_string(),
        modified_key: file_modified_key(path).unwrap_or_default(),
        id: meta.id,
        cwd: meta.cwd,
        cli_version: meta.cli_version,
        model_provider: meta.model_provider,
        git_branch: meta.git_branch,
        is_interactive: meta.is_interactive,
        originator: meta.originator,
        date: extract_date_from_path(path),
        modified,
        created,
        first_prompt: scan.first_prompt,
        message_count: scan.message_count,
        status,
    })
}

/// The project id (cache key) an indexed file belongs to:
/// - `<codex-direct>/DATE` for Codex Desktop direct-chat scratch workspaces,
/// - `<codex-unrooted>/DATE` when it has no recorded cwd,
/// - otherwise its real cwd.
fn project_key_for(fm: &CodexFileMeta) -> String {
    project_key_from(&fm.cwd, fm.originator.as_deref(), fm.date.as_deref())
}

fn project_key_from(cwd: &str, originator: Option<&str>, date: Option<&str>) -> String {
    if let Some(date) = direct_chat_date_for_cwd(cwd, originator) {
        direct_project_id(&date)
    } else if cwd.is_empty() {
        virtual_project_id(date.unwrap_or("unknown"))
    } else {
        cwd.to_string()
    }
}

/// Resolve the project bucket of one rollout file — after a native fork
/// (direct-chat and unrooted sessions can belong to a different bucket than
/// their parent) or when validating a delete. Only the `session_meta` header
/// is read, so large rollouts aren't scanned in full.
pub fn project_id_for_session(path: &Path) -> Option<String> {
    let meta = extract_session_meta(path)?;
    Some(project_key_from(
        &meta.cwd,
        meta.originator.as_deref(),
        extract_date_from_path(path).as_deref(),
    ))
}

/// Build the per-file index with a single parallel pass over every rollout
/// file: one `extract_session_meta` (≤50 lines) + one `fs::metadata` per file.
/// This is the only place that opens every file; the project/session lists are
/// then derived from this in-memory index.
fn build_file_index() -> Vec<CodexFileMeta> {
    let files = scan_all_session_files();
    let progress =
        crate::scan_progress::begin(crate::scan_progress::Phase::Index, files.len() as u64);
    let index = files
        .into_par_iter()
        .filter_map(|file_path| {
            let meta = file_meta_for(&file_path);
            crate::scan_progress::inc(progress);
            meta
        })
        .collect();
    crate::scan_progress::finish(progress);
    index
}

/// Reconcile a persisted index with the current rollout files. Unchanged files
/// keep their cached metadata; only new or modified files are opened again.
fn reconcile_file_index(
    cached: Vec<CodexFileMeta>,
    files: Vec<PathBuf>,
) -> (Vec<CodexFileMeta>, bool) {
    let cached_len = cached.len();
    let mut cached_by_path: HashMap<String, CodexFileMeta> = cached
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect();
    let mut changed = cached_by_path.len() != cached_len;
    let mut index = Vec::with_capacity(files.len());

    for path in files {
        let path_string = path.to_string_lossy().to_string();
        match cached_by_path.remove(&path_string) {
            Some(entry) if entry.modified_key == file_modified_key(&path).unwrap_or_default() => {
                index.push(entry);
            }
            Some(_) => {
                changed = true;
                if let Some(entry) = file_meta_for(&path) {
                    index.push(entry);
                }
            }
            None => {
                if let Some(entry) = file_meta_for(&path) {
                    changed = true;
                    index.push(entry);
                }
            }
        }
    }

    if !cached_by_path.is_empty() {
        changed = true;
    }

    (index, changed)
}

/// Incrementally update the index for changed rollout files (called by the fs
/// watcher) instead of wiping the whole Codex cache. Only the changed files are
/// re-read; the affected projects' session lists and the project aggregate are
/// dropped so they rebuild from the still-warm index — no full tree walk.
pub fn invalidate_paths(changed: &[PathBuf]) {
    let jsonl: Vec<&PathBuf> = changed
        .iter()
        .filter(|p| p.extension().map(|e| e == "jsonl").unwrap_or(false))
        .collect();
    for &p in &jsonl {
        clear_message_cache_for_path(p);
        usage_cache::invalidate(p);
    }
    if jsonl.is_empty() {
        return;
    }

    // A cold index build and watcher invalidation must be ordered. Otherwise
    // the watcher can observe an empty cache, return, and then be overwritten
    // by a scan that started before the file change.
    let _guard = file_index_build_lock().lock();

    // No warm index → nothing to preserve; drop derived caches so they rebuild
    // lazily (a single parallel scan), and we're done.
    if cache_state().lock().file_index.is_none() {
        let snapshot = {
            let mut cache = cache_state().lock();
            cache.projects = None;
            cache.sessions_by_project.clear();
            cache.clone()
        };
        save_disk_cache(&snapshot);
        return;
    }

    // Re-read changed files off-lock (file I/O), then splice under lock.
    let updates: Vec<(String, Option<CodexFileMeta>)> = jsonl
        .iter()
        .map(|&p| {
            let path_str = p.to_string_lossy().to_string();
            let new_meta = if p.exists() { file_meta_for(p) } else { None };
            (path_str, new_meta)
        })
        .collect();

    let snapshot = {
        let mut cache = cache_state().lock();
        let mut index = cache.file_index.take().unwrap_or_default();
        let mut affected: HashSet<String> = HashSet::new();
        for (path_str, new_meta) in &updates {
            if let Some(pos) = index.iter().position(|fm| &fm.path == path_str) {
                let old = index.remove(pos);
                affected.insert(project_key_for(&old));
            }
            if let Some(fm) = new_meta {
                affected.insert(project_key_for(fm));
                index.push(fm.clone());
            }
        }
        cache.file_index = Some(index);
        for key in &affected {
            cache.sessions_by_project.remove(key);
        }
        cache.projects = None;
        cache.clone()
    };
    save_disk_cache(&snapshot);
}

fn load_or_build_file_index() -> Vec<CodexFileMeta> {
    get_or_build_singleflight(
        file_index_build_lock(),
        cached_file_index,
        build_file_index,
        |index| store_file_index(index),
    )
}

/// Whether an indexed file belongs to the given project id. Unified across all
/// three project kinds (real cwd, `<codex-unrooted>/DATE`, `<codex-direct>/DATE`)
/// by comparing the file's own derived bucket key against the requested id.
fn file_matches_project(fm: &CodexFileMeta, project_id: &str) -> bool {
    fm.is_interactive && project_key_for(fm) == project_id
}

/// Indexed files belonging to one project — the only files a session/invalid
/// scan needs to open, instead of re-walking the whole tree.
fn project_files(cwd: &str) -> Vec<CodexFileMeta> {
    load_or_build_file_index()
        .into_iter()
        .filter(|fm| file_matches_project(fm, cwd))
        // Self-heal stale index entries: a rollout deleted out from under us
        // (e.g. archived/removed in Codex desktop while the app was closed, or
        // a filesystem event the watcher missed) would otherwise linger here
        // and render as a "(无标题) · 0 条消息" ghost the user can't get rid of.
        // Indexed paths are concrete files (no glob), so this cheap `exists`
        // check prevents a stale cached entry from reaching the UI.
        .filter(|fm| Path::new(&fm.path).exists())
        .collect()
}

fn projects_from_file_index(index: &[CodexFileMeta]) -> Vec<ProjectEntry> {
    let mut project_map: HashMap<String, ProjectEntry> = HashMap::new();

    for fm in index {
        if !fm.is_interactive {
            continue;
        }

        // Drop entries whose rollout file has since vanished (archived/deleted
        // in Codex desktop, etc.) so a ghost project/session-count doesn't
        // outlive the file. Mirrors the self-heal in `project_files`; this scan
        // only runs on a cold/invalidated cache, so the extra stat is cheap.
        if !Path::new(&fm.path).exists() {
            continue;
        }

        // Bucketing (see `project_key_for`):
        // - Codex Desktop direct chats → one `<codex-direct>/DATE` per day,
        // - sessions with no cwd → `<codex-unrooted>/DATE` per day,
        // - real cwd sessions → the cwd itself.
        let project_key = project_key_for(fm);
        let (is_virtual, display_path, short_name, path_exists) =
            if let Some(date) = parse_direct_project_id(&project_key) {
                let display = format!("Codex 直连对话 · {date}");
                let short = format!("Codex 直连对话 · {date}");
                (true, display, short, true)
            } else if let Some(date) = parse_virtual_project_id(&project_key) {
                let display = format!("未归属会话 · {date}");
                let short = format!("未归属 · {date}");
                (true, display, short, true)
            } else {
                let display = fm.cwd.clone();
                let short = short_name_from_path(&fm.cwd);
                let exists = std::path::Path::new(&fm.cwd).exists();
                (false, display, short, exists)
            };

        let entry = project_map
            .entry(project_key.clone())
            .or_insert_with(|| ProjectEntry {
                source: "codex".to_string(),
                id: project_key.clone(),
                display_path,
                short_name,
                session_count: 0,
                last_modified: None,
                model_provider: fm.model_provider.clone(),
                alias: None,
                path_exists,
                is_virtual,
            });

        if fm.status == SessionStatus::Valid {
            entry.session_count += 1;
        }

        if let Some(ref modified) = fm.modified {
            if entry
                .last_modified
                .as_ref()
                .map(|m| modified > m)
                .unwrap_or(true)
            {
                entry.last_modified = Some(modified.clone());
            }
        }
    }

    let mut projects: Vec<ProjectEntry> = project_map.into_values().collect();
    projects.sort_by(|a, b| b.last_modified.cmp(&a.last_modified));

    projects
}

fn scan_projects_from_meta() -> Result<Vec<ProjectEntry>, String> {
    Ok(projects_from_file_index(&load_or_build_file_index()))
}

fn build_projects_cache() -> Result<Vec<ProjectEntry>, String> {
    let projects = scan_projects_from_meta()?;
    store_projects(&projects);
    Ok(projects)
}

/// Explicit deep refresh for the manual UI action. Background/watcher refreshes
/// must keep using `get_projects` after their incremental invalidation.
pub fn rebuild_projects_cache() -> Result<Vec<ProjectEntry>, String> {
    invalidate_sessions_cache();
    build_projects_cache()
}

pub fn get_projects() -> Result<Vec<ProjectEntry>, String> {
    if let Some(projects) = cached_projects() {
        return Ok(projects);
    }

    build_projects_cache()
}

/// 删除一个 Codex「项目」。Codex 的会话是散落在 `<year>/<month>/<day>/` 下的
/// 独立 rollout 文件，没有 Claude 那样的项目目录，所以删除即把该项目下每个
/// rollout 文件移入回收站（可还原），并清理对应会话元数据。
///
/// `project_id` 可以是真实 cwd，也可以是 `<codex-unrooted>/DATE` 虚拟桶。
/// 复用 [`super::claude::DeleteResult`] 作为统一返回类型（codex 无 cc 配置 /
/// 书签清理，对应字段恒为 false / 0）。
pub fn delete_project(project_id: &str) -> Result<super::claude::DeleteResult, String> {
    if project_id.is_empty() {
        return Err("Invalid project id".to_string());
    }

    let sessions = get_sessions(project_id)?;

    // 回收站条目展示用的项目名：直连/未归属虚拟桶用其日期描述，真实 cwd 取末段目录名。
    let project_name = if let Some(date) = parse_direct_project_id(project_id) {
        format!("Codex 直连对话 · {date}")
    } else if let Some(date) = parse_virtual_project_id(project_id) {
        format!("未归属 · {date}")
    } else {
        short_name_from_path(project_id)
    };

    let existing_sessions: Vec<_> = sessions
        .iter()
        .filter(|session| Path::new(&session.file_path).is_file())
        .collect();
    let paths: Vec<PathBuf> = existing_sessions
        .iter()
        .map(|session| PathBuf::from(&session.file_path))
        .collect();

    if !paths.is_empty() {
        crate::recyclebin::move_group_to_recyclebin(
            &paths,
            "codex",
            project_id,
            None,
            Some(project_name),
        )?;
        for session in existing_sessions {
            let _ = crate::metadata::remove_session_meta("codex", project_id, &session.session_id);
        }
    }

    let sessions_deleted = paths.len();

    invalidate_sessions_cache();

    Ok(super::claude::DeleteResult {
        sessions_deleted,
        config_cleaned: false,
        bookmarks_removed: 0,
    })
}

pub fn refresh_sessions_cache(cwd: &str) -> Result<Vec<SessionIndexEntry>, String> {
    // All display fields come from the mtime-validated file index. No rollout
    // is reopened here, including after switching away and back to Codex.
    let thread_names = load_thread_names();
    let mut entries: Vec<SessionIndexEntry> = project_files(cwd)
        .into_iter()
        .map(|fm| {
            let thread_name = thread_names.get(&fm.id).cloned();
            SessionIndexEntry {
                source: "codex".to_string(),
                session_id: fm.id,
                file_path: fm.path,
                first_prompt: fm.first_prompt,
                thread_name,
                message_count: fm.message_count,
                created: fm.created,
                modified: fm.modified,
                git_branch: fm.git_branch,
                project_path: None,
                is_sidechain: None,
                cwd: Some(fm.cwd),
                model_provider: fm.model_provider,
                cli_version: fm.cli_version,
                alias: None,
                tags: None,
                status: fm.status,
            }
        })
        .collect();

    entries.sort_by(|a, b| b.modified.cmp(&a.modified));
    store_project_sessions(cwd, &entries);
    Ok(entries)
}

pub fn get_sessions(cwd: &str) -> Result<Vec<SessionIndexEntry>, String> {
    if let Some(entries) = cached_project_sessions(cwd) {
        return Ok(entries);
    }

    refresh_sessions_cache(cwd)
}

pub fn get_invalid_sessions(cwd: &str) -> Result<Vec<SessionIndexEntry>, String> {
    Ok(super::common::invalid_only(get_sessions(cwd)?))
}

// ── Message parsing ──

pub fn parse_session_messages(
    path: &Path,
    page: usize,
    page_size: usize,
    from_end: bool,
) -> Result<PaginatedMessages, String> {
    if let Ok(Some(cached)) = get_cached_page(path, page, page_size, from_end) {
        return Ok(cached);
    }

    if from_end {
        return parse_tail_messages(path, page, page_size);
    }

    let all_messages = parse_all_messages(path)?;
    let total = all_messages.len();
    let start = page * page_size;
    let end = (start + page_size).min(total);
    let has_more = end < total;

    let page_messages = if start < total {
        all_messages[start..end].to_vec()
    } else {
        Vec::new()
    };

    Ok(PaginatedMessages {
        messages: page_messages,
        total,
        page,
        page_size,
        has_more,
    })
}

pub fn parse_all_messages(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    if let Ok(Some(cached)) = get_cached_full_messages(path) {
        return Ok(cached);
    }
    let messages = parse_all_messages_uncached(path)?;
    let _ = store_full_messages(path, &messages);
    Ok(messages)
}

/// Full parse for search: reuse a cached parse but never populate the cache,
/// so scanning many hits can't evict the session the user is viewing.
pub fn parse_all_messages_for_search(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    if let Ok(Some(cached)) = get_cached_full_messages(path) {
        return Ok(cached);
    }
    parse_all_messages_uncached(path)
}

fn parse_all_messages_uncached(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    let file = fs::File::open(path).map_err(|e| format!("Failed to open file: {}", e))?;
    let reader = BufReader::new(file);
    let mut messages: Vec<DisplayMessage> = Vec::new();
    let mut turn_starts: Vec<(String, usize)> = Vec::new();

    for (line_index, line) in reader.lines().enumerate() {
        let line = match line {
            Ok(l) => l,
            Err(_) => continue,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let row: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };
        apply_history_event(&row, &mut messages, &mut turn_starts, |message| message.role == "user");
        if let Some(mut message) = display_message_from_row(&row) {
            message.uuid = Some(crate::fork::line_message_id(line_index, &row));
            messages.push(message);
        }
    }

    Ok(messages)
}

pub(crate) fn parse_navigation_messages(
    path: &Path,
) -> Result<Vec<crate::models::message::NavigationMessage>, String> {
    use crate::models::message::NavigationMessage;

    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut messages = Vec::new();
    let mut turn_starts = Vec::new();
    for (line_index, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        let Ok(row) = serde_json::from_str::<Value>(line.trim()) else { continue };
        apply_history_event(&row, &mut messages, &mut turn_starts, |message: &NavigationMessage| message.role == "user");
        let mut message = if row.get("type").and_then(Value::as_str) == Some("response_item")
            && matches!(row.pointer("/payload/type").and_then(Value::as_str), Some("function_call" | "function_call_output"))
        {
            let has_tool = row.pointer("/payload/type").and_then(Value::as_str) == Some("function_call");
            // These rows always display, but navigation never needs to pretty
            // print potentially enormous tool arguments or result bodies.
            NavigationMessage {
                uuid: None,
                parent_uuid: None,
                role: if has_tool { "assistant" } else { "tool" }.to_string(),
                timestamp: row.get("timestamp").and_then(Value::as_str).map(str::to_string),
                model: None,
                preview: String::new(),
                has_tool,
            }
        } else {
            let Some(message) = display_message_from_row(&row) else { continue };
            NavigationMessage::from_display(&message)
        };
        message.uuid = Some(crate::fork::line_message_id(line_index, &row));
        messages.push(message);
    }
    Ok(messages)
}

/// Load `[start, end)` slice for the windowed message view. Mirrors the
/// claude implementation: serve from the partial-range cache when
/// possible, otherwise full-parse + memoize.
pub fn parse_messages_range(
    path: &Path,
    start: usize,
    end: usize,
) -> Result<crate::models::message::RangeMessages, String> {
    if let Ok(Some((slice, total))) = crate::state::get_cached_range(path, start, end) {
        let actual_end = (start + slice.len()).min(total);
        return Ok(crate::models::message::RangeMessages {
            messages: slice,
            total,
            start,
            end: actual_end,
        });
    }

    let all_messages = parse_all_messages(path)?;
    let total = all_messages.len();

    let clamped_start = start.min(total);
    let clamped_end = end.min(total);
    let slice = if clamped_end > clamped_start {
        all_messages[clamped_start..clamped_end].to_vec()
    } else {
        Vec::new()
    };

    Ok(crate::models::message::RangeMessages {
        messages: slice,
        total,
        start: clamped_start,
        end: clamped_end,
    })
}

fn parse_tail_messages(
    path: &Path,
    page: usize,
    page_size: usize,
) -> Result<PaginatedMessages, String> {
    let file = fs::File::open(path).map_err(|e| format!("Failed to open file: {}", e))?;
    let reader = BufReader::new(file);
    let window_len = tail_window_len(page, page_size);
    let mut tail_messages: VecDeque<DisplayMessage> = VecDeque::with_capacity(window_len);
    let mut total = 0usize;

    for (line_index, line) in reader.lines().enumerate() {
        let line = match line {
            Ok(l) => l,
            Err(_) => continue,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let row: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };

        if row.pointer("/payload/type").and_then(Value::as_str) == Some("thread_rolled_back") {
            let messages = parse_all_messages(path)?;
            return paginate_from_range(&messages, messages.len(), page, page_size, true, 0)
                .ok_or_else(|| "Failed to paginate fork history".to_string());
        }
        if let Some(mut message) = display_message_from_row(&row) {
            message.uuid = Some(crate::fork::line_message_id(line_index, &row));
            total += 1;
            if tail_messages.len() == window_len {
                tail_messages.pop_front();
            }
            tail_messages.push_back(message);
        }
    }

    let messages: Vec<DisplayMessage> = tail_messages.into_iter().collect();
    let range_start = total.saturating_sub(messages.len());
    let _ = store_partial_messages(path, total, range_start, &messages);

    paginate_from_range(&messages, total, page, page_size, true, range_start)
        .ok_or_else(|| "Failed to paginate tail messages".to_string())
}

fn apply_history_event<T>(
    row: &Value,
    messages: &mut Vec<T>,
    starts: &mut Vec<(String, usize)>,
    is_user: impl Fn(&T) -> bool,
) {
    if row.get("type").and_then(Value::as_str) != Some("event_msg") {
        return;
    }
    let Some(payload) = row.get("payload") else {
        return;
    };
    match payload.get("type").and_then(Value::as_str) {
        Some("task_started" | "turn_started") => {
            if let Some(id) = payload.get("turn_id").and_then(Value::as_str) {
                if starts.last().is_none_or(|(last, _)| last != id) {
                    starts.push((id.to_string(), messages.len()));
                }
            }
        }
        Some("thread_rolled_back") => {
            let Some(count) = payload
                .get("num_turns")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
            else {
                return;
            };
            if count == 0 {
                return;
            }
            let cut = if count <= starts.len() {
                let keep = starts.len() - count;
                let cut = starts[keep].1;
                starts.truncate(keep);
                cut
            } else {
                starts.clear();
                messages
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(_, message)| is_user(message))
                    .nth(count - 1)
                    .map_or(0, |(index, _)| index)
            };
            messages.truncate(cut);
        }
        _ => {}
    }
}

fn display_message_from_row(row: &Value) -> Option<DisplayMessage> {
    let row_type = row.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if row_type != "response_item" {
        return None;
    }

    let timestamp = row
        .get("timestamp")
        .and_then(|v| v.as_str())
        .map(String::from);
    let payload = row.get("payload")?;
    let payload_type = payload.get("type").and_then(|v| v.as_str()).unwrap_or("");

    match payload_type {
        "message" => {
            let role = payload.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role == "developer" || role == "system" {
                return None;
            }
            if role != "user" && role != "assistant" {
                return None;
            }

            let content_blocks = extract_message_content(payload);
            if content_blocks.is_empty() {
                return None;
            }

            Some(DisplayMessage {
                uuid: None,
                parent_uuid: None,
                role: role.to_string(),
                timestamp,
                model: None,
                content: content_blocks,
            })
        }
        "function_call" => {
            let name = payload
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            let arguments = payload
                .get("arguments")
                .map(|v| {
                    if let Some(s) = v.as_str() {
                        if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                            serde_json::to_string_pretty(&parsed).unwrap_or_else(|_| s.to_string())
                        } else {
                            s.to_string()
                        }
                    } else {
                        serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
                    }
                })
                .unwrap_or_default();
            let call_id = payload
                .get("call_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            Some(DisplayMessage {
                uuid: None,
                parent_uuid: None,
                role: "assistant".to_string(),
                timestamp,
                model: None,
                content: vec![DisplayContentBlock::FunctionCall {
                    name,
                    arguments: truncate_ellipsis(&arguments, MAX_ARGS_SIZE),
                    call_id,
                }],
            })
        }
        "function_call_output" => {
            let call_id = payload
                .get("call_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let output = payload
                .get("output")
                .map(|v| {
                    if let Some(s) = v.as_str() {
                        s.to_string()
                    } else {
                        serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
                    }
                })
                .unwrap_or_default();

            Some(DisplayMessage {
                uuid: None,
                parent_uuid: None,
                role: "tool".to_string(),
                timestamp,
                model: None,
                content: vec![DisplayContentBlock::FunctionCallOutput {
                    call_id,
                    output: truncate_ellipsis(&output, MAX_OUTPUT_BLOCK_SIZE),
                }],
            })
        }
        "reasoning" => {
            let text = extract_reasoning_text(payload)?;

            Some(DisplayMessage {
                uuid: None,
                parent_uuid: None,
                role: "assistant".to_string(),
                timestamp,
                model: None,
                content: vec![DisplayContentBlock::Reasoning { text }],
            })
        }
        _ => None,
    }
}

fn extract_message_content(payload: &Value) -> Vec<DisplayContentBlock> {
    let mut blocks = Vec::new();

    if let Some(content) = payload.get("content") {
        if let Some(arr) = content.as_array() {
            for item in arr {
                let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match item_type {
                    "input_text" | "output_text" | "text" => {
                        let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        if !text.trim().is_empty() {
                            blocks.push(DisplayContentBlock::Text {
                                text: truncate_ellipsis(text, MAX_TEXT_BLOCK_SIZE),
                            });
                        }
                    }
                    "reasoning" => {
                        let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        if !text.trim().is_empty() {
                            blocks.push(DisplayContentBlock::Reasoning {
                                text: truncate_ellipsis(text, MAX_TEXT_BLOCK_SIZE),
                            });
                        }
                    }
                    _ => {}
                }
            }
        } else if let Some(s) = content.as_str() {
            if !s.trim().is_empty() {
                blocks.push(DisplayContentBlock::Text {
                    text: truncate_ellipsis(s, MAX_TEXT_BLOCK_SIZE),
                });
            }
        }
    }

    blocks
}

/// Every rollout that carries usage: `sessions/<y>/<m>/<d>/` and
/// `archived_sessions/`, plain `.jsonl` or `.jsonl.zst` (written by Codex's
/// local thread-store compression for idle threads). A thread present in
/// several forms is read once, preferring the plain file, then `sessions/`.
pub(crate) fn usage_session_files() -> Vec<PathBuf> {
    fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else { continue };
            if file_type.is_dir() {
                if depth > 0 {
                    collect(&path, depth - 1, out);
                }
            } else if is_usage_rollout(&path) {
                out.push(path);
            }
        }
    }

    let Some(sessions_dir) = get_sessions_dir() else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    collect(&sessions_dir, 3, &mut candidates);
    if let Some(archived) = sessions_dir.parent().map(|home| home.join("archived_sessions")) {
        collect(&archived, 3, &mut candidates);
    }

    let mut files: Vec<PathBuf> = Vec::with_capacity(candidates.len());
    let mut index_by_name: HashMap<String, usize> = HashMap::new();
    for path in candidates {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        let logical = name.trim_end_matches(".zst").to_string();
        match index_by_name.get(&logical) {
            Some(&index) => {
                if is_zstd_rollout(&files[index]) && !is_zstd_rollout(&path) {
                    files[index] = path;
                }
            }
            None => {
                index_by_name.insert(logical, files.len());
                files.push(path);
            }
        }
    }
    files
}

fn is_usage_rollout(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
}

fn is_zstd_rollout(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "zst")
}

/// A line reader over a plain or zstd-compressed rollout; compressed
/// rollouts are decoded as they are read.
fn open_rollout(path: &Path) -> Result<Box<dyn BufRead>, String> {
    let file = fs::File::open(path).map_err(|error| error.to_string())?;
    if is_zstd_rollout(path) {
        let frames = super::common::ZstdFrames::new(BufReader::with_capacity(256 * 1024, file));
        Ok(Box::new(BufReader::with_capacity(256 * 1024, frames)))
    } else {
        Ok(Box::new(BufReader::new(file)))
    }
}

/// Codex model ids as priced: lowercase, without a `provider/` prefix or a
/// `-YYYY-MM-DD` / `-YYYYMMDD` snapshot suffix.
fn normalize_model(raw: &str) -> String {
    let mut name = raw.trim().to_lowercase();
    if let Some(position) = name.rfind('/') {
        name = name[position + 1..].to_string();
    }
    let is_digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let has_iso_date = name.len() > 11
        && name.is_char_boundary(name.len() - 11)
        && name[name.len() - 11..].starts_with('-')
        && {
            let parts: Vec<&str> = name[name.len() - 10..].split('-').collect();
            parts.len() == 3
                && parts[0].len() == 4
                && parts[1].len() == 2
                && parts[2].len() == 2
                && parts.iter().all(|part| is_digits(part))
        };
    if has_iso_date {
        name.truncate(name.len() - 11);
        return name;
    }
    let compact_base = name
        .rsplit_once('-')
        .filter(|(base, suffix)| !base.is_empty() && suffix.len() == 8 && is_digits(suffix))
        .map(|(base, _)| base.to_string());
    compact_base.unwrap_or(name)
}

fn model_field(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(normalize_model)
}

/// Extract per-request token usage from a Codex rollout, following the
/// cc-switch rules:
/// - `last_token_usage` is the exact per-request usage; without it the delta
///   of `total_token_usage` against the high-water mark is used, and the mark
///   advances on every snapshot that has a total.
/// - Rate-limit refreshes re-emit an unchanged snapshot; a (total, last)
///   signature equal to the same `rate_limits.limit_id`'s previous one or to
///   the immediately preceding event counts as zero.
/// - Remote compaction writes its usage only in a top-level
///   `token_usage_record`; it is billed when the next `token_count` carries
///   an all-zero `last` that doesn't already match it.
/// - The model comes from `turn_context`, `thread_settings_applied`, or the
///   snapshot's own `info.model`.
fn parse_usage_file(path: &Path) -> Result<UsageFile, String> {
    let reader = open_rollout(path)?;
    let mut events: Vec<TokenEvent> = Vec::new();
    let mut signatures: Vec<(String, TokenSignature)> = Vec::new();
    let mut model = "unknown".to_string();
    let mut high_water: Option<RawUsage> = None;
    let mut last_signature_by_source: HashMap<Option<String>, TokenSignature> = HashMap::new();
    let mut previous_signature: Option<TokenSignature> = None;
    let mut pending_record: Option<TokenEvent> = None;
    let mut session_meta: Option<SessionMetaFields> = None;

    for (line_index, line) in reader.lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        let trimmed = line.trim_start_matches('\u{feff}').trim();
        let needs_meta = line_index < SESSION_META_SCAN_LINES && session_meta.is_none();
        if trimmed.is_empty()
            || !(trimmed.contains("\"token_count\"")
                || trimmed.contains("\"turn_context\"")
                || trimmed.contains("\"thread_settings_applied\"")
                || trimmed.contains("\"token_usage_record\"")
                || (needs_meta && trimmed.contains("\"session_meta\"")))
        {
            continue;
        }

        let row: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let timestamp = row
            .get("timestamp")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        match row.get("type").and_then(Value::as_str) {
            Some("session_meta") if needs_meta => {
                if let Some(payload) = row.get("payload") {
                    session_meta = Some(SessionMetaFields::from_payload(payload, &timestamp));
                }
                continue;
            }
            Some("turn_context") => {
                // Provider names (such as "openai") are not model identifiers.
                // Capture each turn's model so /model changes split usage correctly.
                model = model_field(row.get("payload").and_then(|payload| payload.get("model")))
                    .unwrap_or_else(|| "unknown".to_string());
                continue;
            }
            Some("token_usage_record") => {
                pending_record = row
                    .get("payload")
                    .and_then(|payload| payload.get("usage"))
                    .filter(|usage| usage.is_object())
                    .map(RawUsage::from_json)
                    .filter(|usage| !usage.is_zero())
                    .map(|usage| TokenEvent {
                        timestamp: timestamp.clone(),
                        model: model.clone(),
                        usage,
                        // Only emitted with the next snapshot; replay both together.
                        replay_offset: signatures.len(),
                    });
                continue;
            }
            Some("event_msg") => {}
            _ => continue,
        }

        let Some(payload) = row.get("payload") else {
            continue;
        };
        match payload.get("type").and_then(Value::as_str) {
            Some("thread_settings_applied") => {
                // Resumed/Desktop threads may switch models without a new
                // turn_context; only attribution changes.
                if let Some(next) =
                    model_field(payload.get("thread_settings").and_then(|settings| settings.get("model")))
                {
                    model = next;
                }
                continue;
            }
            Some("token_count") => {}
            _ => continue,
        }
        let Some(info) = payload.get("info").filter(|info| !info.is_null()) else {
            continue;
        };
        if let Some(next) = model_field(
            info.get("model")
                .or_else(|| info.get("model_name"))
                .or_else(|| payload.get("model")),
        ) {
            model = next;
        }

        let usage_object = |key: &str| info.get(key).filter(|value| value.is_object()).map(RawUsage::from_json);
        let total = usage_object("total_token_usage");
        let last = usage_object("last_token_usage");

        if let Some(record) = pending_record.take() {
            let covered = last == Some(record.usage);
            if !covered && last.is_some_and(|last| last.is_zero()) {
                events.push(record);
            }
        }
        if total.is_none() && last.is_none() {
            continue;
        }

        let signature = TokenSignature { total, last };
        let source = payload
            .get("rate_limits")
            .and_then(|limits| limits.get("limit_id"))
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let duplicate = total.is_some()
            && (last_signature_by_source.get(&source) == Some(&signature)
                || previous_signature == Some(signature));
        if total.is_some() {
            last_signature_by_source.insert(source, signature);
        }
        previous_signature = Some(signature);

        let usage = match (duplicate, last, total) {
            (true, _, _) => RawUsage::default(),
            (false, Some(last), _) => last,
            (false, None, Some(total)) => high_water.map_or(total, |mark| total.saturating_sub(&mark)),
            (false, None, None) => continue,
        };
        if let Some(total) = total {
            high_water = Some(high_water.map_or(total, |mark| mark.max(&total)));
        }

        let offset = signatures.len();
        signatures.push((timestamp.clone(), signature));
        if usage.is_zero() {
            continue;
        }
        events.push(TokenEvent {
            timestamp,
            model: model.clone(),
            usage,
            replay_offset: offset,
        });
    }

    let has_meta = session_meta.is_some();
    let meta = session_meta.unwrap_or_default();
    let project_id = if !has_meta {
        String::new()
    } else {
        project_key_from(
            &meta.cwd,
            meta.originator.as_deref(),
            extract_date_from_path(path).as_deref(),
        )
    };
    Ok(UsageFile {
        session_id: meta.id,
        project_id,
        parent_thread_id: meta.parent_thread_id,
        started_at: meta.started_at,
        signatures,
        events,
    })
}

#[derive(Default)]
struct SessionMetaFields {
    id: String,
    cwd: String,
    originator: Option<String>,
    parent_thread_id: Option<String>,
    started_at: Option<String>,
}

impl SessionMetaFields {
    fn from_payload(payload: &Value, row_timestamp: &str) -> Self {
        let text = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        Self {
            id: text(payload.get("id")).unwrap_or_default(),
            cwd: text(payload.get("cwd")).unwrap_or_default(),
            originator: text(payload.get("originator")),
            // Forks and spawned sub-agents replay the parent's history.
            parent_thread_id: text(payload.get("forked_from_id")).or_else(|| {
                text(
                    payload
                        .get("source")
                        .and_then(|source| source.get("subagent"))
                        .and_then(|subagent| subagent.get("thread_spawn"))
                        .and_then(|spawn| spawn.get("parent_thread_id")),
                )
            }),
            started_at: text(payload.get("timestamp"))
                .or_else(|| (!row_timestamp.is_empty()).then(|| row_timestamp.to_string())),
        }
    }
}

/// Time-zone-independent data shared by every Codex cost/statistics endpoint.
/// Persisted by `usage_cache` with short field names, so compressed
/// rollouts are not decoded again after a restart.
#[derive(serde::Serialize, serde::Deserialize)]
struct UsageFile {
    #[serde(rename = "s")]
    session_id: String,
    #[serde(rename = "p")]
    project_id: String,
    /// The thread this one was forked or spawned from.
    #[serde(rename = "f", default, skip_serializing_if = "Option::is_none")]
    parent_thread_id: Option<String>,
    #[serde(rename = "a", default, skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
    /// Every non-empty `token_count` snapshot in order, with its timestamp.
    #[serde(rename = "g", default)]
    signatures: Vec<(String, TokenSignature)>,
    #[serde(rename = "e", default)]
    events: Vec<TokenEvent>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct TokenEvent {
    #[serde(rename = "t")]
    timestamp: String,
    #[serde(rename = "m")]
    model: String,
    #[serde(rename = "u")]
    usage: RawUsage,
    /// Index of the snapshot that bills this event in `UsageFile::signatures`.
    #[serde(rename = "r")]
    replay_offset: usize,
}

/// `(total_token_usage, last_token_usage)` of one snapshot. Equal signatures
/// mark a re-emitted snapshot, and a fork replays its parent's in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct TokenSignature {
    #[serde(rename = "t", default, skip_serializing_if = "Option::is_none")]
    total: Option<RawUsage>,
    #[serde(rename = "l", default, skip_serializing_if = "Option::is_none")]
    last: Option<RawUsage>,
}

/// A computed replay prefix, valid while both rollouts' parsed usage (the
/// `Arc`s handed out by `usage_cache`) are unchanged.
struct CachedReplayPrefix {
    child: Weak<UsageFile>,
    parent: Option<Weak<UsageFile>>,
    prefix: usize,
}

fn replay_prefix_cache() -> &'static Mutex<HashMap<PathBuf, CachedReplayPrefix>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedReplayPrefix>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The rollout of thread `thread_id` (its UUID ends the file name).
fn thread_rollout<'a>(thread_id: &str, exclude: &Path, files: &'a [PathBuf]) -> Option<&'a PathBuf> {
    files.iter().find(|path| {
        path.as_path() != exclude
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(thread_id))
    })
}

/// How many leading snapshots of a forked/spawned rollout replay its
/// parent's history (already billed by the parent): the longest prefix that
/// matches, in order, a subsequence of the parent's snapshots up to the
/// fork. Without a readable parent nothing is skipped, so the history is
/// still billed exactly once.
fn replay_prefix(child: &Arc<UsageFile>, child_path: &Path, parent: Option<&Arc<UsageFile>>) -> usize {
    if child.parent_thread_id.is_none() {
        return 0;
    }
    let same = |weak: &Weak<UsageFile>, current: &Arc<UsageFile>| {
        weak.upgrade().is_some_and(|cached| Arc::ptr_eq(&cached, current))
    };
    if let Some(cached) = replay_prefix_cache().lock().get(child_path) {
        let parent_unchanged = match (&cached.parent, parent) {
            (Some(weak), Some(current)) => same(weak, current),
            (None, None) => true,
            _ => false,
        };
        if same(&cached.child, child) && parent_unchanged {
            return cached.prefix;
        }
    }

    let prefix = parent.map_or(0, |parent| matching_replay_prefix(child, parent));
    replay_prefix_cache().lock().insert(
        child_path.to_path_buf(),
        CachedReplayPrefix {
            child: Arc::downgrade(child),
            parent: parent.map(Arc::downgrade),
            prefix,
        },
    );
    prefix
}

fn matching_replay_prefix(child: &UsageFile, parent: &UsageFile) -> usize {
    let cutoff = child.started_at.as_deref();
    let parent_signatures: Vec<&TokenSignature> = parent
        .signatures
        .iter()
        .filter(|(timestamp, _)| cutoff.is_none_or(|cutoff| timestamp.is_empty() || timestamp.as_str() <= cutoff))
        .map(|(_, signature)| signature)
        .collect();
    let mut parent_offset = 0;
    let mut matched = 0;
    for (_, signature) in &child.signatures {
        let Some(position) = parent_signatures[parent_offset..]
            .iter()
            .position(|parent| *parent == signature)
        else {
            break;
        };
        parent_offset += position + 1;
        matched += 1;
    }
    matched
}

/// The events a rollout bills itself, without its replayed parent prefix.
fn own_events<'a>(
    usage: &'a Arc<UsageFile>,
    path: &Path,
    parent: Option<&Arc<UsageFile>>,
) -> Vec<&'a TokenEvent> {
    let prefix = replay_prefix(usage, path, parent);
    usage
        .events
        .iter()
        .filter(|event| event.replay_offset >= prefix)
        .collect()
}

/// One `token_count` usage object. OpenAI counts cached and cache-written
/// prompt tokens inside `input_tokens`; reasoning is inside `output_tokens`.
/// Persisted as `[input, cached_input, cache_write_input, output]`.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(from = "[u64; 4]", into = "[u64; 4]")]
struct RawUsage {
    input: u64,
    cached_input: u64,
    cache_write_input: u64,
    output: u64,
}

impl From<[u64; 4]> for RawUsage {
    fn from([input, cached_input, cache_write_input, output]: [u64; 4]) -> Self {
        Self { input, cached_input, cache_write_input, output }
    }
}

impl From<RawUsage> for [u64; 4] {
    fn from(usage: RawUsage) -> Self {
        [usage.input, usage.cached_input, usage.cache_write_input, usage.output]
    }
}

impl RawUsage {
    fn from_json(value: &Value) -> Self {
        let field = |name: &str| value.get(name).and_then(Value::as_u64);
        Self {
            input: field("input_tokens").unwrap_or(0),
            cached_input: field("cached_input_tokens")
                .or_else(|| field("cache_read_input_tokens"))
                .unwrap_or(0),
            cache_write_input: field("cache_write_input_tokens").unwrap_or(0),
            output: field("output_tokens").unwrap_or(0),
        }
    }

    fn is_zero(&self) -> bool {
        self.input == 0 && self.output == 0
    }

    /// Field-wise maximum: the cumulative high-water mark.
    fn max(&self, other: &Self) -> Self {
        Self {
            input: self.input.max(other.input),
            cached_input: self.cached_input.max(other.cached_input),
            cache_write_input: self.cache_write_input.max(other.cache_write_input),
            output: self.output.max(other.output),
        }
    }

    fn saturating_sub(&self, earlier: &Self) -> Self {
        Self {
            input: self.input.saturating_sub(earlier.input),
            cached_input: self.cached_input.saturating_sub(earlier.cached_input),
            cache_write_input: self.cache_write_input.saturating_sub(earlier.cache_write_input),
            output: self.output.saturating_sub(earlier.output),
        }
    }

    fn cache_read(&self) -> u64 {
        self.cached_input.min(self.input)
    }

    fn cache_write(&self) -> u64 {
        self.cache_write_input.min(self.input - self.cache_read())
    }

    /// Prompt tokens billed at the full input rate.
    fn uncached_input(&self) -> u64 {
        self.input - self.cache_read() - self.cache_write()
    }

    fn total(&self) -> u64 {
        self.input + self.output
    }

    fn token_counts(&self) -> crate::models::pricing::TokenCounts {
        crate::models::pricing::TokenCounts {
            input: self.uncached_input(),
            cache_read: self.cache_read(),
            // Codex does not report the cache TTL; bill writes at the short-TTL rate.
            cache_write_5m: self.cache_write(),
            cache_write_1h: 0,
            output: self.output,
        }
    }
}

/// Every readable rollout's parsed usage, loaded in parallel and indexed by
/// thread id so fork parents resolve without touching the filesystem.
struct UsageSet {
    rollouts: Vec<(PathBuf, Arc<UsageFile>)>,
    by_thread: HashMap<String, usize>,
}

impl UsageSet {
    fn load(files: &[PathBuf]) -> Self {
        let rollouts: Vec<(PathBuf, Arc<UsageFile>)> = files
            .par_iter()
            .filter_map(|path| Some((path.clone(), usage_cache::get(path).ok()?)))
            .collect();
        let mut by_thread = HashMap::with_capacity(rollouts.len());
        for (index, (_, usage)) in rollouts.iter().enumerate() {
            if !usage.session_id.is_empty() {
                by_thread.entry(usage.session_id.clone()).or_insert(index);
            }
        }
        usage_cache::persist();
        Self { rollouts, by_thread }
    }

    fn parent_of(&self, usage: &Arc<UsageFile>) -> Option<&Arc<UsageFile>> {
        let parent = &self.rollouts[*self.by_thread.get(usage.parent_thread_id.as_deref()?)?].1;
        (!Arc::ptr_eq(parent, usage)).then_some(parent)
    }
}

fn request_records(
    path: &Path,
    usage: &Arc<UsageFile>,
    parent: Option<&Arc<UsageFile>>,
) -> Vec<crate::models::stats::RequestRecord> {
    use crate::models::pricing;
    use crate::models::stats::RequestRecord;

    let file_path = path.to_string_lossy().into_owned();
    own_events(usage, path, parent)
        .into_iter()
        .map(|event| {
            let tokens = event.usage.token_counts();
            RequestRecord {
                timestamp: event.timestamp.clone(),
                source: "codex".to_string(),
                project_id: usage.project_id.clone(),
                session_id: usage.session_id.clone(),
                file_path: file_path.clone(),
                model: event.model.clone(),
                input_tokens: tokens.input,
                output_tokens: tokens.output,
                cache_read_tokens: tokens.cache_read,
                cache_creation_tokens: tokens.cache_write_5m,
                total_tokens: event.usage.total(),
                cost_usd: pricing::compute_cost(&event.model, &tokens),
                is_priced: pricing::is_priced(&event.model),
                duration_ms: None,
                message_uuid: None,
            }
        })
        .collect()
}

/// Discover other rollouts only when a fork needs its parent's history.
fn request_records_for_file(
    path: &Path,
    discover_files: impl FnOnce() -> Vec<PathBuf>,
) -> Result<Vec<crate::models::stats::RequestRecord>, String> {
    let usage = usage_cache::get(path)?;
    let parent = usage.parent_thread_id.as_deref().and_then(|parent_id| {
        let files = discover_files();
        let parent_path = thread_rollout(parent_id, path, &files)?;
        usage_cache::get(parent_path).ok()
    });
    Ok(request_records(path, &usage, parent.as_ref()))
}

/// Collect request records for one validated Codex rollout.
pub fn collect_requests_for_file(path: &Path) -> Result<Vec<crate::models::stats::RequestRecord>, String> {
    request_records_for_file(path, usage_session_files)
}

/// Collect per-turn request records across all rollouts. Codex reports
/// cached prompt tokens inside `input_tokens`; records split them out into
/// `cache_read_tokens` / `cache_creation_tokens` like Claude's. A rollout
/// that cannot be read right now (being written, corrupt archive) is left
/// out instead of failing the whole report.
pub fn collect_requests() -> Result<Vec<crate::models::stats::RequestRecord>, String> {
    usage_cache::prune_missing();
    let set = UsageSet::load(&usage_session_files());
    Ok(set
        .rollouts
        .iter()
        .flat_map(|(path, usage)| request_records(path, usage, set.parent_of(usage)))
        .collect())
}

// ── Stats ──

pub fn get_stats(time_zone: Tz) -> Result<TokenUsageSummary, String> {
    usage_cache::prune_missing();
    let files = usage_session_files();
    stats_for_files(&files, time_zone)
}

fn stats_for_files(files: &[PathBuf], time_zone: Tz) -> Result<TokenUsageSummary, String> {
    let set = UsageSet::load(files);
    let records: Vec<_> = set
        .rollouts
        .iter()
        .flat_map(|(path, usage)| request_records(path, usage, set.parent_of(usage)))
        .collect();
    // Events without a usable timestamp fall back to the rollout's date dir.
    let mut summary = crate::stats::summarise_records(&records, time_zone, |record| {
        extract_date_from_path(Path::new(&record.file_path))
    });
    summary.session_count = files.len() as u64;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct ModelRollout(PathBuf);

    impl ModelRollout {
        fn new(rows: &[Value]) -> Self {
            let path = std::env::temp_dir()
                .join(format!("asv-codex-model-{}.jsonl", uuid::Uuid::new_v4()));
            let content = rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
            fs::write(&path, content).unwrap();
            Self(path)
        }
    }

    impl Drop for ModelRollout {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn reasoning_row(payload: Value) -> Value {
        serde_json::json!({
            "type": "response_item",
            "timestamp": "2026-12-04T08:00:00Z",
            "payload": payload,
        })
    }

    fn reasoning_block_text(payload: Value) -> Option<String> {
        let message = display_message_from_row(&reasoning_row(payload))?;
        match message.content.as_slice() {
            [DisplayContentBlock::Reasoning { text }] => Some(text.clone()),
            other => panic!("expected one reasoning block, got {other:?}"),
        }
    }

    #[test]
    fn reasoning_summary_parts_show_their_text_not_json() {
        let text = reasoning_block_text(serde_json::json!({
            "type": "reasoning",
            "summary": [
                { "type": "summary_text", "text": "**Investigating overselling**" },
                { "type": "summary_text", "text": "Read and write are not atomic." },
            ],
            "content": null,
            "encrypted_content": "opaque",
        }));
        assert_eq!(
            text.as_deref(),
            Some("**Investigating overselling**\nRead and write are not atomic.")
        );
    }

    #[test]
    fn reasoning_accepts_legacy_shapes_and_skips_unreadable_ones() {
        assert_eq!(
            reasoning_block_text(serde_json::json!({ "type": "reasoning", "text": "plain" })).as_deref(),
            Some("plain")
        );
        assert_eq!(
            reasoning_block_text(serde_json::json!({ "type": "reasoning", "summary": ["a", "b"] })).as_deref(),
            Some("a\nb")
        );
        assert_eq!(
            reasoning_block_text(serde_json::json!({ "type": "reasoning", "summary": [] })),
            None
        );
        assert_eq!(
            reasoning_block_text(serde_json::json!({
                "type": "reasoning",
                "summary": [{ "type": "summary_text" }],
                "encrypted_content": "opaque",
            })),
            None
        );
    }

    #[test]
    fn cached_input_is_split_out_of_input_tokens() {
        let rollout = ModelRollout::new(&[
            serde_json::json!({ "type": "turn_context", "payload": { "model": "gpt-5.4" } }),
            serde_json::json!({
                "type": "event_msg",
                "timestamp": "2026-11-25T12:24:05Z",
                "payload": { "type": "token_count", "info": { "last_token_usage": {
                    "input_tokens": 29139, "cached_input_tokens": 11904,
                    "cache_write_input_tokens": 0, "output_tokens": 150, "total_tokens": 29289
                }}}
            }),
        ]);
        let usage = parse_usage_file(&rollout.0).unwrap();
        let event = &usage.events[0];
        let tokens = event.usage.token_counts();
        assert_eq!(tokens.input, 29139 - 11904);
        assert_eq!(tokens.cache_read, 11904);
        assert_eq!(tokens.output, 150);
        assert_eq!(event.usage.total(), 29289);

        let records = request_records_for_file(&rollout.0, Vec::new).unwrap();
        assert_eq!(records[0].input_tokens, 29139 - 11904);
        assert_eq!(records[0].cache_read_tokens, 11904);
        assert_eq!(records[0].total_tokens, 29289);
    }

    #[test]
    fn cumulative_totals_yield_cached_deltas() {
        let total = |input: u64, cached: u64, output: u64| {
            serde_json::json!({
                "type": "event_msg",
                "payload": { "type": "token_count", "info": { "total_token_usage": {
                    "input_tokens": input, "cached_input_tokens": cached, "output_tokens": output
                }}}
            })
        };
        let rollout = ModelRollout::new(&[total(1000, 400, 10), total(2500, 1400, 30)]);
        let usage = parse_usage_file(&rollout.0).unwrap();
        assert_eq!(
            usage.events[1].usage,
            RawUsage { input: 1500, cached_input: 1000, cache_write_input: 0, output: 20 }
        );
    }

    fn snapshot(total: (u64, u64), last: Option<(u64, u64)>, limit_id: &str) -> Value {
        let usage = |(input, output): (u64, u64)| serde_json::json!({"input_tokens": input, "output_tokens": output});
        let mut info = serde_json::json!({ "total_token_usage": usage(total) });
        if let Some(last) = last {
            info["last_token_usage"] = usage(last);
        }
        serde_json::json!({
            "type": "event_msg",
            "timestamp": "2026-11-01T00:00:00Z",
            "payload": { "type": "token_count", "info": info, "rate_limits": { "limit_id": limit_id } }
        })
    }

    #[test]
    fn re_emitted_snapshots_count_once_and_high_water_advances_with_last() {
        let rollout = ModelRollout::new(&[
            snapshot((100, 10), Some((100, 10)), "primary"),
            // Rate-limit refresh re-emits the same snapshot under another lane.
            snapshot((100, 10), Some((100, 10)), "secondary"),
            snapshot((100, 10), Some((100, 10)), "primary"),
            snapshot((250, 30), Some((150, 20)), "primary"),
            // No `last`: delta against the high-water mark, which advanced
            // with every total above.
            snapshot((400, 35), None, "primary"),
        ]);
        let usage = parse_usage_file(&rollout.0).unwrap();
        let deltas: Vec<(u64, u64)> = usage.events.iter().map(|e| (e.usage.input, e.usage.output)).collect();
        assert_eq!(deltas, vec![(100, 10), (150, 20), (150, 5)]);
    }

    #[test]
    fn usage_record_is_billed_when_the_next_snapshot_is_empty() {
        let rollout = ModelRollout::new(&[
            serde_json::json!({"type": "turn_context", "payload": {"model": "openai/gpt-5.4-2026-03-05"}}),
            serde_json::json!({"type": "token_usage_record", "timestamp": "2026-11-01T00:00:00Z",
                "payload": {"response_id": "r1", "usage": {"input_tokens": 70, "output_tokens": 7}}}),
            snapshot((70, 7), Some((0, 0)), "primary"),
            serde_json::json!({"type": "token_usage_record", "payload": {"usage": {"input_tokens": 5, "output_tokens": 1}}}),
            snapshot((75, 8), Some((5, 1)), "primary"),
        ]);
        let usage = parse_usage_file(&rollout.0).unwrap();
        let billed: Vec<(u64, &str)> = usage.events.iter().map(|e| (e.usage.input, e.model.as_str())).collect();
        // The first record is billed from the record; the second is covered
        // by the snapshot's own `last`, so it is not billed twice.
        assert_eq!(billed, vec![(70, "gpt-5.4"), (5, "gpt-5.4")]);
    }

    #[test]
    fn fork_only_bills_compaction_records_after_the_replayed_prefix() {
        let compaction = |input| serde_json::json!({
            "type": "token_usage_record", "payload": {"usage": {"input_tokens": input}}
        });
        let parent = ModelRollout::new(&[
            compaction(70),
            snapshot((70, 0), Some((0, 0)), "primary"),
        ]);
        let child = ModelRollout::new(&[
            serde_json::json!({"type": "session_meta", "payload": {"forked_from_id": "parent"}}),
            compaction(70),
            snapshot((70, 0), Some((0, 0)), "primary"),
            compaction(15),
            snapshot((85, 0), Some((0, 0)), "primary"),
        ]);
        let original = Arc::new(parse_usage_file(&parent.0).unwrap());
        let fork = Arc::new(parse_usage_file(&child.0).unwrap());
        let billed = own_events(&fork, &child.0, Some(&original));
        assert_eq!(billed.len(), 1);
        assert_eq!(billed[0].usage.input, 15);
        assert_eq!(own_events(&fork, &child.0, None).len(), 2);
    }

    #[test]
    fn forked_rollout_skips_the_replayed_parent_prefix() {
        let dir = std::env::temp_dir().join(format!("asv-codex-fork-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let parent_id = "11111111-1111-1111-1111-111111111111";
        let write = |name: &str, rows: &[Value]| {
            let path = dir.join(name);
            fs::write(&path, rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();
            path
        };
        let parent = write(
            &format!("rollout-2026-11-01T00-00-00-{parent_id}.jsonl"),
            &[
                serde_json::json!({"type": "session_meta", "payload": {"id": parent_id, "cwd": "/p", "timestamp": "2026-11-01T00:00:00Z"}}),
                snapshot((100, 10), Some((100, 10)), "primary"),
                snapshot((250, 30), Some((150, 20)), "primary"),
            ],
        );
        let child = write(
            "rollout-2026-11-02T00-00-00-22222222-2222-2222-2222-222222222222.jsonl",
            &[
                serde_json::json!({"type": "session_meta", "payload": {
                    "id": "22222222-2222-2222-2222-222222222222", "cwd": "/p",
                    "forked_from_id": parent_id, "timestamp": "2026-11-02T00:00:00Z"
                }}),
                snapshot((100, 10), Some((100, 10)), "primary"),
                snapshot((250, 30), Some((150, 20)), "primary"),
                snapshot((300, 33), Some((50, 3)), "primary"),
            ],
        );
        let records = request_records_for_file(&child, || vec![parent.clone(), child.clone()]).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].total_tokens, 53);
        // Without its parent the child's whole history is billed once.
        assert_eq!(request_records_for_file(&child, || vec![child.clone()]).unwrap().len(), 3);
        assert_eq!(request_records_for_file(&parent, Vec::new).unwrap().len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn model_names_lose_provider_prefix_and_snapshot_dates() {
        assert_eq!(normalize_model("OpenAI/GPT-5.4-2026-03-05"), "gpt-5.4");
        assert_eq!(normalize_model("gpt-5.4-20260305"), "gpt-5.4");
        assert_eq!(normalize_model("gpt-4o-mini"), "gpt-4o-mini");
    }

    #[test]
    fn multi_frame_zstd_is_fully_decoded() {
        // Two raw-block frames ("ab" and "cd") with a skippable frame between.
        let frame = |payload: &[u8]| {
            let mut bytes = vec![0x28, 0xB5, 0x2F, 0xFD, 0x20, payload.len() as u8];
            let header = ((payload.len() as u32) << 3) | 1; // last block, raw
            bytes.extend_from_slice(&header.to_le_bytes()[..3]);
            bytes.extend_from_slice(payload);
            bytes
        };
        let mut stream = frame(b"ab");
        stream.extend_from_slice(&[0x50, 0x2A, 0x4D, 0x18, 2, 0, 0, 0, 9, 9]);
        stream.extend(frame(b"cd"));
        assert_eq!(super::super::common::decompress_zstd(&stream).unwrap(), b"abcd");
    }

    #[test]
    fn cache_writes_are_carved_out_of_input() {
        let usage = RawUsage { input: 100, cached_input: 30, cache_write_input: 20, output: 5 };
        let tokens = usage.token_counts();
        assert_eq!((tokens.input, tokens.cache_read, tokens.cache_write_5m), (50, 30, 20));
        // Malformed counts larger than the prompt never underflow.
        let odd = RawUsage { input: 10, cached_input: 50, cache_write_input: 50, output: 0 };
        let tokens = odd.token_counts();
        assert_eq!((tokens.input, tokens.cache_read, tokens.cache_write_5m), (0, 10, 0));
    }

    fn model_token_event() -> Value {
        serde_json::json!({
            "type": "event_msg",
            "timestamp": "2026-08-26T00:00:00Z",
            "payload": { "type": "token_count", "info": {
                "last_token_usage": { "input_tokens": 100, "output_tokens": 20 }
            }}
        })
    }

    #[test]
    fn request_and_summary_prices_follow_each_turn_model() {
        let rollout = ModelRollout::new(&[
            serde_json::json!({"type": "session_meta", "payload": {
                "id": "model-switch", "cwd": "/project", "model_provider": "openai"
            }}),
            serde_json::json!({"type": "turn_context", "payload": {"model": "gpt-4o"}}),
            model_token_event(),
            serde_json::json!({"type": "turn_context", "payload": {"model": "gpt-4o-mini"}}),
            model_token_event(),
        ]);

        let records = request_records_for_file(&rollout.0, Vec::new).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].model, "gpt-4o");
        assert_eq!(records[1].model, "gpt-4o-mini");
        assert!(records.iter().all(|record| record.is_priced && record.cost_usd > 0.0));
        assert!(records[0].cost_usd > records[1].cost_usd);

        let summary = stats_for_files(std::slice::from_ref(&rollout.0), chrono_tz::UTC).unwrap();
        assert_eq!(summary.tokens_by_model.get("gpt-4o"), Some(&120));
        assert_eq!(summary.tokens_by_model.get("gpt-4o-mini"), Some(&120));
        assert!(!summary.tokens_by_model.contains_key("openai"));
        assert_eq!(summary.total_cost_usd, records.iter().map(|record| record.cost_usd).sum::<f64>());
        assert_eq!(summary.daily_tokens.len(), 1);
        assert_eq!(summary.daily_tokens[0].cost_by_model, summary.cost_by_model);
    }

    #[test]
    fn missing_turn_model_stays_unpriced_instead_of_using_provider_or_previous_turn() {
        let rollout = ModelRollout::new(&[
            serde_json::json!({"type": "session_meta", "payload": {
                "id": "unknown-model", "cwd": "/project", "model_provider": "gpt-4o"
            }}),
            model_token_event(),
            serde_json::json!({"type": "turn_context", "payload": {"model": "gpt-4o"}}),
            model_token_event(),
            serde_json::json!({"type": "turn_context", "payload": {"model": " "}}),
            model_token_event(),
        ]);

        let records = request_records_for_file(&rollout.0, Vec::new).unwrap();
        assert_eq!(records.len(), 3);
        for index in [0, 2] {
            assert_eq!(records[index].model, "unknown");
            assert!(!records[index].is_priced);
            assert_eq!(records[index].cost_usd, 0.0);
        }
        assert_eq!(records[1].model, "gpt-4o");
        let summary = stats_for_files(std::slice::from_ref(&rollout.0), chrono_tz::UTC).unwrap();
        assert_eq!(summary.unpriced_models, vec!["unknown"]);
        assert_eq!(summary.tokens_by_model.get("unknown"), Some(&240));
    }

    #[test]
    fn cached_usage_is_shared_by_bills_and_summaries_without_caching_the_time_zone() {
        let rollout = ModelRollout::new(&[
            serde_json::json!({"type": "session_meta", "payload": {
                "id": "shared-usage", "cwd": "/project"
            }}),
            serde_json::json!({"type": "turn_context", "payload": {"model": "gpt-4o"}}),
            model_token_event(),
        ]);
        let cached = usage_cache::get(&rollout.0).unwrap();
        let bill = collect_requests_for_file(&rollout.0.canonicalize().unwrap()).unwrap();
        let utc = stats_for_files(std::slice::from_ref(&rollout.0), chrono_tz::UTC).unwrap();
        let pacific = stats_for_files(std::slice::from_ref(&rollout.0), chrono_tz::America::Los_Angeles).unwrap();
        assert_eq!(bill[0].session_id, "shared-usage");
        assert_eq!(bill[0].project_id, "/project");
        assert_eq!(utc.total_cost_usd, bill[0].cost_usd);
        assert_eq!(utc.daily_tokens[0].date, "2026-08-26");
        assert_eq!(pacific.daily_tokens[0].date, "2026-08-25");
        assert!(std::sync::Arc::ptr_eq(&cached, &usage_cache::get(&rollout.0).unwrap()));
    }

    #[test]
    fn unreadable_usage_is_not_returned_as_a_successful_empty_bill() {
        let rollout = ModelRollout::new(&[]);
        fs::write(&rollout.0, [0xff, b'\n']).unwrap();
        assert!(collect_requests_for_file(&rollout.0).is_err());
        fs::write(&rollout.0, format!("{}\n", model_token_event())).unwrap();
        assert_eq!(collect_requests_for_file(&rollout.0).unwrap().len(), 1);
    }

    #[test]
    fn concurrent_cache_misses_share_one_index_build() {
        let build_lock = Mutex::new(());
        let cache = Mutex::new(None);
        let build_count = AtomicUsize::new(0);
        let start = Barrier::new(4);

        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        let mut first_lookup = true;
                        get_or_build_singleflight(
                            &build_lock,
                            || {
                                let value = *cache.lock();
                                if first_lookup {
                                    first_lookup = false;
                                    start.wait();
                                }
                                value
                            },
                            || {
                                build_count.fetch_add(1, Ordering::SeqCst);
                                42
                            },
                            |value| *cache.lock() = Some(*value),
                        )
                    })
                })
                .collect();

            for handle in handles {
                assert_eq!(handle.join().unwrap(), 42);
            }
        });

        assert_eq!(build_count.load(Ordering::SeqCst), 1);
    }

    fn write_rollout(path: &Path, id: &str, cwd: &str) {
        let row = serde_json::json!({
            "type": "session_meta",
            "payload": {
                "id": id,
                "cwd": cwd,
                "source": "cli"
            }
        });
        fs::write(path, format!("{row}\n")).unwrap();
    }

    #[test]
    fn direct_chat_usage_matches_the_session_list_date_bucket() {
        let project = |cwd: &str, originator: &str| {
            let rollout = ModelRollout::new(&[
                serde_json::json!({"type": "session_meta", "payload": {
                    "cwd": cwd, "originator": originator,
                }}),
                snapshot((10, 5), Some((10, 5)), "primary"),
            ]);
            parse_usage_file(&rollout.0).unwrap().project_id
        };
        let bucket = direct_project_id("2026-10-23");
        let first = "/home/user/Codex/2026-10-23/first";
        let second = "/home/user/Codex/2026-10-23/second";
        assert_eq!(project(first, "Codex Desktop"), bucket);
        assert_eq!(project(second, "Codex Desktop"), bucket);
        assert_eq!(project(first, "codex-tui"), first);
    }

    #[test]
    fn direct_chat_date_uses_codex_desktop_scratch_path() {
        assert_eq!(
            direct_chat_date_for_cwd("/home/user/Codex/2026-10-23/chat", Some("Codex Desktop"))
                .as_deref(),
            Some("2026-10-23")
        );
        assert_eq!(
            direct_chat_date_for_cwd("/home/user/projects/chat", Some("Codex Desktop")),
            None
        );
        assert_eq!(
            direct_chat_date_for_cwd("/home/user/Codex/2026-10-23/chat", Some("codex-tui")),
            None
        );
    }

    #[test]
    fn empty_directory_detection_ignores_non_empty_dirs() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ai-session-viewer-codex-empty-dirs-{}-{unique}",
            std::process::id()
        ));
        let empty = root.join("2026").join("10").join("23");
        let non_empty = root.join("2026").join("10").join("24");
        fs::create_dir_all(&empty).unwrap();
        fs::create_dir_all(&non_empty).unwrap();
        fs::write(non_empty.join("rollout.jsonl"), "data").unwrap();

        assert!(is_empty_dir(&empty));
        assert!(!is_empty_dir(&non_empty));
        assert_eq!(
            date_component_value(&root.join("2026"), 4, 1, 9999),
            Some(2026)
        );
        assert_eq!(date_component_value(&root.join("10"), 2, 1, 12), Some(10));
        assert_eq!(date_component_value(&root.join("99"), 2, 1, 12), None);
        assert!(is_valid_codex_date(2024, 2, 29));
        assert!(!is_valid_codex_date(2026, 2, 29));
        assert!(!is_valid_codex_date(2026, 4, 31));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn empty_session_dirs_are_removed_with_emptied_parents() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ai-session-viewer-codex-remove-empty-{}-{unique}",
            std::process::id()
        ));
        // Fully empty old year: day, month and year all go.
        fs::create_dir_all(root.join("2020").join("01").join("05")).unwrap();
        // Rollout, invalid date and non-date directories stay.
        let kept_day = root.join("2021").join("02").join("03");
        fs::create_dir_all(&kept_day).unwrap();
        fs::write(kept_day.join("rollout.jsonl"), "data").unwrap();
        fs::create_dir_all(root.join("2021").join("02").join("30")).unwrap();
        fs::create_dir_all(root.join("2021").join("02").join("notes")).unwrap();
        // Active month: the empty day goes, its parents stay.
        fs::create_dir_all(root.join("2022").join("03").join("04")).unwrap();

        let removed = remove_empty_session_dirs(&root, 0, &[(2022, 3)]);

        assert_eq!(removed, 4);
        assert!(!root.join("2020").exists());
        assert!(kept_day.join("rollout.jsonl").exists());
        assert!(root.join("2021").join("02").join("30").exists());
        assert!(root.join("2021").join("02").join("notes").exists());
        assert!(!root.join("2022").join("03").join("04").exists());
        assert!(root.join("2022").join("03").exists());

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn metadata_only_rollout_is_classified_as_empty() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ai-session-viewer-codex-empty-{}-{unique}.jsonl",
            std::process::id()
        ));
        write_rollout(&path, "empty", r"C:\projects\empty");

        let scan = scan_session_file(&path);

        assert_eq!(scan.status(), SessionStatus::Empty);
        assert_eq!(scan.message_count, 0);
        assert!(scan.first_prompt.is_none());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn user_message_rollout_is_classified_as_valid() {
        use std::io::Write;

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ai-session-viewer-codex-valid-{}-{unique}.jsonl",
            std::process::id()
        ));
        write_rollout(&path, "valid", r"C:\projects\valid");
        let message = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": "检查会话" }]
            }
        });
        writeln!(
            fs::OpenOptions::new().append(true).open(&path).unwrap(),
            "{message}"
        )
        .unwrap();

        let scan = scan_session_file(&path);

        assert_eq!(scan.status(), SessionStatus::Valid);
        assert_eq!(scan.message_count, 1);
        assert_eq!(scan.first_prompt.as_deref(), Some("检查会话"));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn project_count_excludes_empty_rollouts() {
        use std::io::Write;

        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ai-session-viewer-codex-project-count-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let empty = dir.join("rollout-empty.jsonl");
        let valid = dir.join("rollout-valid.jsonl");
        let cwd = r"C:\projects\count-test";
        write_rollout(&empty, "empty", cwd);
        write_rollout(&valid, "valid", cwd);
        let message = serde_json::json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "user",
                "content": [{ "type": "input_text", "text": "有效会话" }]
            }
        });
        writeln!(
            fs::OpenOptions::new().append(true).open(&valid).unwrap(),
            "{message}"
        )
        .unwrap();

        let index = vec![
            file_meta_for(&empty).unwrap(),
            file_meta_for(&valid).unwrap(),
        ];
        let projects = projects_from_file_index(&index);

        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].session_count, 1);
        assert_eq!(index[0].status, SessionStatus::Empty);
        assert_eq!(index[1].status, SessionStatus::Valid);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reconcile_adds_rollout_created_while_viewer_was_closed() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ai-session-viewer-codex-reconcile-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();

        let existing = dir.join("rollout-existing.jsonl");
        write_rollout(&existing, "existing", r"C:\projects\existing");
        let cached = vec![file_meta_for(&existing).unwrap()];

        let added = dir.join("rollout-added.jsonl");
        write_rollout(&added, "added", r"C:\Users\zuolan\Desktop\CCS2KEIL");
        let added_path = added.to_string_lossy().into_owned();

        let (index, changed) = reconcile_file_index(cached, vec![existing, added]);

        assert!(changed);
        assert_eq!(index.len(), 2);
        assert!(index.iter().any(|entry| {
            entry.path == added_path && entry.cwd == r"C:\Users\zuolan\Desktop\CCS2KEIL"
        }));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn request_records_only_read_the_supplied_rollout() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ai-session-viewer-codex-session-cost-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();

        let target = dir.join("rollout-target.jsonl");
        let other = dir.join("rollout-other.jsonl");
        let token_event = serde_json::json!({
            "timestamp": "2026-08-26T00:00:00Z",
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "last_token_usage": {
                        "input_tokens": 10,
                        "output_tokens": 5
                    }
                }
            }
        });
        write_rollout(&target, "target", r"C:\projects\target");
        fs::OpenOptions::new()
            .append(true)
            .open(&target)
            .and_then(|mut file| {
                use std::io::Write;
                writeln!(file, "{token_event}")
            })
            .unwrap();
        write_rollout(&other, "other", r"C:\projects\other");

        let records = request_records_for_file(&target, || {
            panic!("a standalone rollout must not enumerate session directories")
        })
        .unwrap();

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].session_id, "target");
        assert_eq!(records[0].input_tokens, 10);
        assert_eq!(records[0].output_tokens, 5);
        assert_eq!(records[0].file_path, target.to_string_lossy().into_owned());

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn usage_round_trips_through_the_compact_disk_form() {
        let usage = UsageFile {
            session_id: "s".to_string(),
            project_id: "/p".to_string(),
            parent_thread_id: Some("parent".to_string()),
            started_at: None,
            signatures: vec![(
                "2026-11-01T00:00:00Z".to_string(),
                TokenSignature { total: Some(RawUsage { input: 9, cached_input: 4, cache_write_input: 1, output: 2 }), last: None },
            )],
            events: vec![TokenEvent {
                timestamp: "2026-11-01T00:00:00Z".to_string(),
                model: "gpt-5.4".to_string(),
                usage: RawUsage { input: 9, cached_input: 4, cache_write_input: 1, output: 2 },
                replay_offset: 0,
            }],
        };
        let json = serde_json::to_string(&usage).unwrap();
        assert!(json.contains(r#""u":[9,4,1,2]"#));
        let back: UsageFile = serde_json::from_str(&json).unwrap();
        assert_eq!(back.parent_thread_id.as_deref(), Some("parent"));
        assert_eq!(back.signatures[0].1, usage.signatures[0].1);
        assert_eq!(back.events[0].usage, usage.events[0].usage);
        assert_eq!(back.events[0].replay_offset, 0);
    }
}
