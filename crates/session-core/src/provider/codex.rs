use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};

mod usage_cache;

use chrono_tz::Tz;
use parking_lot::Mutex;
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::common::{system_time_rfc3339, truncate_ellipsis};
use crate::parser::path_encoder::short_name_from_path;
use crate::usage_ledger::{
    self, DeletedFile, DeletedView, FileUsage, LedgerRequest, LiveFile, UsageLedger,
};

use crate::models::message::{
    base64_decoded_len, split_image_data_url, DisplayContentBlock, DisplayMessage, MessageImage,
    PaginatedMessages,
};
use crate::models::project::ProjectEntry;
use crate::models::session::{SessionIndexEntry, SessionStatus};
use crate::models::stats::TokenUsageSummary;
use crate::state::{
    clear_message_cache, clear_message_cache_for_path, get_cached_full_messages, get_cached_page,
    paginate_from_range, store_full_messages_at, store_partial_messages_at, tail_window_len,
    FileSignature,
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
// Bumped to 10: the index also covers `.jsonl.zst` and `archived_sessions/`,
// is validated by the full file signature, and marks compressed rollouts whose
// messages are still to be counted.
// Bumped to 11: the context Codex injects (`AGENTS.md`, environment) is no
// longer taken for the first prompt or counted as a message.
// Bumped to 12: the first prompt leaves out attachment and editor context.
// Bumped to 13: subagent notifications and interruption notes are neither the
// first prompt nor counted as messages.
// Bumped to 14: a first prompt that answers Codex's questions is the answer.
const DISK_CACHE_VERSION: u32 = 14;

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
    /// Derived from `file_index` in memory, never stored.
    #[serde(skip)]
    projects: Option<Vec<ProjectEntry>>,
    #[serde(skip)]
    sessions_by_project: HashMap<String, Vec<SessionIndexEntry>>,
    /// One entry per rollout file (session metadata, visibility summary and
    /// file timestamps), built once via a parallel scan and reused by the
    /// project list, session list and invalid-session scans.
    #[serde(default)]
    file_index: Option<Vec<CodexFileMeta>>,
    /// Entries of a dropped or stored index. The next build keeps those whose
    /// file is unchanged, so counts are not lost by a refresh or restart.
    #[serde(skip)]
    reusable: Vec<CodexFileMeta>,
}

/// Persistent per-file record. The signature validates both the session
/// metadata and visibility summary, so unchanged rollouts never need to be
/// reopened.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct CodexFileMeta {
    path: String,
    signature: FileSignature,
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
    /// Only the head was read; `message_count` is a lower bound until the
    /// background count (see `spawn_pending_counts`) fills it in. A pending
    /// entry is always `Valid`: an uncounted session must never be offered
    /// for clean-up as an empty one.
    #[serde(default)]
    count_pending: bool,
    status: SessionStatus,
}

fn disk_cache_path() -> Option<PathBuf> {
    // Unit tests must not touch the user's cache.
    if cfg!(test) {
        return None;
    }
    crate::app_dir::cache_file("codex-list-cache.json")
}

/// The stored index is only a source of reusable entries: the first request
/// reconciles it with the files on disk (with progress reporting) and derives
/// the lists again.
fn read_disk_cache() -> CodexDiskCache {
    let reusable = disk_cache_path()
        .and_then(|path| crate::app_dir::read_json_cache::<CodexDiskCache>(&path))
        .filter(|cache| cache.version == DISK_CACHE_VERSION)
        .and_then(|cache| cache.file_index)
        .unwrap_or_default();
    CodexDiskCache {
        reusable,
        ..CodexDiskCache::default()
    }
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
    // Between a reset and the next build there is nothing worth storing;
    // writing would drop the finished counts on disk.
    if cache.file_index.is_none() {
        return;
    }
    if let Some(path) = disk_cache_path() {
        let _ = crate::app_dir::write_json_cache(&path, cache);
    }
}

fn cached_projects() -> Option<Vec<ProjectEntry>> {
    cache_state().lock().projects.clone()
}

fn store_projects(entries: &[ProjectEntry]) {
    cache_state().lock().projects = Some(entries.to_vec());
}

fn cached_project_sessions(cwd: &str) -> Option<Vec<SessionIndexEntry>> {
    cache_state().lock().sessions_by_project.get(cwd).cloned()
}

fn cached_file_index() -> Option<Vec<CodexFileMeta>> {
    cache_state().lock().file_index.clone()
}

fn store_file_index(index: &[CodexFileMeta]) {
    let cache = {
        let mut cache = cache_state().lock();
        cache.version = DISK_CACHE_VERSION;
        cache.file_index = Some(index.to_vec());
        cache.clone()
    };
    save_disk_cache(&cache);
}

fn store_project_sessions(cwd: &str, entries: &[SessionIndexEntry]) {
    cache_state()
        .lock()
        .sessions_by_project
        .insert(cwd.to_string(), entries.to_vec());
}

pub fn invalidate_sessions_cache() {
    let _guard = file_index_build_lock().lock();
    {
        let mut cache = cache_state().lock();
        let previous = std::mem::take(&mut *cache);
        cache.reusable = previous.file_index.unwrap_or(previous.reusable);
    }
    clear_message_cache();
    usage_cache::prune_missing();
}

/// Maximum size for text content blocks sent to frontend (20KB)
const MAX_TEXT_BLOCK_SIZE: usize = 20_000;
/// Maximum size for tool output blocks sent to frontend (30KB)
const MAX_OUTPUT_BLOCK_SIZE: usize = 30_000;
/// Maximum size for function call arguments (10KB)
const MAX_ARGS_SIZE: usize = 10_000;

// ── Directory scanning ──

/// `$CODEX_HOME` (ignored when empty), else `~/.codex`.
pub fn get_codex_home() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .filter(|home| !home.is_empty())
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

pub fn get_archived_sessions_dir() -> Option<PathBuf> {
    get_codex_home().map(|home| home.join(ARCHIVED_DIR))
}

const ARCHIVED_DIR: &str = "archived_sessions";

/// `rollout-*.jsonl` or `rollout-*.jsonl.zst` (written by Codex when it
/// compresses idle threads).
pub(crate) fn is_rollout_name(name: &str) -> bool {
    name.starts_with("rollout-") && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst"))
}

pub fn is_compressed_rollout(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "zst")
}

pub fn is_archived_rollout(path: &Path) -> bool {
    path.parent()
        .is_some_and(|parent| parent.components().any(|part| part.as_os_str() == ARCHIVED_DIR))
}

/// The path without a `.zst` suffix. Codex itself records compressed threads
/// under this name.
pub(crate) fn plain_rollout_path(path: &Path) -> PathBuf {
    if is_compressed_rollout(path) {
        path.with_extension("")
    } else {
        path.to_path_buf()
    }
}

/// Plain before compressed, then `sessions/` before `archived_sessions/`.
fn rollout_rank(path: &Path) -> (bool, bool) {
    (is_compressed_rollout(path), is_archived_rollout(path))
}

/// Every place the thread stored at `path` may live under `home`, best form
/// first. Compressing replaces `x.jsonl` with `x.jsonl.zst`; archiving moves
/// the file between the two roots under the same name.
pub(crate) fn rollout_forms(home: Option<&Path>, path: &Path) -> Vec<PathBuf> {
    let plain = plain_rollout_path(path);
    let Some(name) = plain.file_name().and_then(|name| name.to_str()) else {
        return vec![path.to_path_buf()];
    };
    let mut plain_paths = vec![plain.clone()];
    if let Some(home) = home {
        if let Some(date) = name.strip_prefix("rollout-").and_then(leading_date) {
            let mut dir = home.join("sessions");
            dir.extend(date.split('-'));
            plain_paths.push(dir.join(name));
        }
        plain_paths.push(home.join(ARCHIVED_DIR).join(name));
    }
    let mut forms: Vec<PathBuf> = plain_paths
        .into_iter()
        .flat_map(|plain| {
            let compressed = plain.with_file_name(format!("{name}.zst"));
            [plain, compressed]
        })
        .collect();
    // Stable: the directory of `path` itself wins between equal forms.
    forms.sort_by_key(|form| rollout_rank(form));
    forms.dedup();
    forms
}

/// Where the thread recorded at `path` is now: `path` itself when it exists,
/// else the same rollout in its other form (compressed, archived, …).
pub(crate) fn resolve_rollout_path(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    if !path.file_name().and_then(|name| name.to_str()).is_some_and(is_rollout_name) {
        return None;
    }
    rollout_forms(get_codex_home().as_deref(), path)
        .into_iter()
        .find(|form| form.is_file())
}

/// Every form of the thread at `path` that exists, `path` first.
pub(crate) fn existing_forms(path: &Path) -> Vec<PathBuf> {
    existing_forms_in(get_codex_home().as_deref(), path)
}

fn existing_forms_in(home: Option<&Path>, path: &Path) -> Vec<PathBuf> {
    let mut files = vec![path.to_path_buf()];
    if !path.file_name().and_then(|name| name.to_str()).is_some_and(is_rollout_name) {
        return files;
    }
    // Compared in canonical form: one file can be spelled in several ways.
    let mut seen: HashSet<PathBuf> = path.canonicalize().into_iter().collect();
    for form in rollout_forms(home, path) {
        if form.is_file() && form.canonicalize().is_ok_and(|canonical| seen.insert(canonical)) {
            files.push(form);
        }
    }
    files
}

/// The spelling the index uses for a rollout: below `$CODEX_HOME` as
/// configured, without the `\\?\` prefix that canonicalized paths carry on
/// Windows. Without this one session would be indexed twice.
pub(crate) fn indexed_path(path: &Path) -> PathBuf {
    let plain = crate::paths::strip_verbatim(path);
    let Some(home) = get_codex_home() else {
        return plain;
    };
    if plain.starts_with(&home) {
        return plain;
    }
    let below_home = home.canonicalize().ok().and_then(|canonical| {
        let canonical = crate::paths::strip_verbatim(&canonical);
        plain.strip_prefix(&canonical).ok().map(|rel| home.join(rel))
    });
    below_home.unwrap_or(plain)
}

/// Every rollout under `sessions/<y>/<m>/<d>/` and `archived_sessions/`,
/// plain or compressed. A thread present in several forms is listed once:
/// the plain file first, then the one in `sessions/`.
pub fn scan_all_session_files() -> Vec<PathBuf> {
    get_codex_home().map(|home| scan_rollouts(&home)).unwrap_or_default()
}

/// Whether a rollout can be opened and its beginning read (and decoded).
pub(crate) fn probe_rollout(path: &Path) -> Result<(), String> {
    visit_lines(path, |_, _| false).map(|_| ())
}

pub(crate) fn scan_rollouts(home: &Path) -> Vec<PathBuf> {
    /// `dated`: only accept files exactly `depth` directories down, the
    /// layout `paths::validate_session_file` requires below `sessions/`.
    fn collect(dir: &Path, depth: usize, dated: bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            // `is_dir` follows links, like the listing always did.
            if path.is_dir() {
                if depth > 0 {
                    collect(&path, depth - 1, dated, out);
                }
            } else if (depth == 0 || !dated)
                && entry.file_name().to_str().is_some_and(is_rollout_name)
            {
                out.push(path);
            }
        }
    }

    let mut candidates = Vec::new();
    collect(&home.join("sessions"), 3, true, &mut candidates);
    collect(&home.join(ARCHIVED_DIR), 3, false, &mut candidates);

    let mut files: Vec<PathBuf> = Vec::with_capacity(candidates.len());
    let mut index_by_name: HashMap<std::ffi::OsString, usize> = HashMap::new();
    for path in candidates {
        let plain = plain_rollout_path(&path);
        let Some(name) = plain.file_name() else { continue };
        match index_by_name.get(name) {
            Some(&index) => {
                if rollout_rank(&path) < rollout_rank(&files[index]) {
                    files[index] = path;
                }
            }
            None => {
                index_by_name.insert(name.to_os_string(), files.len());
                files.push(path);
            }
        }
    }
    files
}

/// A line reader over a plain or zstd-compressed rollout; compressed
/// rollouts are decoded as they are read, never inflated as a whole.
pub(crate) fn open_rollout(path: &Path) -> Result<Box<dyn BufRead>, String> {
    let file = fs::File::open(path).map_err(|error| format!("打开会话失败：{error}"))?;
    if is_compressed_rollout(path) {
        let frames = super::common::ZstdFrames::new(BufReader::with_capacity(64 * 1024, file));
        Ok(Box::new(BufReader::with_capacity(128 * 1024, frames)))
    } else {
        Ok(Box::new(BufReader::new(file)))
    }
}

/// Feed every non-empty line and its physical line number to `visit` until
/// it returns `false`. Lines that are not UTF-8 are skipped but numbered. A
/// file that breaks off half-way (damaged archive) keeps what was read and
/// yields `Ok(false)`; `Ok(true)` means the end (or `visit`'s stop) was reached.
fn visit_lines(path: &Path, mut visit: impl FnMut(usize, &str) -> bool) -> Result<bool, String> {
    let mut reader = open_rollout(path)?;
    let mut buffer = Vec::new();
    let mut index = 0usize;
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) => return Ok(true),
            Ok(_) => {}
            Err(error) if index == 0 => return Err(format!("读取会话失败：{error}")),
            Err(error) => {
                eprintln!("[codex] {} 只读取到第 {index} 行：{error}", path.display());
                return Ok(false);
            }
        }
        if let Ok(line) = std::str::from_utf8(&buffer) {
            let line = line.trim_start_matches('\u{feff}').trim();
            if !line.is_empty() && !visit(index, line) {
                return Ok(true);
            }
        }
        index += 1;
    }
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
    // `archived_sessions/` is flat; the file name carries the same date.
    path.file_name()?
        .to_str()?
        .strip_prefix("rollout-")
        .and_then(leading_date)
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
    /// When the thread was started. Unlike the file's creation time it
    /// survives compression, archiving and copying to another machine.
    pub started_at: Option<String>,
}

/// How far into a rollout file we'll scan looking for the `session_meta`
/// row. Most rollouts have it on line 1, but newer codex builds and the
/// app-server can prepend a handful of housekeeping rows. Reading a few
/// dozen lines up front is cheap and avoids "session is searchable but
/// missing from the project list" mismatches.
const SESSION_META_SCAN_LINES: usize = 50;

pub fn extract_session_meta(path: &Path) -> Option<SessionMeta> {
    let mut meta = None;
    visit_lines(path, |index, line| {
        if index >= SESSION_META_SCAN_LINES {
            return false;
        }
        meta = session_meta_from_line(line);
        meta.is_none()
    })
    .ok()?;
    meta
}

fn session_meta_from_line(line: &str) -> Option<SessionMeta> {
    if !line.contains("\"session_meta\"") {
        return None;
    }
    let row: Value = serde_json::from_str(line).ok()?;
    if row.get("type").and_then(Value::as_str) != Some("session_meta") {
        return None;
    }
    let payload = row.get("payload")?;
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(String::from);

    // Use a *blocklist* rather than an allowlist for the `source` field.
    // Anything we know is non-interactive (`exec`, `mcp`, the `subagent`
    // object) gets hidden from the project list, but new/unknown source names
    // default to "interactive" so the user still sees them.
    let is_interactive = match payload.get("source") {
        Some(Value::String(source)) => source != "exec" && source != "mcp",
        Some(Value::Object(_)) => false, // subagent object
        _ => true,                       // missing / unknown shape → assume interactive
    };

    Some(SessionMeta {
        id: text(payload.get("id")).unwrap_or_default(),
        cwd: text(payload.get("cwd")).unwrap_or_default(),
        cli_version: text(payload.get("cli_version")),
        model_provider: text(payload.get("model_provider")),
        git_branch: text(payload.get("git").and_then(|git| git.get("branch"))),
        is_interactive,
        originator: text(payload.get("originator")),
        started_at: super::common::rfc3339_from_json(
            payload.get("timestamp").or_else(|| row.get("timestamp")),
        ),
    })
}

// ── Single-pass file scan ──

/// How much of a rollout a list scan reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanDepth {
    /// Only what the list needs at once: the metadata and the first prompt.
    Head,
    Full,
}

/// Compressed rollouts up to this size are counted right away; decoding
/// them takes a few milliseconds.
const FULL_SCAN_COMPRESSED_BYTES: u64 = 128 * 1024;
/// A head scan gives up looking for the first prompt after this many bytes.
const HEAD_SCAN_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct SessionFileScan {
    meta: Option<SessionMeta>,
    first_prompt: Option<String>,
    message_count: u32,
    has_visible_activity: bool,
    /// A head scan stopped before the end of the file.
    pending: bool,
    /// The file broke off (damaged archive); the counts cover what was read.
    damaged: bool,
}

impl SessionFileScan {
    /// Only a rollout read to its very end can be called empty: "empty"
    /// sessions are offered for bulk clean-up.
    fn status(&self) -> SessionStatus {
        if self.has_visible_activity || self.pending || self.damaged {
            SessionStatus::Valid
        } else {
            SessionStatus::Empty
        }
    }
}

/// Read a rollout once and extract meta + first_prompt + message count.
/// `message_count` counts user/assistant messages; tool calls and reasoning
/// only make the session visible. Non-interactive rollouts stop after their
/// metadata, because no list shows them.
fn scan_session_file(path: &Path, depth: ScanDepth) -> Result<SessionFileScan, String> {
    let mut scan = SessionFileScan::default();
    let mut bytes = 0usize;
    let complete = visit_lines(path, |index, line| {
        bytes += line.len();
        if scan.meta.is_none() {
            if index >= SESSION_META_SCAN_LINES {
                return false;
            }
            scan.meta = session_meta_from_line(line);
            if let Some(meta) = &scan.meta {
                return meta.is_interactive;
            }
        }
        // Quotes inside JSON strings are escaped, so these only match real
        // values and most lines are skipped without parsing them.
        if line.contains("\"response_item\"")
            && (!scan.has_visible_activity || line.contains("\"message\""))
        {
            if let Ok(row) = serde_json::from_str::<Value>(line) {
                if let Some(message) = display_message_from_row(&row, index) {
                    scan.has_visible_activity = true;
                    let payload = row.get("payload");
                    let kind = payload.and_then(|payload| payload.get("type"));
                    if kind.and_then(Value::as_str) == Some("message") && message.role != "system" {
                        scan.message_count += 1;
                        if scan.first_prompt.is_none() && message.role == "user" {
                            scan.first_prompt = payload
                                .and_then(extract_first_prompt_text)
                                .map(|text| truncate_ellipsis(&text, 200));
                        }
                    }
                }
            }
        }
        if depth == ScanDepth::Head && (scan.first_prompt.is_some() || bytes > HEAD_SCAN_BYTES) {
            scan.pending = true;
            return false;
        }
        true
    })?;
    scan.damaged = !complete;
    Ok(scan)
}

/// Read a rollout to its end, bypassing every cache, before a clean-up that
/// only means to remove empty sessions. `Err` (with the reason) when it has
/// visible messages or cannot be read completely. An explicit delete by the
/// user never asks this.
pub fn ensure_rollout_is_empty(path: &Path) -> Result<(), String> {
    let before = FileSignature::of(path).ok_or("无法读取会话文件，未清理")?;
    let mut has_messages = false;
    let complete = visit_lines(path, |index, line| {
        has_messages = line.contains("\"response_item\"")
            && serde_json::from_str::<Value>(line)
                .is_ok_and(|row| display_message_from_row(&row, index).is_some());
        !has_messages
    })?;
    if has_messages {
        return Err("该会话包含消息，不是空会话，未清理".to_string());
    }
    if !complete {
        return Err("会话文件无法完整读取，不能确认为空，未清理".to_string());
    }
    if FileSignature::of(path) != Some(before) {
        return Err("会话文件正在变化，未清理".to_string());
    }
    Ok(())
}

/// The first prompt of a rollout as the session list shows it.
pub(crate) fn first_prompt(path: &Path) -> Option<String> {
    scan_session_file(path, ScanDepth::Head).ok()?.first_prompt
}

/// The first text of a user message that the user wrote, for titles.
pub(crate) fn extract_first_prompt_text(payload: &Value) -> Option<String> {
    prompt_texts(payload).next().map(Cow::into_owned)
}

/// What the user wrote in a message: its texts without the attachment and
/// editor context Codex puts around them, and only the answers of a reply to
/// Codex's questions.
fn prompt_texts(payload: &Value) -> impl Iterator<Item = Cow<'_, str>> {
    // Images are wrapped in text parts of their own: `<image name=… path=…>`
    // before and `</image>` after the picture.
    fn is_image_tag(text: &str) -> bool {
        text == "</image>"
            || (text == "<image>" || text.starts_with("<image "))
                && text.find('>') == Some(text.len() - 1)
    }

    let content = payload.get("content");
    let parts = content.and_then(Value::as_array).into_iter().flatten();
    content
        .and_then(Value::as_str)
        .into_iter()
        .chain(parts.filter_map(|part| part.get("text").and_then(Value::as_str)))
        .filter(|text| !is_image_tag(text.trim()))
        .map(|text| match question_replies(text) {
            Some(replies) => Cow::Owned(
                replies
                    .iter()
                    .map(|reply| reply.answer.trim())
                    .filter(|answer| !answer.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            None => Cow::Borrowed(request_text(text)),
        })
        .filter(|text| !text.is_empty())
}

/// One answered question of a [`question_replies`] message.
#[derive(Deserialize)]
struct QuestionReply {
    question: String,
    answer: String,
}

/// The answers to questions Codex asked without waiting. The app sends them
/// as a user message holding nothing but tagged JSON; `None` for other texts.
fn question_replies(text: &str) -> Option<Vec<QuestionReply>> {
    let json = text
        .trim()
        .strip_prefix("<send_user_message_question_reply>")?
        .strip_suffix("</send_user_message_question_reply>")?;
    serde_json::from_str::<Vec<QuestionReply>>(json)
        .ok()
        .filter(|replies| !replies.is_empty())
}

/// A user text as it is shown: replies become the quoted question followed by
/// the answer, everything else stays as recorded.
fn user_text(text: &str) -> Cow<'_, str> {
    let Some(replies) = question_replies(text) else {
        return Cow::Borrowed(text);
    };
    let shown: Vec<String> = replies
        .iter()
        .map(|reply| {
            let question: Vec<String> =
                reply.question.trim().lines().map(|line| format!("> {line}")).collect();
            format!("{}\n\n{}", question.join("\n"), reply.answer.trim()).trim().to_string()
        })
        .collect();
    Cow::Owned(shown.join("\n\n"))
}

/// The request in a prompt that starts with context the Codex apps add, such
/// as `# Files mentioned by the user:` or `# Context from my IDE setup:`. The
/// request follows a heading of its own; a text without both is returned
/// whole. Empty when only files were sent.
pub(crate) fn request_text(text: &str) -> &str {
    const REQUEST_HEADINGS: [&str; 2] = ["## My request:", "## My request for Codex:"];

    let text = text.trim();
    let first_line = text.lines().next().unwrap_or("").trim_end();
    let has_context = (first_line.starts_with("# ") && first_line.ends_with(':'))
        || first_line.starts_with("<in-app-browser-context")
        || REQUEST_HEADINGS.contains(&first_line);
    if !has_context {
        return text;
    }
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        end += line.len();
        if REQUEST_HEADINGS.contains(&line.trim()) {
            return text[end..].trim();
        }
    }
    text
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

/// Read one rollout file's `session_meta` + timestamps into an index entry.
/// `None` when the file has no `session_meta` row (or can't be read). Large
/// compressed rollouts are only read up to their first prompt and counted
/// later, so the first listing doesn't decode gigabytes.
fn file_meta_for(path: &Path) -> Option<CodexFileMeta> {
    let signature = FileSignature::of(path)?;
    let depth = if is_compressed_rollout(path) && signature.len > FULL_SCAN_COMPRESSED_BYTES {
        ScanDepth::Head
    } else {
        ScanDepth::Full
    };
    let scan = scan_session_file(path, depth).ok()?;
    file_meta_from_scan(path, signature, scan)
}

/// `signature` was taken before the scan: when the file changed meanwhile,
/// the entry no longer matches it and is read again.
fn file_meta_from_scan(
    path: &Path,
    signature: FileSignature,
    scan: SessionFileScan,
) -> Option<CodexFileMeta> {
    let status = scan.status();
    let meta = scan.meta?;
    let file_meta = fs::metadata(path).ok();
    let modified = file_meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .map(system_time_rfc3339);
    let created = meta.started_at.or_else(|| {
        file_meta
            .as_ref()
            .and_then(|m| m.created().ok())
            .map(system_time_rfc3339)
    });
    Some(CodexFileMeta {
        path: path.to_string_lossy().to_string(),
        signature,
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
        count_pending: scan.pending,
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

/// Build the per-file index in parallel, reusing every stored entry whose
/// file is unchanged. This is the only place that opens every file; the
/// project/session lists are then derived from this in-memory index.
fn build_file_index() -> Vec<CodexFileMeta> {
    let cached = std::mem::take(&mut cache_state().lock().reusable);
    let files = scan_all_session_files();
    let progress =
        crate::scan_progress::begin(crate::scan_progress::Phase::Index, files.len() as u64);
    let index = reconcile_file_index(cached, files, || crate::scan_progress::inc(progress));
    crate::scan_progress::finish(progress);
    index
}

/// Bring a stored index in line with the current rollout files. Entries with
/// an unchanged signature are kept; only new or modified files are opened.
fn reconcile_file_index(
    cached: Vec<CodexFileMeta>,
    files: Vec<PathBuf>,
    on_file: impl Fn() + Sync,
) -> Vec<CodexFileMeta> {
    let cached: HashMap<String, CodexFileMeta> = cached
        .into_iter()
        .map(|entry| (entry.path.clone(), entry))
        .collect();
    files
        .into_par_iter()
        .filter_map(|path| {
            let known = cached
                .get(&*path.to_string_lossy())
                .filter(|entry| FileSignature::of(&path) == Some(entry.signature));
            let entry = match known {
                Some(entry) => Some(entry.clone()),
                None => file_meta_for(&path),
            };
            on_file();
            entry
        })
        .collect()
}

/// Incrementally update the index for changed rollout files (called by the fs
/// watcher) instead of wiping the whole Codex cache. Only the changed files are
/// re-read; the affected projects' session lists and the project aggregate are
/// dropped so they rebuild from the still-warm index — no full tree walk.
///
/// A thread is identified by its rollout name, not its path: compressing,
/// archiving or restoring one form replaces the entry of the other.
pub fn invalidate_paths(changed: &[PathBuf]) {
    let mut rollouts: HashMap<std::ffi::OsString, PathBuf> = HashMap::new();
    for path in changed {
        if !path.file_name().and_then(|name| name.to_str()).is_some_and(is_rollout_name) {
            continue;
        }
        clear_message_cache_for_path(path);
        usage_cache::invalidate(path);
        let path = indexed_path(path);
        if let Some(name) = plain_rollout_path(&path).file_name() {
            rollouts.insert(name.to_os_string(), path);
        }
    }
    if rollouts.is_empty() {
        return;
    }

    // A cold index build and watcher invalidation must be ordered. Otherwise
    // the watcher can observe an empty cache, return, and then be overwritten
    // by a scan that started before the file change.
    let _guard = file_index_build_lock().lock();

    // No warm index → nothing to preserve; drop derived caches so they rebuild
    // lazily (a single parallel scan), and we're done.
    {
        let mut cache = cache_state().lock();
        if cache.file_index.is_none() {
            // The next build must read these files, whatever their signature.
            cache.reusable.retain(|fm| {
                !plain_rollout_path(Path::new(&fm.path))
                    .file_name()
                    .is_some_and(|name| rollouts.contains_key(name))
            });
            cache.projects = None;
            cache.sessions_by_project.clear();
            return;
        }
    }

    // Re-read changed files off-lock (file I/O), then splice under lock.
    let home = get_codex_home();
    let updates: HashMap<std::ffi::OsString, Option<CodexFileMeta>> = rollouts
        .into_iter()
        .map(|(name, path)| {
            let current = rollout_forms(home.as_deref(), &path)
                .into_iter()
                .find(|form| form.is_file());
            (name, current.and_then(|form| file_meta_for(&form)))
        })
        .collect();

    let snapshot = {
        let mut cache = cache_state().lock();
        let mut index = cache.file_index.take().unwrap_or_default();
        let affected = splice_updates(&mut index, updates);
        cache.file_index = Some(index);
        for key in &affected {
            cache.sessions_by_project.remove(key);
        }
        cache.projects = None;
        cache.clone()
    };
    save_disk_cache(&snapshot);
    spawn_pending_counts();
}

/// Replace every entry of the named rollouts; returns the affected projects.
fn splice_updates(
    index: &mut Vec<CodexFileMeta>,
    updates: HashMap<std::ffi::OsString, Option<CodexFileMeta>>,
) -> HashSet<String> {
    let mut affected = HashSet::new();
    index.retain(|fm| {
        let plain = plain_rollout_path(Path::new(&fm.path));
        let replaced = plain.file_name().is_some_and(|name| updates.contains_key(name));
        if replaced {
            affected.insert(project_key_for(fm));
        }
        !replaced
    });
    for fm in updates.into_values().flatten() {
        affected.insert(project_key_for(&fm));
        index.push(fm);
    }
    affected
}

fn load_or_build_file_index() -> Vec<CodexFileMeta> {
    let index = get_or_build_singleflight(
        file_index_build_lock(),
        cached_file_index,
        build_file_index,
        |index| store_file_index(index),
    );
    if index.iter().any(|fm| fm.count_pending) {
        spawn_pending_counts();
    }
    index
}

// ── Background message counts ──

/// Results are published (and persisted) in batches of this many files, so a
/// restart continues where the last run stopped.
const COUNT_BATCH: usize = 32;

/// Count the messages of compressed rollouts whose head is all that was read
/// so far. One run at a time, on a few threads, newest sessions first.
fn spawn_pending_counts() {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    /// Cleared even when a worker panics.
    struct Running;
    impl Drop for Running {
        fn drop(&mut self) {
            RUNNING.store(false, Ordering::SeqCst);
        }
    }

    // Unit tests never count the user's real sessions.
    if cfg!(test) || RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let running = Running;
    // On failure the closure, and with it `running`, is dropped.
    let _ = std::thread::Builder::new()
        .name("asv-codex-count".to_string())
        .spawn(move || {
            let _running = running;
            count_pending_sessions();
        });
}

fn count_pending_sessions() {
    let workers = std::thread::available_parallelism()
        .map_or(1, |cores| cores.get() / 4)
        .clamp(1, 3);
    // A file that cannot be counted is tried once per version and run.
    let mut attempted: HashSet<(String, FileSignature)> = HashSet::new();
    loop {
        let mut batch: Vec<(String, FileSignature)> = {
            let cache = cache_state().lock();
            cache
                .file_index
                .iter()
                .flatten()
                .filter(|fm| fm.count_pending)
                .map(|fm| (fm.path.clone(), fm.signature))
                .filter(|key| !attempted.contains(key))
                .collect()
        };
        if batch.is_empty() {
            return;
        }
        batch.sort_by_key(|(_, signature)| std::cmp::Reverse(signature.modified_key));
        batch.truncate(COUNT_BATCH);

        let next = AtomicUsize::new(0);
        let counted: Mutex<Vec<(FileSignature, CodexFileMeta)>> = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    while let Some((path, signature)) = batch.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if let Some(entry) = count_messages(Path::new(path)) {
                            counted.lock().push((*signature, entry));
                        }
                    }
                });
            }
        });
        attempted.extend(batch);

        let snapshot = {
            let mut cache = cache_state().lock();
            let changed = publish_counts(&mut cache, counted.into_inner());
            changed.then(|| cache.clone())
        };
        if let Some(snapshot) = snapshot {
            save_disk_cache(&snapshot);
            notify_counts_changed();
        }
    }
}

type CountsListener = Box<dyn Fn() + Send + Sync>;

fn counts_listener() -> &'static OnceLock<CountsListener> {
    static LISTENER: OnceLock<CountsListener> = OnceLock::new();
    &LISTENER
}

/// Register the callback that tells the UI to reload its lists after message
/// counts were filled in (once per batch).
pub fn on_counts_changed(listener: impl Fn() + Send + Sync + 'static) {
    let _ = counts_listener().set(Box::new(listener));
}

fn notify_counts_changed() {
    if let Some(listener) = counts_listener().get() {
        listener();
    }
}

/// A complete entry for one rollout. A result is only used when the file did
/// not change while it was read; otherwise it is read once more.
fn count_messages(path: &Path) -> Option<CodexFileMeta> {
    for _ in 0..2 {
        let before = FileSignature::of(path)?;
        let scan = scan_session_file(path, ScanDepth::Full).ok()?;
        if FileSignature::of(path) == Some(before) {
            return file_meta_from_scan(path, before, scan);
        }
    }
    None
}

/// Fill counted entries in; returns whether any was used. `counted` pairs
/// each with the signature its pending entry had, so an entry the watcher
/// replaced meanwhile is kept.
fn publish_counts(cache: &mut CodexDiskCache, counted: Vec<(FileSignature, CodexFileMeta)>) -> bool {
    let mut counted: HashMap<String, (FileSignature, CodexFileMeta)> = counted
        .into_iter()
        .map(|(started, entry)| (entry.path.clone(), (started, entry)))
        .collect();
    let mut affected = HashSet::new();
    for fm in cache
        .file_index
        .iter_mut()
        .flatten()
        .chain(cache.reusable.iter_mut())
        .filter(|fm| fm.count_pending)
    {
        let Some((started, entry)) = counted.remove(&fm.path) else {
            continue;
        };
        if fm.signature == started || fm.signature == entry.signature {
            affected.insert(project_key_for(fm));
            *fm = entry;
            affected.insert(project_key_for(fm));
        }
    }
    for key in &affected {
        cache.sessions_by_project.remove(key);
    }
    if !affected.is_empty() {
        cache.projects = None;
    }
    !affected.is_empty()
}

/// Whether an indexed file belongs to the given project id. Unified across all
/// three project kinds (real cwd, `<codex-unrooted>/DATE`, `<codex-direct>/DATE`)
/// by comparing the file's own derived bucket key against the requested id.
fn file_matches_project(fm: &CodexFileMeta, project_id: &str) -> bool {
    fm.is_interactive && project_key_for(fm) == project_id
}

/// Listed files that `wanted` accepts. Self-heals entries whose file was
/// moved out from under us (deleted, archived or compressed while no watcher
/// event arrived): they are looked up again under their other forms, so a
/// session neither lingers as a ghost nor drops out of the list.
fn listed_files(wanted: impl Fn(&CodexFileMeta) -> bool) -> Vec<CodexFileMeta> {
    let current = || -> (Vec<CodexFileMeta>, Vec<CodexFileMeta>) {
        load_or_build_file_index()
            .into_iter()
            .filter(|fm| fm.is_interactive && wanted(fm))
            .partition(|fm| Path::new(&fm.path).is_file())
    };
    let (live, missing) = current();
    if missing.is_empty() {
        return live;
    }
    let missing: Vec<PathBuf> = missing.into_iter().map(|fm| PathBuf::from(fm.path)).collect();
    invalidate_paths(&missing);
    current().0
}

fn projects_from_file_index(index: &[CodexFileMeta]) -> Vec<ProjectEntry> {
    let mut project_map: HashMap<String, ProjectEntry> = HashMap::new();

    for fm in index {
        if !fm.is_interactive {
            continue;
        }

        // Drop entries whose rollout file has since vanished (archived/deleted
        // in Codex desktop, etc.) so a ghost project/session-count doesn't
        // outlive the file. Mirrors the self-heal in `listed_files`; this scan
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
                worktree_of: None,
                worktree_name: None,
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
    Ok(projects_from_file_index(&listed_files(|_| true)))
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
    // Read plain rollouts again even if they look unchanged. Compressed ones
    // are never edited in place, and counting them all again takes minutes.
    cache_state()
        .lock()
        .reusable
        .retain(|fm| is_compressed_rollout(Path::new(&fm.path)));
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

    let result = super::common::recycle_project_group(
        "codex",
        project_id,
        project_name,
        recyclable_sessions(sessions),
    );
    invalidate_sessions_cache();
    result
}

/// The files an explicit project delete moves to the recycle bin: every
/// session of the list, whatever its status and whether or not its messages
/// have been counted, in every form it exists in right now.
fn recyclable_sessions(sessions: Vec<SessionIndexEntry>) -> Vec<(Vec<PathBuf>, String)> {
    sessions
        .into_iter()
        .filter_map(|session| {
            let path = resolve_rollout_path(Path::new(&session.file_path))?;
            Some((existing_forms(&path), session.session_id))
        })
        .collect()
}

pub fn refresh_sessions_cache(cwd: &str) -> Result<Vec<SessionIndexEntry>, String> {
    // All display fields come from the signature-validated file index. No
    // rollout is reopened here, including after switching away and back.
    let thread_names = load_thread_names();
    let mut entries: Vec<SessionIndexEntry> = listed_files(|fm| file_matches_project(fm, cwd))
        .into_iter()
        .map(|fm| session_entry(fm, &thread_names))
        .collect();

    entries.sort_by(|a, b| b.modified.cmp(&a.modified));
    store_project_sessions(cwd, &entries);
    Ok(entries)
}

fn session_entry(fm: CodexFileMeta, thread_names: &HashMap<String, String>) -> SessionIndexEntry {
    let (archived, compressed) = {
        let path = Path::new(&fm.path);
        (is_archived_rollout(path), is_compressed_rollout(path))
    };
    SessionIndexEntry {
        source: "codex".to_string(),
        thread_name: thread_names.get(&fm.id).cloned(),
        session_id: fm.id,
        file_path: fm.path,
        first_prompt: fm.first_prompt,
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
        archived,
        compressed,
        message_count_pending: fm.count_pending,
        fts_recovered: false,
    }
}

/// Every listed session with its project id, in one pass over the index: the
/// union of [`get_sessions`] over [`get_projects`].
pub(crate) fn load_all_sessions() -> Vec<(String, SessionIndexEntry)> {
    let thread_names = load_thread_names();
    listed_files(|_| true)
        .into_iter()
        .map(|fm| (project_key_for(&fm), session_entry(fm, &thread_names)))
        .collect()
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
    let before = FileSignature::of(path);
    let messages = parse_all_messages_uncached(path)?;
    if let Some(before) = before {
        store_full_messages_at(path, before, &messages);
    }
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

pub(crate) fn parse_all_messages_uncached(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    let mut messages: Vec<DisplayMessage> = Vec::new();
    let mut turn_starts: Vec<(String, usize)> = Vec::new();
    visit_lines(path, |line_index, line| {
        if let Ok(row) = serde_json::from_str::<Value>(line) {
            apply_history_event(&row, &mut messages, &mut turn_starts, |message| message.role == "user");
            if let Some(mut message) = display_message_from_row(&row, line_index) {
                message.uuid = Some(crate::fork::line_message_id(line_index, &row));
                messages.push(message);
            }
        }
        true
    })?;
    Ok(messages)
}

pub(crate) fn parse_navigation_messages(
    path: &Path,
) -> Result<Vec<crate::models::message::NavigationMessage>, String> {
    use crate::models::message::{preview_texts, NavigationMessage};

    let mut messages = Vec::new();
    let mut turn_starts = Vec::new();
    visit_lines(path, |line_index, line| {
        let Ok(row) = serde_json::from_str::<Value>(line) else { return true };
        apply_history_event(&row, &mut messages, &mut turn_starts, |message: &NavigationMessage| message.role == "user");
        let mut message = match tool_row_kind(&row) {
            // These rows always display, but navigation never needs to pretty
            // print potentially enormous tool arguments or result bodies.
            Some(kind) => NavigationMessage {
                uuid: None,
                parent_uuid: None,
                role: if kind == ToolRow::Call { "assistant" } else { "tool" }.to_string(),
                timestamp: row.get("timestamp").and_then(Value::as_str).map(str::to_string),
                model: None,
                preview: String::new(),
                has_tool: kind == ToolRow::Call,
            },
            None => {
                let Some(message) = display_message_from_row(&row, line_index) else { return true };
                let mut navigation = NavigationMessage::from_display(&message);
                if message.role == "user" {
                    let prompt = row.get("payload").map(|payload| {
                        let texts: Vec<_> = prompt_texts(payload).collect();
                        preview_texts(texts.iter().map(AsRef::as_ref), 200)
                    });
                    let has_image = message
                        .content
                        .iter()
                        .any(|block| matches!(block, DisplayContentBlock::Image { .. }));
                    // Without a request, a message with images gets the same
                    // empty preview as any image-only prompt; for other files
                    // their list says more than nothing.
                    if let Some(prompt) = prompt.filter(|prompt| has_image || !prompt.is_empty()) {
                        navigation.preview = prompt;
                    }
                }
                navigation
            }
        };
        message.uuid = Some(crate::fork::line_message_id(line_index, &row));
        messages.push(message);
        true
    })?;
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
    let before = FileSignature::of(path);
    let window_len = tail_window_len(page, page_size);
    let mut tail_messages: VecDeque<DisplayMessage> = VecDeque::new();
    let mut total = 0usize;
    let mut rolled_back = false;

    visit_lines(path, |line_index, line| {
        let Ok(row) = serde_json::from_str::<Value>(line) else { return true };
        if row.pointer("/payload/type").and_then(Value::as_str) == Some("thread_rolled_back") {
            rolled_back = true;
            return false;
        }
        if let Some(mut message) = display_message_from_row(&row, line_index) {
            message.uuid = Some(crate::fork::line_message_id(line_index, &row));
            total += 1;
            if tail_messages.len() == window_len {
                tail_messages.pop_front();
            }
            tail_messages.push_back(message);
        }
        true
    })?;
    if rolled_back {
        let messages = parse_all_messages(path)?;
        return paginate_from_range(&messages, messages.len(), page, page_size, true, 0)
            .ok_or_else(|| "Failed to paginate fork history".to_string());
    }

    let messages: Vec<DisplayMessage> = tail_messages.into_iter().collect();
    let range_start = total.saturating_sub(messages.len());
    if let Some(before) = before {
        store_partial_messages_at(path, before, total, range_start, &messages);
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolRow {
    Call,
    Output,
}

/// Whether a row is a tool call or a tool output. Such rows always display,
/// so every reader (page, tail, navigation, list scan) agrees on positions.
fn tool_row_kind(row: &Value) -> Option<ToolRow> {
    if row.get("type").and_then(Value::as_str) != Some("response_item") {
        return None;
    }
    match row.pointer("/payload/type").and_then(Value::as_str)? {
        "function_call" | "custom_tool_call" | "local_shell_call" | "web_search_call"
        | "tool_search_call" | "image_generation_call" => Some(ToolRow::Call),
        "function_call_output" | "custom_tool_call_output" | "tool_search_output" => {
            Some(ToolRow::Output)
        }
        _ => None,
    }
}

/// Tool input for display: JSON (also when it is JSON in a string) is
/// indented, anything else such as a patch or script stays as it is.
fn tool_arguments(value: Option<&Value>) -> String {
    let pretty = |value: &Value| serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(parsed) if parsed.is_object() || parsed.is_array() => pretty(&parsed),
            _ => text.clone(),
        },
        Some(value) => pretty(value),
    }
}

/// The text of a tool output and its images. An output is a string or a list
/// of `input_text` / `input_image` parts; images never enter the text.
fn tool_output(output: Option<&Value>, line_index: usize) -> (String, Vec<DisplayContentBlock>) {
    let pretty = |value: &Value| serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    match output {
        None | Some(Value::Null) => (String::new(), Vec::new()),
        Some(Value::String(text)) => (text.clone(), Vec::new()),
        Some(Value::Array(parts)) => {
            let mut texts = Vec::new();
            let mut images = Vec::new();
            for (index, part) in parts.iter().enumerate() {
                if let Some(image) = image_block(part, line_index, "output", index) {
                    images.push(image);
                } else if let Some(text) = part.as_str().or_else(|| part.get("text").and_then(Value::as_str)) {
                    texts.push(text.to_string());
                } else {
                    texts.push(pretty(part));
                }
            }
            (texts.join("\n"), images)
        }
        Some(value) => (pretty(value), Vec::new()),
    }
}

// ── Images ──

/// A placeholder for an `input_image` part. The locator names the physical
/// line and the part, `<line>:<field>:<index>`; the bytes stay in the file.
fn image_block(part: &Value, line_index: usize, field: &str, index: usize) -> Option<DisplayContentBlock> {
    if part.get("type").and_then(Value::as_str) != Some("input_image") {
        return None;
    }
    let embedded = part.get("image_url").and_then(image_url_text).and_then(split_image_data_url);
    Some(DisplayContentBlock::image(
        embedded.map(|(media_type, _)| media_type.to_string()),
        embedded.map(|(_, data)| base64_decoded_len(data)),
        format!("{line_index}:{field}:{index}"),
    ))
}

/// `image_url` is a string; the chat-completions shape nests it in `url`.
fn image_url_text(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| value.get("url").and_then(Value::as_str))
}

/// Fetch the image behind the `image_ref` of an [`image_block`].
pub fn load_image(path: &Path, image_ref: &str) -> Result<MessageImage, String> {
    let invalid = || "图片定位信息无效".to_string();
    let mut parts = image_ref.split(':');
    let (Some(line), Some(field), Some(index), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid());
    };
    let target: usize = line.parse().map_err(|_| invalid())?;
    let index: usize = index.parse().map_err(|_| invalid())?;
    if !matches!(field, "content" | "output") {
        return Err(invalid());
    }

    let mut image = None;
    visit_lines(path, |line_index, line| {
        if line_index < target {
            return true;
        }
        if line_index == target {
            image = serde_json::from_str::<Value>(line).ok().and_then(|row| {
                let part = row.get("payload")?.get(field)?.get(index)?;
                if part.get("type").and_then(Value::as_str) != Some("input_image") {
                    return None;
                }
                Some(MessageImage::from_data_url(image_url_text(part.get("image_url")?)?))
            });
        }
        false
    })?;
    image.unwrap_or_else(|| Err("找不到该图片，会话可能已更新，请刷新后重试".to_string()))
}

/// The display form of one rollout row. `line_index` is its physical line,
/// used to locate images later.
pub(crate) fn display_message_from_row(row: &Value, line_index: usize) -> Option<DisplayMessage> {
    let row_type = row.get("type").and_then(|v| v.as_str()).unwrap_or("");
    if row_type != "response_item" {
        return None;
    }

    let payload = row.get("payload")?;
    let payload_type = payload.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let message = |role: &str, content: Vec<DisplayContentBlock>| DisplayMessage {
        uuid: None,
        parent_uuid: None,
        role: role.to_string(),
        timestamp: row.get("timestamp").and_then(Value::as_str).map(String::from),
        model: None,
        content,
    };
    let text = |key: &str| payload.get(key).and_then(Value::as_str).unwrap_or("").to_string();

    match tool_row_kind(row) {
        Some(ToolRow::Call) => {
            let (fallback, input) = match payload_type {
                "function_call" => ("unknown", payload.get("arguments")),
                "custom_tool_call" => ("unknown", payload.get("input")),
                "local_shell_call" => ("local_shell", payload.get("action")),
                "web_search_call" => ("web_search", payload.get("action")),
                "tool_search_call" => ("tool_search", payload.get("arguments")),
                // `result` holds the generated image itself; never inline it.
                _ => ("image_generation", payload.get("revised_prompt")),
            };
            let name = payload
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(fallback)
                .to_string();
            return Some(message(
                "assistant",
                vec![DisplayContentBlock::FunctionCall {
                    name,
                    arguments: truncate_ellipsis(&tool_arguments(input), MAX_ARGS_SIZE),
                    call_id: text("call_id"),
                }],
            ));
        }
        Some(ToolRow::Output) => {
            // `tool_search_output` lists the tools it found instead.
            let output = payload.get("output").or_else(|| payload.get("tools"));
            let (output, images) = tool_output(output, line_index);
            let mut content = vec![DisplayContentBlock::FunctionCallOutput {
                call_id: text("call_id"),
                output: truncate_ellipsis(&output, MAX_OUTPUT_BLOCK_SIZE),
            }];
            content.extend(images);
            return Some(message("tool", content));
        }
        None => {}
    }

    match payload_type {
        "message" => {
            let role = payload.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role != "user" && role != "assistant" {
                return None;
            }
            if role == "user" && is_injected_context(payload) {
                return None;
            }
            let content = extract_message_content(payload, line_index);
            let role = if role == "user" && is_system_notice(payload) { "system" } else { role };
            (!content.is_empty()).then(|| message(role, content))
        }
        "reasoning" => {
            let text = extract_reasoning_text(payload)?;
            Some(message("assistant", vec![DisplayContentBlock::Reasoning { text }]))
        }
        _ => None,
    }
}

/// Whether a `role: "user"` message is context Codex adds by itself: the
/// project's `AGENTS.md` and the environment description. It writes them as
/// messages of their own, before the first prompt and again when they change.
/// Every part has to be such a block from start to end, so a prompt that only
/// quotes one, or carries an image, stays visible.
pub(crate) fn is_injected_context(payload: &Value) -> bool {
    consists_of_blocks(
        payload,
        &[
            ("# AGENTS.md instructions", "</INSTRUCTIONS>"),
            ("<environment_context>", "</environment_context>"),
            // Older Codex versions.
            ("<user_instructions>", "</user_instructions>"),
        ],
    )
}

/// Whether a `role: "user"` message is a note Codex writes during a session:
/// a subagent reported its state, or the user stopped a turn. They stay in
/// the conversation, but nobody asked them.
pub(crate) fn is_system_notice(payload: &Value) -> bool {
    consists_of_blocks(
        payload,
        &[
            ("<subagent_notification>", "</subagent_notification>"),
            ("<turn_aborted>", "</turn_aborted>"),
        ],
    )
}

/// Whether every part of a message is, from start to end, one of `blocks`
/// (given by how they start and end).
fn consists_of_blocks(payload: &Value, blocks: &[(&str, &str)]) -> bool {
    let is_block = |text: &str| {
        let text = text.trim();
        blocks.iter().any(|(start, end)| text.starts_with(start) && text.ends_with(end))
    };
    match payload.get("content") {
        Some(Value::String(text)) => is_block(text),
        Some(Value::Array(parts)) => {
            !parts.is_empty()
                && parts
                    .iter()
                    .all(|part| part.get("text").and_then(Value::as_str).is_some_and(is_block))
        }
        _ => false,
    }
}

fn extract_message_content(payload: &Value, line_index: usize) -> Vec<DisplayContentBlock> {
    let mut blocks = Vec::new();

    if let Some(content) = payload.get("content") {
        if let Some(arr) = content.as_array() {
            for (index, item) in arr.iter().enumerate() {
                let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match item_type {
                    "input_image" => blocks.extend(image_block(item, line_index, "content", index)),
                    "input_text" | "output_text" | "text" => {
                        let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("");
                        let text = if item_type == "output_text" { Cow::Borrowed(text) } else { user_text(text) };
                        if !text.trim().is_empty() {
                            blocks.push(DisplayContentBlock::Text {
                                text: truncate_ellipsis(&text, MAX_TEXT_BLOCK_SIZE),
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

/// Usage whose model the rollout never names.
const UNKNOWN_MODEL: &str = "unknown";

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
///   snapshot's own `info.model`; the last known one stays in effect, and
///   usage before the first known one is attributed to it.
fn parse_usage_file(path: &Path) -> Result<UsageFile, String> {
    let reader = open_rollout(path)?;
    let mut events: Vec<TokenEvent> = Vec::new();
    let mut signatures: Vec<(String, TokenSignature)> = Vec::new();
    let mut model = UNKNOWN_MODEL.to_string();
    let mut high_water: Option<RawUsage> = None;
    let mut last_signature_by_source: HashMap<Option<String>, TokenSignature> = HashMap::new();
    let mut previous_signature: Option<TokenSignature> = None;
    let mut pending_record: Option<TokenEvent> = None;
    let mut session_meta: Option<SessionMetaFields> = None;

    for (line_index, line) in reader.lines().enumerate() {
        let line = match line {
            Ok(line) => line,
            // A damaged archive still bills what could be decoded.
            Err(_) if line_index > 0 && is_compressed_rollout(path) => break,
            Err(error) => return Err(error.to_string()),
        };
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
                // Capture each turn's model so /model changes split usage
                // correctly; a turn without one keeps using the previous model.
                if let Some(next) = model_field(row.get("payload").and_then(|payload| payload.get("model"))) {
                    model = next;
                }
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

    // Usage before the first turn_context belongs to the model the session
    // started with, which is only named afterwards.
    if let Some(first) = events.iter().find(|event| event.model != UNKNOWN_MODEL).map(|event| event.model.clone()) {
        for event in events.iter_mut().take_while(|event| event.model == UNKNOWN_MODEL) {
            event.model.clone_from(&first);
        }
    } else if model != UNKNOWN_MODEL {
        for event in &mut events {
            event.model.clone_from(&model);
        }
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
    /// Usage of rollouts that no longer exist, from the usage ledger. A fork
    /// still finds its parent here, so the replayed history stays the parent's.
    deleted: Arc<DeletedRollouts>,
    by_thread: HashMap<String, Arc<UsageFile>>,
}

/// Last path and recorded usage of rollouts that no longer exist.
type DeletedRollouts = Vec<(PathBuf, Arc<UsageFile>)>;

fn deleted_rollouts() -> &'static Mutex<DeletedView<DeletedRollouts>> {
    static VIEW: OnceLock<Mutex<DeletedView<DeletedRollouts>>> = OnceLock::new();
    VIEW.get_or_init(|| Mutex::new(DeletedView::default()))
}

impl UsageSet {
    fn load(files: &[PathBuf]) -> Self {
        let set = match usage_ledger::shared() {
            Some(ledger) => Self::load_with(files, ledger, &mut deleted_rollouts().lock()),
            None => Self::new(parse_rollouts(files), Arc::default()),
        };
        usage_cache::persist();
        set
    }

    /// Record `files` in the ledger and add what it knows about deleted ones.
    fn load_with(
        files: &[PathBuf],
        ledger: &UsageLedger,
        view: &mut DeletedView<DeletedRollouts>,
    ) -> Self {
        let parsed = parse_rollouts(files);
        let (live, usage) = ledger_files(files, &parsed);
        let result = ledger.reconcile(
            "codex",
            usage_cache::DISK_VERSION,
            &live,
            view.known(),
            &|file| usage.get(&file.path).map(|usage| usage.to_ledger()),
        );
        view.apply(result, |files| files.into_iter().map(UsageFile::from_ledger).collect());
        Self::new(parsed, view.files.clone())
    }

    fn new(parsed: Vec<ParsedRollout>, deleted: Arc<DeletedRollouts>) -> Self {
        let rollouts: Vec<(PathBuf, Arc<UsageFile>)> = parsed
            .into_iter()
            .map(|rollout| (rollout.path, rollout.usage))
            .collect();
        let mut by_thread = HashMap::with_capacity(rollouts.len());
        for (_, usage) in rollouts.iter().chain(deleted.iter()) {
            if !usage.session_id.is_empty() {
                by_thread
                    .entry(usage.session_id.clone())
                    .or_insert_with(|| usage.clone());
            }
        }
        Self { rollouts, deleted, by_thread }
    }

    fn parent_of(&self, usage: &Arc<UsageFile>) -> Option<&Arc<UsageFile>> {
        let parent = self.by_thread.get(usage.parent_thread_id.as_deref()?)?;
        (!Arc::ptr_eq(parent, usage)).then_some(parent)
    }

    fn records(&self) -> Vec<crate::models::stats::RequestRecord> {
        let existing = self
            .rollouts
            .iter()
            .flat_map(|(path, usage)| request_records(path, usage, self.parent_of(usage)));
        let deleted = self
            .deleted
            .iter()
            .flat_map(|(path, usage)| request_records(path, usage, self.parent_of(usage)))
            .map(|record| crate::models::stats::RequestRecord {
                source_deleted: true,
                ..record
            });
        existing.chain(deleted).collect()
    }
}

struct ParsedRollout {
    path: PathBuf,
    usage: Arc<UsageFile>,
    /// `None` when the file changed around the read.
    signature: Option<FileSignature>,
}

fn parse_rollouts(files: &[PathBuf]) -> Vec<ParsedRollout> {
    files
        .par_iter()
        .filter_map(|path| {
            let before = FileSignature::of(path);
            let usage = usage_cache::get(path).ok()?;
            let signature = before.filter(|before| FileSignature::of(path) == Some(*before));
            Some(ParsedRollout { path: path.clone(), usage, signature })
        })
        .collect()
}

/// `files` as the usage ledger knows them, with their usage by path. A thread
/// keeps its rollout name (which contains the thread id) when it is
/// compressed, archived, moved or imported. An unreadable rollout is listed as
/// well: it exists, so its earlier record must not count as deleted.
fn ledger_files(
    files: &[PathBuf],
    parsed: &[ParsedRollout],
) -> (Vec<LiveFile>, HashMap<String, Arc<UsageFile>>) {
    let by_path: HashMap<&Path, &ParsedRollout> = parsed
        .iter()
        .map(|rollout| (rollout.path.as_path(), rollout))
        .collect();
    let live = files
        .iter()
        .map(|file| {
            let path = file.to_string_lossy().into_owned();
            let rollout = by_path.get(file.as_path());
            LiveFile {
                identity: plain_rollout_path(file)
                    .file_name()
                    .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned()),
                project_id: rollout.map(|r| r.usage.project_id.clone()).unwrap_or_default(),
                session_id: rollout.map(|r| r.usage.session_id.clone()).unwrap_or_default(),
                session_path: path.clone(),
                signature: rollout.and_then(|r| r.signature),
                path,
            }
        })
        .collect();
    let usage = parsed
        .iter()
        .map(|rollout| {
            let path = rollout.path.to_string_lossy().into_owned();
            (path, rollout.usage.clone())
        })
        .collect();
    (live, usage)
}

/// Record rollouts that are about to be deleted.
pub(crate) fn record_paths(ledger: &UsageLedger, paths: &[PathBuf]) -> Result<(), String> {
    let files: Vec<PathBuf> = paths
        .iter()
        .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(is_rollout_name))
        .cloned()
        .collect();
    let parsed = parse_rollouts(&files);
    let (live, usage) = ledger_files(&files, &parsed);
    ledger.record("codex", usage_cache::DISK_VERSION, &live, &|file| {
        usage.get(&file.path).map(|usage| usage.to_ledger())
    })
}

impl UsageFile {
    /// Every event with its snapshot index, plus the snapshots, so that the
    /// replayed prefix can still be determined when either side is deleted.
    fn to_ledger(&self) -> FileUsage {
        FileUsage {
            parent_session_id: self.parent_thread_id.clone(),
            started_at: self.started_at.clone(),
            snapshots: serde_json::to_string(&self.signatures).ok(),
            requests: self
                .events
                .iter()
                .map(|event| LedgerRequest {
                    timestamp: event.timestamp.clone(),
                    model: event.model.clone(),
                    tokens: event.usage.token_counts(),
                    position: event.replay_offset as u64,
                    ..LedgerRequest::default()
                })
                .collect(),
        }
    }

    fn from_ledger(file: DeletedFile) -> (PathBuf, Arc<Self>) {
        let usage = Self {
            session_id: file.session_id,
            project_id: file.project_id,
            parent_thread_id: file.usage.parent_session_id,
            started_at: file.usage.started_at,
            signatures: file
                .usage
                .snapshots
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default(),
            events: file
                .usage
                .requests
                .into_iter()
                .map(|request| TokenEvent {
                    timestamp: request.timestamp,
                    model: request.model,
                    usage: RawUsage {
                        input: request.tokens.prompt_tokens(),
                        cached_input: request.tokens.cache_read,
                        cache_write_input: request.tokens.cache_write_5m,
                        output: request.tokens.output,
                    },
                    replay_offset: request.position as usize,
                })
                .collect(),
        };
        (PathBuf::from(file.path), Arc::new(usage))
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
                source_deleted: false,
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
        match thread_rollout(parent_id, path, &files) {
            Some(parent_path) => usage_cache::get(parent_path).ok(),
            // Same split as in the overview when the parent was deleted.
            None => usage_ledger::shared()?
                .deleted_session("codex", parent_id)
                .map(|file| UsageFile::from_ledger(file).1),
        }
    });
    Ok(request_records(path, &usage, parent.as_ref()))
}

/// Collect request records for one validated Codex rollout.
pub fn collect_requests_for_file(path: &Path) -> Result<Vec<crate::models::stats::RequestRecord>, String> {
    request_records_for_file(path, scan_all_session_files)
}

/// Collect per-turn request records across all rollouts. Codex reports
/// cached prompt tokens inside `input_tokens`; records split them out into
/// `cache_read_tokens` / `cache_creation_tokens` like Claude's. A rollout
/// that cannot be read right now (being written, corrupt archive) is left
/// out instead of failing the whole report.
pub fn collect_requests() -> Result<Vec<crate::models::stats::RequestRecord>, String> {
    usage_cache::prune_missing();
    Ok(UsageSet::load(&scan_all_session_files()).records())
}

// ── Stats ──

pub fn get_stats(time_zone: Tz) -> Result<TokenUsageSummary, String> {
    usage_cache::prune_missing();
    let files = scan_all_session_files();
    stats_for_files(&files, time_zone)
}

fn stats_for_files(files: &[PathBuf], time_zone: Tz) -> Result<TokenUsageSummary, String> {
    Ok(summarise_set(&UsageSet::load(files), files.len(), time_zone))
}

fn summarise_set(set: &UsageSet, file_count: usize, time_zone: Tz) -> TokenUsageSummary {
    // Events without a usable timestamp fall back to the rollout's date dir.
    let mut summary = crate::stats::summarise_records(&set.records(), time_zone, |record| {
        extract_date_from_path(Path::new(&record.file_path))
    });
    summary.session_count = file_count as u64 + summary.deleted_usage.session_count;
    summary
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
        let message = display_message_from_row(&reasoning_row(payload), 0)?;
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
    fn the_ledger_keeps_the_totals_of_deleted_forks_and_parents() {
        let dir = crate::usage_ledger::tests::LedgerDir::new();
        let sessions = dir.root.join("sessions/2026/11/01");
        let archived = dir.root.join("archived_sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&archived).unwrap();
        let parent_id = "11111111-1111-1111-1111-111111111111";
        let write = |name: &str, rows: &[Value]| {
            let path = sessions.join(name);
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
            "rollout-2026-11-01T01-00-00-22222222-2222-2222-2222-222222222222.jsonl",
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
        let mut view = DeletedView::default();
        let mut summary = |files: &[&PathBuf]| {
            let files: Vec<PathBuf> = files.iter().map(|path| path.to_path_buf()).collect();
            let set = UsageSet::load_with(&files, &dir.ledger, &mut view);
            let summary = summarise_set(&set, files.len(), chrono_tz::UTC);
            (summary.message_count, summary.total_tokens, summary.session_count, summary.deleted_usage.request_count)
        };

        let both = [parent.clone(), child.clone()];
        let plain = summarise_set(&UsageSet::new(parse_rollouts(&both), Arc::default()), 2, chrono_tz::UTC);
        assert_eq!((plain.message_count, plain.total_tokens), (3, 333));
        assert_eq!(summary(&[&parent, &child]), (3, 333, 2, 0));

        // Archived: the same thread in another place, nothing is deleted.
        let moved = archived.join(parent.file_name().unwrap());
        fs::rename(&parent, &moved).unwrap();
        assert_eq!(summary(&[&moved, &child]), (3, 333, 2, 0));

        // Without its parent the child must not bill the replayed history
        // again: the ledger still has it.
        fs::remove_file(&moved).unwrap();
        assert_eq!(summary(&[&child]), (3, 333, 2, 2));
        let deleted = dir.ledger.deleted_session("codex", parent_id).unwrap();
        let deleted_parent = UsageFile::from_ledger(deleted).1;
        let own = request_records(&child, &usage_cache::get(&child).unwrap(), Some(&deleted_parent));
        assert_eq!(own.len(), 1);

        fs::remove_file(&child).unwrap();
        assert_eq!(summary(&[]), (3, 333, 2, 3));
        // Once the parent's usage is cleared, the fork's copy counts again.
        dir.ledger.forget("codex", &[archived]).unwrap();
        assert_eq!(summary(&[]), (3, 333, 1, 3));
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
    fn usage_without_a_turn_model_uses_the_nearest_known_one_but_never_the_provider() {
        let rollout = ModelRollout::new(&[
            serde_json::json!({"type": "session_meta", "payload": {
                "id": "known-model", "cwd": "/project", "model_provider": "openai"
            }}),
            // Before the first turn_context: back-filled.
            model_token_event(),
            serde_json::json!({"type": "turn_context", "payload": {"model": "gpt-4o"}}),
            model_token_event(),
            // A turn_context without a model keeps the previous one.
            serde_json::json!({"type": "turn_context", "payload": {"model": " "}}),
            model_token_event(),
        ]);
        let records = request_records_for_file(&rollout.0, Vec::new).unwrap();
        assert_eq!(records.len(), 3);
        assert!(records.iter().all(|record| record.model == "gpt-4o" && record.is_priced));

        // Nothing names a model: unpriced, not guessed from the provider.
        let rollout = ModelRollout::new(&[
            serde_json::json!({"type": "session_meta", "payload": {
                "id": "unknown-model", "cwd": "/project", "model_provider": "gpt-4o"
            }}),
            model_token_event(),
        ]);
        let records = request_records_for_file(&rollout.0, Vec::new).unwrap();
        assert_eq!(records[0].model, "unknown");
        assert!(!records[0].is_priced);
        assert_eq!(records[0].cost_usd, 0.0);
        let summary = stats_for_files(std::slice::from_ref(&rollout.0), chrono_tz::UTC).unwrap();
        assert_eq!(summary.unpriced_models, vec!["unknown"]);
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

        let scan = scan_session_file(&path, ScanDepth::Full).unwrap();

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

        let scan = scan_session_file(&path, ScanDepth::Full).unwrap();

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

        let index = reconcile_file_index(cached, vec![existing, added], || {});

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

    /// A temporary `CODEX_HOME`-shaped directory.
    struct Home(PathBuf);

    impl Home {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("asv-codex-home-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(path.join("sessions/2026/01/02")).unwrap();
            fs::create_dir_all(path.join(ARCHIVED_DIR)).unwrap();
            Self(path)
        }

        fn active(&self, id: &str) -> PathBuf {
            self.0
                .join("sessions/2026/01/02")
                .join(format!("rollout-2026-01-02T03-04-05-{id}.jsonl"))
        }

        fn archived(&self, id: &str) -> PathBuf {
            let plain = self.active(id);
            self.0.join(ARCHIVED_DIR).join(plain.file_name().unwrap())
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn jsonl(rows: &[Value]) -> String {
        rows.iter().map(|row| format!("{row}\n")).collect()
    }

    fn compress(text: &str) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(text.as_bytes(), ruzstd::encoding::CompressionLevel::Fastest)
    }

    fn zst(plain: &Path) -> PathBuf {
        PathBuf::from(format!("{}.zst", plain.display()))
    }

    fn meta_row(id: &str) -> Value {
        serde_json::json!({"type": "session_meta", "timestamp": "2026-01-02T03:04:05Z", "payload": {
            "id": id, "cwd": "/project", "source": "cli", "timestamp": "2026-01-02T03:04:05Z"
        }})
    }

    fn text_row(role: &str, text: &str) -> Value {
        let kind = if role == "user" { "input_text" } else { "output_text" };
        serde_json::json!({"type": "response_item", "payload": {
            "type": "message", "role": role, "content": [{"type": kind, "text": text}]
        }})
    }

    fn conversation(id: &str, turns: usize) -> Vec<Value> {
        let mut rows = vec![meta_row(id)];
        for turn in 0..turns {
            rows.push(text_row("user", &format!("question {turn}")));
            rows.push(serde_json::json!({"type": "response_item", "payload": {
                "type": "custom_tool_call", "name": "apply_patch", "call_id": format!("c{turn}"),
                "input": "*** Begin Patch\n*** End Patch"
            }}));
            rows.push(serde_json::json!({"type": "response_item", "payload": {
                "type": "custom_tool_call_output", "call_id": format!("c{turn}"),
                "output": [{"type": "input_text", "text": "Done"}, {"type": "input_text", "text": "ok"}]
            }}));
            rows.push(text_row("assistant", &format!("answer {turn}")));
        }
        rows
    }

    fn context_row(texts: &[&str]) -> Value {
        let parts: Vec<Value> = texts
            .iter()
            .map(|text| serde_json::json!({"type": "input_text", "text": text}))
            .collect();
        serde_json::json!({"type": "response_item", "payload": {
            "type": "message", "role": "user", "content": parts
        }})
    }

    const AGENTS_MD: &str = "# AGENTS.md instructions\n\n<INSTRUCTIONS>\nUse tabs.\n</INSTRUCTIONS>";
    const AGENTS_MD_FOR_DIR: &str =
        "# AGENTS.md instructions for /project\n\n<INSTRUCTIONS>\nUse tabs.\n</INSTRUCTIONS>\n";
    const ENVIRONMENT: &str = "<environment_context>\n  <cwd>/project</cwd>\n</environment_context>";

    #[test]
    fn injected_context_is_neither_the_title_nor_a_message() {
        let home = Home::new();
        let path = home.active("context");
        let mut rows = conversation("context", 2);
        rows.insert(1, context_row(&[AGENTS_MD, ENVIRONMENT]));
        rows.insert(6, context_row(&[ENVIRONMENT]));
        fs::write(&path, jsonl(&rows)).unwrap();

        let listed = file_meta_for(&path).unwrap();
        assert_eq!(listed.first_prompt.as_deref(), Some("question 0"));
        assert_eq!(listed.message_count, 4);
        // A head scan reads on to the real prompt.
        let head = scan_session_file(&path, ScanDepth::Head).unwrap();
        assert_eq!(head.first_prompt.as_deref(), Some("question 0"));

        // Every reader agrees on the positions.
        let full = parse_all_messages_uncached(&path).unwrap();
        assert_eq!(full.len(), 8);
        let tail = parse_session_messages(&path, 0, 50, true).unwrap();
        assert_eq!((tail.total, uuids(&tail.messages)), (8, uuids(&full)));
        let navigation = parse_navigation_messages(&path).unwrap();
        let ids: Vec<_> = navigation.iter().map(|message| message.uuid.clone()).collect();
        assert_eq!(ids, uuids(&full));
        clear_message_cache_for_path(&path);
    }

    #[test]
    fn request_text_leaves_out_the_context_before_it() {
        let files = "\n# Files mentioned by the user:\n\n## a.png: C:/a.png\nImage attachment: true\n\n";
        assert_eq!(request_text(&format!("{files}## My request:\nFix it\n\nplease\n")), "Fix it\n\nplease");
        assert_eq!(request_text(&format!("{files}## My request for Codex:\r\nFix it\r\n")), "Fix it");
        assert_eq!(request_text(&format!("{files}## My request:\n\n")), "");
        assert_eq!(request_text("## My request for Codex:\nFix it"), "Fix it");
        assert_eq!(
            request_text("<in-app-browser-context source=\"x\">\n# In app browser:\n</in-app-browser-context>\n\n## My request:\nFix it"),
            "Fix it"
        );
        // Only the first heading ends the context.
        assert_eq!(
            request_text(&format!("{files}## My request:\nWhy\n## My request:\nhere?")),
            "Why\n## My request:\nhere?"
        );

        // Nothing is cut without both the context and the heading.
        assert_eq!(request_text(files), files.trim());
        for whole in ["# Plan\n## My request:\nx", "Explain\n## My request:\nx", "# Steps:\nx"] {
            assert_eq!(request_text(whole), whole);
        }
    }

    #[test]
    fn titles_and_question_previews_show_the_request_not_its_attachments() {
        let home = Home::new();
        let path = home.active("attachments");
        let image = |texts: [&str; 2]| {
            serde_json::json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": texts[0]},
                {"type": "input_text", "text": "<image name=[Image #1] path=\"C:\\a.png\">"},
                {"type": "input_image", "image_url": "data:image/png;base64,AAAA"},
                {"type": "input_text", "text": "</image>"},
                {"type": "input_text", "text": texts[1]}
            ]}})
        };
        let files = "# Files mentioned by the user:\n\n## a.png: C:/a.png\n\n## My request:\n";
        let rows = [
            meta_row("attachments"),
            image([files, " "]),
            image(["", "[Image #1] what is this?"]),
            image([&format!("{files}and this?"), ""]),
            text_row("user", files),
            text_row("user", "<image> is a tag"),
        ];
        fs::write(&path, jsonl(&rows)).unwrap();

        // The first message has no request, so the next one names the session.
        for depth in [ScanDepth::Head, ScanDepth::Full] {
            let scan = scan_session_file(&path, depth).unwrap();
            assert_eq!(scan.first_prompt.as_deref(), Some("[Image #1] what is this?"));
        }
        let previews: Vec<_> = parse_navigation_messages(&path)
            .unwrap()
            .into_iter()
            .map(|message| message.preview)
            .collect();
        assert_eq!(previews[..3], ["", "[Image #1] what is this?", "and this?"]);
        assert!(previews[3].starts_with("# Files mentioned by the user:"));
        assert_eq!(previews[4], "<image> is a tag");
        // The messages themselves stay complete.
        let messages = parse_all_messages_uncached(&path).unwrap();
        assert!(matches!(&messages[2].content[0],
            DisplayContentBlock::Text { text } if text.starts_with("# Files mentioned")));
    }

    #[test]
    fn notices_stay_in_place_but_are_no_questions() {
        let home = Home::new();
        let path = home.active("notices");
        let aborted = "<turn_aborted>\nThe user interrupted the previous turn on purpose.\n</turn_aborted>";
        let subagent = "<subagent_notification>\n{\"agent_path\":\"/root/a\",\"status\":{\"completed\":\"done\"}}\n</subagent_notification>";
        let mut rows = conversation("notices", 2);
        rows.insert(1, text_row("user", aborted));
        rows.insert(6, text_row("user", subagent));
        rows.push(text_row("user", &format!("{aborted}\nWhat does this mean?")));
        fs::write(&path, jsonl(&rows)).unwrap();

        for depth in [ScanDepth::Head, ScanDepth::Full] {
            let scan = scan_session_file(&path, depth).unwrap();
            assert_eq!(scan.first_prompt.as_deref(), Some("question 0"));
        }
        assert_eq!(file_meta_for(&path).unwrap().message_count, 5);

        // Both notices keep their position and their text.
        let full = parse_all_messages_uncached(&path).unwrap();
        assert_eq!(full.len(), 11);
        for (index, text) in [(0, aborted), (5, subagent)] {
            assert_eq!(full[index].role, "system");
            assert!(matches!(&full[index].content[0],
                DisplayContentBlock::Text { text: shown } if shown == text));
        }
        // A prompt that quotes one is still a question.
        let questions = crate::navigation::question_index("codex", &path).unwrap();
        let indices: Vec<_> = questions.iter().map(|question| question.message_index).collect();
        assert_eq!(indices, [1, 6, 10]);
        clear_message_cache_for_path(&path);
    }

    #[test]
    fn replies_to_questions_show_the_question_and_list_the_answer() {
        let home = Home::new();
        let path = home.active("replies");
        let reply = |json: &str| {
            text_row("user", &format!("<send_user_message_question_reply>\n{json}\n</send_user_message_question_reply>"))
        };
        let two = r#"[{"questionItemId":"1","question":"Which \"mode\"?\nPick one","answer":"Fast"},
            {"answer":"C:\\new","question":"Where?","questionItemId":"2"}]"#;
        let unanswered = r#"[{"questionItemId":"3","question":"Sure?","answer":" "}]"#;
        let rows = [meta_row("replies"), reply(two), reply(unanswered), reply("[]"), reply("{broken")];
        fs::write(&path, jsonl(&rows)).unwrap();

        let shown: Vec<_> = parse_all_messages_uncached(&path)
            .unwrap()
            .into_iter()
            .map(|message| match &message.content[..] {
                [DisplayContentBlock::Text { text }] => (message.role, text.clone()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert!(shown.iter().all(|(role, _)| role == "user"));
        assert_eq!(shown[0].1, "> Which \"mode\"?\n> Pick one\n\nFast\n\n> Where?\n\nC:\\new");
        assert_eq!(shown[1].1, "> Sure?");
        // What can't be read stays as recorded.
        assert!(shown[2].1.starts_with("<send_user_message_question_reply>"));
        assert!(shown[3].1.contains("{broken"));

        let previews: Vec<_> = parse_navigation_messages(&path)
            .unwrap()
            .into_iter()
            .map(|message| message.preview)
            .collect();
        assert_eq!(previews[..2], ["Fast\nC:\\new", "> Sure?"]);
        let scan = scan_session_file(&path, ScanDepth::Full).unwrap();
        assert_eq!((scan.first_prompt.as_deref(), scan.message_count), (Some("Fast\nC:\\new"), 4));
        // Only the user answers.
        let quoted = format!("<send_user_message_question_reply>{two}</send_user_message_question_reply>");
        let message = display_message_from_row(&text_row("assistant", &quoted), 0).unwrap();
        assert!(matches!(&message.content[0], DisplayContentBlock::Text { text } if *text == quoted));
    }

    #[test]
    fn only_whole_context_messages_are_hidden() {
        let hidden = |row: Value| display_message_from_row(&row, 0).is_none();
        assert!(hidden(context_row(&[AGENTS_MD])));
        assert!(hidden(context_row(&[AGENTS_MD_FOR_DIR, ENVIRONMENT])));
        assert!(hidden(context_row(&["<user_instructions>\nx\n</user_instructions>"])));
        assert!(hidden(serde_json::json!({"type": "response_item", "payload": {
            "type": "message", "role": "user", "content": ENVIRONMENT
        }})));

        assert!(!hidden(context_row(&["# AGENTS.md instructions are ignored, why?"])));
        assert!(!hidden(context_row(&[&format!("{ENVIRONMENT}\nWhat is this?")])));
        assert!(!hidden(context_row(&[AGENTS_MD, "Fix the build"])));
        assert!(!hidden(text_row("assistant", ENVIRONMENT)));
        assert!(!hidden(serde_json::json!({"type": "response_item", "payload": {
            "type": "message", "role": "user", "content": [
                {"type": "input_text", "text": ENVIRONMENT},
                {"type": "input_image", "image_url": "data:image/png;base64,AAAA"}
            ]
        }})));
    }

    fn uuids(messages: &[DisplayMessage]) -> Vec<Option<String>> {
        messages.iter().map(|message| message.uuid.clone()).collect()
    }

    #[test]
    fn compressed_sessions_read_like_plain_ones() {
        let home = Home::new();
        let text = jsonl(&conversation("same", 6));
        let plain = home.active("same");
        let compressed = home.active("other");
        fs::write(&plain, &text).unwrap();
        fs::write(zst(&compressed), compress(&text)).unwrap();
        let compressed = zst(&compressed);

        let full = parse_all_messages_uncached(&plain).unwrap();
        assert_eq!(full.len(), 24);
        // The tail is requested first, so it cannot borrow a full parse.
        for page in 0..3 {
            let expected = parse_session_messages(&plain, page, 5, true).unwrap();
            let actual = parse_session_messages(&compressed, page, 5, true).unwrap();
            assert_eq!((actual.total, actual.has_more), (expected.total, expected.has_more));
            assert_eq!(uuids(&actual.messages), uuids(&expected.messages));
        }
        let range = parse_messages_range(&compressed, 7, 12).unwrap();
        assert_eq!(uuids(&range.messages), uuids(&full[7..12]));
        let first = parse_session_messages(&compressed, 1, 5, false).unwrap();
        assert_eq!(uuids(&first.messages), uuids(&full[5..10]));
        let navigation = parse_navigation_messages(&compressed).unwrap();
        let ids: Vec<_> = navigation.iter().map(|message| message.uuid.clone()).collect();
        assert_eq!(ids, uuids(&full));

        let listed = file_meta_for(&compressed).unwrap();
        assert_eq!(listed.first_prompt.as_deref(), Some("question 0"));
        assert_eq!(listed.message_count, 12);
        assert_eq!(listed.created, file_meta_for(&plain).unwrap().created);
        let entry = session_entry(listed, &HashMap::new());
        assert!(entry.compressed && !entry.archived && !entry.message_count_pending);
        clear_message_cache_for_path(&plain);
        clear_message_cache_for_path(&compressed);
    }

    #[test]
    fn each_thread_is_scanned_once_in_its_best_form() {
        let home = Home::new();
        fs::write(home.active("a"), "").unwrap();
        fs::write(zst(&home.active("a")), "").unwrap();
        fs::write(zst(&home.active("b")), "").unwrap();
        fs::write(zst(&home.archived("b")), "").unwrap();
        fs::write(home.archived("c"), "").unwrap();
        fs::write(home.0.join("sessions/2026/01/02/notes.jsonl"), "").unwrap();
        fs::write(home.0.join("sessions/rollout-misplaced.jsonl"), "").unwrap();
        let mut found = scan_rollouts(&home.0);
        found.sort();
        let mut expected = vec![home.active("a"), zst(&home.active("b")), home.archived("c")];
        expected.sort();
        assert_eq!(found, expected);
        assert!(is_archived_rollout(&home.archived("c")));
        assert!(!is_archived_rollout(&home.active("a")));

        // An old path leads to the form that exists now.
        fs::remove_file(home.active("a")).unwrap();
        assert_eq!(resolve_rollout_path(&home.active("a")), Some(zst(&home.active("a"))));
        let forms = rollout_forms(Some(&home.0), &home.active("c"));
        assert_eq!(forms.iter().find(|form| form.is_file()), Some(&home.archived("c")));
    }

    #[test]
    fn a_compressed_file_replaces_its_plain_entry_in_the_index() {
        let home = Home::new();
        let plain = home.active("a");
        let text = jsonl(&conversation("a", 1));
        fs::write(&plain, &text).unwrap();
        let mut index = vec![file_meta_for(&plain).unwrap()];
        fs::remove_file(&plain).unwrap();
        fs::write(zst(&plain), compress(&text)).unwrap();
        let updates = HashMap::from([(
            plain.file_name().unwrap().to_os_string(),
            file_meta_for(&zst(&plain)),
        )]);
        let affected = splice_updates(&mut index, updates);
        assert_eq!(index.len(), 1);
        assert_eq!(index[0].id, "a");
        assert_eq!(index[0].path, zst(&plain).to_string_lossy());
        assert!(affected.contains("/project"));

        // Deleting it removes the entry.
        let gone = HashMap::from([(plain.file_name().unwrap().to_os_string(), None)]);
        splice_updates(&mut index, gone);
        assert!(index.is_empty());
    }

    /// Text that zstd cannot shrink, so the file exceeds the size that is
    /// counted right away.
    fn noise() -> String {
        (0..20_000).map(|_| uuid::Uuid::new_v4().to_string()).collect()
    }

    #[test]
    fn large_compressed_sessions_are_counted_later_and_never_look_empty() {
        let home = Home::new();
        let path = zst(&home.active("big"));
        let mut rows = conversation("big", 3);
        rows.push(text_row("assistant", &noise()));
        fs::write(&path, compress(&jsonl(&rows))).unwrap();

        let pending = file_meta_for(&path).unwrap();
        assert!(pending.count_pending);
        assert_eq!(pending.status, SessionStatus::Valid);
        assert_eq!(pending.first_prompt.as_deref(), Some("question 0"));
        // Pending sessions count towards their project.
        let projects = projects_from_file_index(std::slice::from_ref(&pending));
        assert_eq!(projects[0].session_count, 1);

        let started = pending.signature;
        let counted = count_messages(&path).unwrap();
        let mut cache = CodexDiskCache {
            file_index: Some(vec![pending.clone()]),
            projects: Some(projects),
            ..CodexDiskCache::default()
        };
        assert!(publish_counts(&mut cache, vec![(started, counted.clone())]));
        let entry = &cache.file_index.as_ref().unwrap()[0];
        assert!(!entry.count_pending);
        assert_eq!((entry.message_count, entry.status), (7, SessionStatus::Valid));
        assert!(cache.projects.is_none());

        // The file changed after counting started: the result is dropped.
        let newer = CodexFileMeta {
            signature: FileSignature { modified_key: 1, len: 1 },
            ..pending
        };
        cache.file_index = Some(vec![newer]);
        assert!(!publish_counts(&mut cache, vec![(started, counted)]));
        assert!(cache.file_index.as_ref().unwrap()[0].count_pending);
    }

    #[test]
    fn a_counted_session_without_messages_becomes_empty() {
        let home = Home::new();
        let path = zst(&home.active("silent"));
        let rows = [
            meta_row("silent"),
            serde_json::json!({"type": "event_msg", "payload": {"type": "info", "message": noise()}}),
        ];
        fs::write(&path, compress(&jsonl(&rows))).unwrap();
        let listed = file_meta_for(&path).unwrap();
        // The whole file was read while looking for a prompt.
        assert!(!listed.count_pending);
        assert_eq!(listed.status, SessionStatus::Empty);
        assert_eq!(count_messages(&path).unwrap().status, SessionStatus::Empty);
        assert!(ensure_rollout_is_empty(&path).is_ok());
    }

    #[test]
    fn unreadable_sessions_are_neither_empty_nor_cleaned_up() {
        let home = Home::new();
        let garbage = zst(&home.active("garbage"));
        fs::write(&garbage, "not zstd").unwrap();
        assert!(file_meta_for(&garbage).is_none());
        assert!(ensure_rollout_is_empty(&garbage).is_err());

        // Breaks off after the header: no message was seen, but it may have some.
        let torn = zst(&home.active("torn"));
        let mut bytes = compress(&jsonl(&[meta_row("torn")]));
        let rest = compress(&jsonl(&conversation("torn", 2)[1..]));
        bytes.extend_from_slice(&rest[..rest.len() / 2]);
        fs::write(&torn, bytes).unwrap();
        assert_eq!(file_meta_for(&torn).unwrap().status, SessionStatus::Valid);
        assert!(ensure_rollout_is_empty(&torn).is_err());

        // An explicit delete takes every session, counted or not.
        let sessions = vec![SessionIndexEntry {
            session_id: "torn".to_string(),
            file_path: torn.to_string_lossy().into_owned(),
            message_count_pending: true,
            ..SessionIndexEntry::default()
        }];
        assert_eq!(recyclable_sessions(sessions), vec![(vec![torn], "torn".to_string())]);

        // Deleting one form must not bring the hidden other one back.
        let plain = home.active("twice");
        fs::write(&plain, jsonl(&conversation("twice", 1))).unwrap();
        let compressed = zst(&plain);
        fs::write(&compressed, compress(&jsonl(&conversation("twice", 1)))).unwrap();
        assert_eq!(
            existing_forms_in(Some(&home.0), &plain),
            vec![plain.clone(), compressed.clone()]
        );
        assert_eq!(existing_forms_in(Some(&home.0), &compressed), vec![compressed, plain]);

        let valid = home.active("valid");
        fs::write(&valid, jsonl(&conversation("valid", 1))).unwrap();
        assert!(ensure_rollout_is_empty(&valid).unwrap_err().contains("包含消息"));
    }

    #[test]
    fn tool_rows_agree_across_every_reader() {
        let item = |payload: Value| serde_json::json!({"type": "response_item", "payload": payload});
        let patch = "*** Begin Patch\n*** Add File: a.txt\n*** End Patch";
        let rows = [
            meta_row("tools"),
            text_row("user", "go"),
            item(serde_json::json!({"type": "custom_tool_call", "name": "apply_patch", "call_id": "1", "input": patch})),
            item(serde_json::json!({"type": "custom_tool_call_output", "call_id": "1", "output": "Success"})),
            item(serde_json::json!({"type": "local_shell_call", "call_id": "2", "action": {"type": "exec", "command": ["ls"]}})),
            item(serde_json::json!({"type": "web_search_call", "status": "completed", "action": {"type": "search", "query": "rust"}})),
            item(serde_json::json!({"type": "image_generation_call", "revised_prompt": "a cat", "result": "AAAA"})),
            item(serde_json::json!({"type": "additional_tools", "tools": []})),
        ];
        let home = Home::new();
        let path = home.active("tools");
        fs::write(&path, jsonl(&rows)).unwrap();

        let full = parse_all_messages_uncached(&path).unwrap();
        let blocks: Vec<&DisplayContentBlock> = full.iter().map(|message| &message.content[0]).collect();
        assert_eq!(full.len(), 6);
        assert!(matches!(blocks[1], DisplayContentBlock::FunctionCall { name, arguments, call_id }
            if name == "apply_patch" && arguments == patch && call_id == "1"));
        assert!(matches!(blocks[2], DisplayContentBlock::FunctionCallOutput { output, .. } if output == "Success"));
        assert!(matches!(blocks[3], DisplayContentBlock::FunctionCall { name, .. } if name == "local_shell"));
        assert!(matches!(blocks[4], DisplayContentBlock::FunctionCall { name, arguments, .. }
            if name == "web_search" && arguments.contains("rust")));
        assert!(matches!(blocks[5], DisplayContentBlock::FunctionCall { arguments, .. } if arguments == "a cat"));

        let tail = parse_session_messages(&path, 0, 2, true).unwrap();
        assert_eq!(tail.total, full.len());
        assert_eq!(uuids(&tail.messages), uuids(&full[4..]));
        let navigation = parse_navigation_messages(&path).unwrap();
        assert_eq!(navigation.len(), full.len());
        for (short, long) in navigation.iter().zip(&full) {
            assert_eq!((&short.uuid, &short.role), (&long.uuid, &long.role));
        }

        // A session that only ran custom tools is not empty.
        fs::write(&path, jsonl(&[rows[0].clone(), rows[2].clone()])).unwrap();
        let scan = scan_session_file(&path, ScanDepth::Full).unwrap();
        assert_eq!((scan.status(), scan.message_count), (SessionStatus::Valid, 0));
        clear_message_cache_for_path(&path);
    }

    #[test]
    fn images_are_placeholders_until_they_are_requested() {
        let url = "data:image/png;base64,QUJD";
        let rows = [
            meta_row("images"),
            serde_json::json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [
                {"type": "input_text", "text": "look"},
                {"type": "input_image", "image_url": url},
                {"type": "input_image", "image_url": "https://example.com/a.png"}
            ]}}),
            serde_json::json!({"type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "1",
                "output": [{"type": "input_text", "text": "shot"}, {"type": "input_image", "image_url": url}]}}),
        ];
        let home = Home::new();
        let path = zst(&home.active("images"));
        fs::write(&path, compress(&jsonl(&rows))).unwrap();
        let messages = parse_all_messages_uncached(&path).unwrap();
        let image_ref = |block: &DisplayContentBlock| match block {
            DisplayContentBlock::Image { image_ref, .. } => image_ref.clone(),
            other => panic!("expected an image, got {other:?}"),
        };
        let user = &messages[0].content;
        assert_eq!(user.len(), 3);
        let loaded = load_image(&path, &image_ref(&user[1]).unwrap()).unwrap();
        assert_eq!((loaded.media_type.as_str(), loaded.data_base64.as_str()), ("image/png", "QUJD"));
        // Remote images are never fetched.
        assert_eq!(image_ref(&user[2]), None);

        let tool = &messages[1].content;
        assert!(matches!(&tool[0], DisplayContentBlock::FunctionCallOutput { output, .. } if output == "shot"));
        assert!(load_image(&path, &image_ref(&tool[1]).unwrap()).is_ok());

        for bad in ["", "1", "1:content", "1:content:9", "0:content:0", "1:cwd:0", "1:content:1:2", "99:output:0"] {
            assert!(load_image(&path, bad).is_err(), "{bad}");
        }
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
