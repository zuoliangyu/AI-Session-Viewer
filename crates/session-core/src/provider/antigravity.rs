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

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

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
pub(crate) const SUMMARIES_DB_FILE: &str = "conversation_summaries.db";
const MAX_TOOL_ARGS: usize = 20_000;
const MAX_TOOL_OUTPUT: usize = 50_000;
const MAX_ARTIFACT_BYTES: u64 = 2 * 1024 * 1024;
const MAX_ARTIFACT_DEPTH: usize = 2;

pub struct SessionMeta {
    pub id: String,
    pub project_id: String,
}

/// One underlying source file or index table read while loading an Antigravity session.
#[derive(Debug, Clone)]
pub(crate) struct SourceFileInfo {
    pub name: String,
    pub kind: &'static str,
    pub size_bytes: u64,
}

/// Completeness and recovery facts collected while reading an Antigravity session.
#[derive(Debug, Clone, Default)]
pub(crate) struct StepReadReport {
    pub sources: Vec<SourceFileInfo>,
    pub used_companion: bool,
    pub companion_recovered_steps: usize,
    pub used_fts_fallback: bool,
    pub malformed_lines: usize,
    pub truncated_steps: Vec<u64>,
    pub missing_step_ranges: Vec<(u64, u64)>,
}

/// One Markdown artifact stored under `brain/<id>/`.
#[derive(Debug, Clone)]
pub(crate) struct BrainArtifact {
    pub name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub modified: Option<String>,
}

// ── Locations ──

const CLI_APP_DIR: &str = "antigravity-cli";

/// The fixed app data directories, in watch order: IDE, CLI, IDE profile, ACP agent.
fn fixed_app_roots() -> [Option<PathBuf>; 4] {
    let home = super::gemini::gemini_home();
    ["antigravity", CLI_APP_DIR, "antigravity-ide", "antigravity-acp"]
        .map(|name| home.as_ref().map(|home| home.join(name)))
}

/// `~/.cc-switch/agy`: cc-switch runs `agy` for API-key providers with a
/// private `--gemini_dir=~/.cc-switch/agy/<provider>`, so those conversations
/// live under `<provider>/antigravity-cli/`.
pub fn cc_switch_profiles_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".cc-switch").join("agy"))
}

/// `<profile>/antigravity-cli` of every cc-switch agy profile, sorted.
fn cc_switch_cli_roots() -> Vec<PathBuf> {
    let Some(profiles) = cc_switch_profiles_dir() else {
        return Vec::new();
    };
    let mut roots: Vec<PathBuf> = fs::read_dir(profiles)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path().join(CLI_APP_DIR))
        .filter(|root| root.is_dir())
        .collect();
    roots.sort();
    roots
}

/// Every app data directory: the fixed ones plus cc-switch's agy profiles.
fn app_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = fixed_app_roots().into_iter().flatten().collect();
    roots.extend(cc_switch_cli_roots());
    roots
}

/// Every app data directory: the fixed ones plus cc-switch's agy profiles.
pub fn all_app_roots() -> Vec<PathBuf> {
    app_roots()
}

/// The brain directory of every fixed app root, the roots watched for
/// transcript changes (index-aligned with the watcher tables). cc-switch
/// profiles are watched through [`cc_switch_profiles_dir`].
pub fn get_sessions_dirs() -> [Option<PathBuf>; 4] {
    fixed_app_roots().map(|root| root.map(|root| root.join("brain")))
}

/// The brain directory of every app root, including cc-switch profiles.
pub fn all_sessions_dirs() -> Vec<PathBuf> {
    app_roots().into_iter().map(|root| root.join("brain")).collect()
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
    for root in app_roots() {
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

/// Synthetic read-only session path for a conversation recovered from
/// `conversation_summaries.db`'s `conversations_fts` table:
/// `<app_root>/conversation_summaries.db#<conversation_id>`.
pub(crate) fn fts_session_path(db_path: &Path, id: &str) -> PathBuf {
    let mut raw = db_path.as_os_str().to_owned();
    raw.push("#");
    raw.push(id);
    PathBuf::from(raw)
}

/// Split an FTS fallback session path into `(db_path, conversation_id)`.
pub(crate) fn parse_fts_path(path: &Path) -> Option<(PathBuf, String)> {
    let text = path.to_str()?;
    let (db_str, id) = text.rsplit_once('#')?;
    if db_str.is_empty() || id.is_empty() {
        return None;
    }
    if !crate::paths::is_single_normal_component(id)
        || crate::metadata::validate_session_id(id).is_err()
    {
        return None;
    }
    let db_path = PathBuf::from(db_str);
    if db_path.file_name().and_then(|name| name.to_str()) != Some(SUMMARIES_DB_FILE) {
        return None;
    }
    Some((db_path, id.to_string()))
}

/// Whether `path` points to a conversation recovered read-only from `conversations_fts`.
pub fn is_fts_path(path: &Path) -> bool {
    parse_fts_path(path).is_some()
}

/// Canonicalize either a normal transcript file or an FTS fallback path
/// (canonicalizing the backing `conversation_summaries.db` and preserving `#<id>`).
pub(crate) fn canonicalize_session_path(path: &Path) -> Result<PathBuf, String> {
    if let Some((db_path, id)) = parse_fts_path(path) {
        let canonical_db = db_path
            .canonicalize()
            .map_err(|e| format!("Failed to resolve session file: {e}"))?;
        return Ok(fts_session_path(&canonical_db, &id));
    }
    path.canonicalize()
        .map_err(|e| format!("Failed to resolve session file: {e}"))
}

/// The sibling transcript file (`transcript_full.jsonl` <-> `transcript.jsonl`),
/// if `path` is one of them.
pub(crate) fn sibling_transcript(path: &Path) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_str()?;
    let companion = match file_name {
        "transcript_full.jsonl" => "transcript.jsonl",
        "transcript.jsonl" => "transcript_full.jsonl",
        _ => return None,
    };
    Some(path.parent()?.join(companion))
}

fn wal_path(db_path: &Path) -> PathBuf {
    let mut wal = db_path.as_os_str().to_owned();
    wal.push("-wal");
    PathBuf::from(wal)
}

fn raw_file_signature(path: &Path) -> Option<FileSignature> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
    let modified_key = duration
        .as_secs()
        .saturating_mul(1_000_000_000)
        .saturating_add(u64::from(duration.subsec_nanos()));
    Some(FileSignature {
        modified_key,
        len: metadata.len(),
    })
}

fn combine_signatures(primary: FileSignature, secondary: Option<FileSignature>) -> FileSignature {
    match secondary {
        Some(other) => FileSignature {
            modified_key: primary.modified_key.max(other.modified_key),
            len: primary.len.saturating_add(other.len),
        },
        None => primary,
    }
}

fn db_signature(db_path: &Path) -> Option<FileSignature> {
    let primary = raw_file_signature(db_path)?;
    let wal = raw_file_signature(&wal_path(db_path));
    Some(combine_signatures(primary, wal))
}

struct FtsSignatureCacheEntry {
    db_sig: FileSignature,
    /// `None` when the table could not be read at `db_sig`.
    signatures: Option<HashMap<String, FileSignature>>,
}

fn fts_signature_cache() -> &'static Mutex<HashMap<PathBuf, FtsSignatureCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, FtsSignatureCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Signature of one conversation in `conversations_fts`. All conversations
/// share one database, so its own signature would make every one of them look
/// changed whenever Antigravity writes anything.
fn fts_signature(db_path: &Path, id: &str) -> Option<FileSignature> {
    let db_sig = db_signature(db_path)?;
    // Held while reading: parallel searches ask for many sessions at once and
    // must not each read the table.
    let mut cache = fts_signature_cache().lock();
    if cache.get(db_path).is_none_or(|entry| entry.db_sig != db_sig) {
        let signatures = read_fts_signatures(db_path).ok();
        cache.insert(db_path.to_path_buf(), FtsSignatureCacheEntry { db_sig, signatures });
    }
    match &cache.get(db_path)?.signatures {
        Some(signatures) => signatures.get(id).copied(),
        // Unreadable is not the same as deleted; any change counts then.
        None => Some(db_sig),
    }
}

/// Per conversation: `modified_key` is Antigravity's own last-modified time (0
/// when unknown). `len` holds the size of the rows its messages are built from
/// above 32 bits of their hash: it still grows with the conversation, notices
/// same-size edits, and fits the signed columns signatures are stored in.
/// Those outlive the process, so the hash must not vary between builds.
fn read_fts_signatures(db_path: &Path) -> Result<HashMap<String, FileSignature>, String> {
    use rusqlite::types::ValueRef;
    use sha2::{Digest, Sha256};

    let hashers = query_readonly_db(db_path, |connection| {
        let mut hashers: HashMap<String, (Sha256, u64)> = HashMap::new();
        if !has_table(connection, "conversations_fts")? {
            return Ok(hashers);
        }
        let mut statement = connection.prepare(
            "SELECT conversation_id, chunk_index, chunk_first_step, user_step_byte_offsets, agent_step_byte_offsets, user_body, agent_body \
             FROM conversations_fts \
             WHERE chunk_index IS NULL OR chunk_index >= 0 \
             ORDER BY conversation_id ASC, chunk_index ASC",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let Ok(id) = row.get::<_, String>(0) else {
                continue;
            };
            let (hasher, size) = hashers.entry(id).or_default();
            for column in 1..7usize {
                let (kind, number, bytes): (u8, [u8; 8], &[u8]) = match row.get_ref(column)? {
                    ValueRef::Null => (0, [0; 8], &[]),
                    ValueRef::Integer(value) => (1, value.to_le_bytes(), &[]),
                    ValueRef::Real(value) => (2, value.to_le_bytes(), &[]),
                    ValueRef::Text(text) => (3, (text.len() as u64).to_le_bytes(), text),
                    ValueRef::Blob(blob) => (4, (blob.len() as u64).to_le_bytes(), blob),
                };
                hasher.update([kind]);
                hasher.update(number);
                hasher.update(bytes);
                *size += bytes.len() as u64;
            }
        }
        Ok(hashers)
    })?;

    let summaries = cached_metadata(db_path.to_path_buf(), read_summaries_db);
    Ok(hashers
        .into_iter()
        .map(|(id, (hasher, size))| {
            let digest = hasher.finalize();
            let hash = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]);
            let modified_key = summaries
                .get(&id)
                .and_then(|summary| summary.last_modified.as_deref())
                .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
                .and_then(|time| u64::try_from(time.timestamp_millis()).ok())
                .map_or(0, |millis| millis.saturating_mul(1_000_000));
            let signature = FileSignature {
                modified_key,
                len: (size.min(i32::MAX as u64) << 32) | u64::from(hash),
            };
            (id, signature)
        })
        .collect())
}

/// Signature for Antigravity FTS fallback paths (the conversation's own rows)
/// or dual-log transcript paths (`transcript_full.jsonl` + sibling `transcript.jsonl`).
/// Returns `None` for non-Antigravity paths so callers keep the plain metadata fast path.
pub(crate) fn path_file_signature(path: &Path) -> Option<FileSignature> {
    if let Some((db_path, id)) = parse_fts_path(path) {
        return fts_signature(&db_path, &id);
    }
    if let Some(companion) = sibling_transcript(path) {
        let primary = raw_file_signature(path)?;
        let other = raw_file_signature(&companion);
        return Some(combine_signatures(primary, other));
    }
    None
}

/// Modification key for Antigravity FTS fallback or dual-log paths, else `None`.
pub(crate) fn path_modified_key(path: &Path) -> Option<u64> {
    path_file_signature(path).map(|signature| signature.modified_key)
}

/// `brain/<id>/.system_generated/logs/<file>` or `conversation_summaries.db#<id>` → `<id>`.
fn conversation_id_of(transcript: &Path) -> Option<String> {
    if let Some((_, id)) = parse_fts_path(transcript) {
        return Some(id);
    }
    let logs = transcript.parent()?;
    let generated = logs.parent()?;
    Some(generated.parent()?.file_name()?.to_str()?.to_string())
}

/// Resolve the app root directory for either a transcript file or an FTS fallback path.
fn app_root_buf_of(path: &Path) -> Option<PathBuf> {
    if let Some((db_path, _)) = parse_fts_path(path) {
        return db_path.parent().map(Path::to_path_buf);
    }
    app_root_of(path).map(Path::to_path_buf)
}

/// Resolve `brain/<id>` for a transcript file or an FTS fallback path (may or may not exist).
pub(crate) fn conversation_dir_for(path: &Path) -> Option<PathBuf> {
    if let Some((db_path, id)) = parse_fts_path(path) {
        return db_path.parent().map(|root| root.join("brain").join(id));
    }
    path.ancestors().nth(3).map(Path::to_path_buf)
}

fn is_cli_root(root: &Path) -> bool {
    root.file_name().and_then(|name| name.to_str()) == Some(CLI_APP_DIR)
}

/// `~/.cc-switch/agy/<provider>` for a CLI root inside a cc-switch profile.
/// Matched by directory names so canonical (`\\?\`) paths match too.
fn cc_switch_profile_of(root: &Path) -> Option<&Path> {
    if !is_cli_root(root) {
        return None;
    }
    let profile = root.parent()?;
    let agy = profile.parent()?;
    let cc_switch = agy.parent()?;
    (agy.file_name()? == "agy" && cc_switch.file_name()? == ".cc-switch").then_some(profile)
}

/// Which app wrote a conversation, shown next to the session.
fn app_label(root: &Path) -> &'static str {
    if cc_switch_profile_of(root).is_some() {
        return "CLI · cc-switch";
    }
    match root.file_name().and_then(|name| name.to_str()) {
        Some(CLI_APP_DIR) => "CLI",
        Some("antigravity-acp") => "ACP",
        _ => "IDE",
    }
}

/// `brain/<id>/.system_generated/logs/<file>` → the app root.
fn app_root_of(transcript: &Path) -> Option<&Path> {
    transcript.ancestors().nth(5)
}

/// Whether a transcript belongs to the Antigravity CLI (`agy`), the only
/// app whose conversations can be resumed or deleted from the app.
pub fn is_cli_transcript(transcript: &Path) -> bool {
    if is_fts_path(transcript) {
        return false;
    }
    app_root_of(transcript).is_some_and(is_cli_root)
}

/// Drop a Windows verbatim prefix (`\\?\C:\…`), which `agy` cannot open.
fn plain_path_string(path: &Path) -> String {
    crate::provider_sync::global_state::normalize_path_string(&path.to_string_lossy())
}

/// The private `--gemini_dir` a cc-switch profile conversation must be
/// resumed with; `None` for the default `~/.gemini/antigravity-cli`.
pub fn private_gemini_dir(transcript: &Path) -> Option<String> {
    app_root_of(transcript)
        .and_then(cc_switch_profile_of)
        .map(plain_path_string)
}

/// Which of `roots` holds the native store of conversation `id`; a transcript
/// alone cannot be continued. Like the session list, the newer one wins if
/// several do.
pub(crate) fn conversation_root(roots: &[PathBuf], id: &str) -> Option<PathBuf> {
    crate::metadata::validate_session_id(id).ok()?;
    roots
        .iter()
        .filter(|root| root.join("conversations").join(format!("{id}.db")).is_file())
        .max_by_key(|root| {
            transcript_in(&root.join("brain").join(id))
                .and_then(|transcript| file_modified_key(&transcript).ok())
                .unwrap_or(0)
        })
        .cloned()
}

const DELETED_CLI_IDS_FILE: &str = "antigravity-deleted-cli-ids.json";

fn deleted_cli_ids_path() -> Option<PathBuf> {
    // Unit tests must not touch the user's app data directory.
    if cfg!(test) {
        return None;
    }
    crate::app_dir::cache_file(DELETED_CLI_IDS_FILE)
}

fn deleted_cli_ids_cache() -> &'static Mutex<(u64, HashSet<String>)> {
    static CACHE: OnceLock<Mutex<(u64, HashSet<String>)>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new((0, HashSet::new())))
}

fn load_deleted_cli_ids_from(path: &Path) -> HashSet<String> {
    crate::app_dir::read_json_cache::<Vec<String>>(path)
        .unwrap_or_default()
        .into_iter()
        .collect()
}

fn save_deleted_cli_ids_to(path: &Path, ids: &HashSet<String>) -> Result<(), String> {
    let mut sorted: Vec<&str> = ids.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    crate::app_dir::write_json_cache(path, &sorted)
}

/// CLI conversation IDs explicitly deleted via AI-Session-Viewer.
/// Kept in ASV's own app directory so stale rows left behind in Antigravity's
/// read-only `conversation_summaries.db` (`conversations_fts`) do not resurrect
/// deleted sessions.
fn load_deleted_cli_ids() -> HashSet<String> {
    let Some(path) = deleted_cli_ids_path() else {
        return deleted_cli_ids_cache().lock().1.clone();
    };
    let mtime = file_modified_key(&path).unwrap_or(0);
    let mut cache = deleted_cli_ids_cache().lock();
    if mtime == 0 {
        if cache.0 != 0 {
            *cache = (0, HashSet::new());
        }
        return cache.1.clone();
    }
    if cache.0 != mtime {
        cache.1 = load_deleted_cli_ids_from(&path);
        cache.0 = mtime;
    }
    cache.1.clone()
}

fn record_deleted_cli_id(id: &str) {
    let mut cache = deleted_cli_ids_cache().lock();
    if let Some(path) = deleted_cli_ids_path() {
        let mut merged = load_deleted_cli_ids_from(&path);
        merged.extend(cache.1.iter().cloned());
        merged.insert(id.to_string());
        if save_deleted_cli_ids_to(&path, &merged).is_ok() {
            cache.0 = file_modified_key(&path).unwrap_or(0);
        }
        cache.1 = merged;
    } else {
        cache.1.insert(id.to_string());
    }
}

/// Delete a CLI conversation the way `agy` itself does, then drop the
/// transcript directory `agy conversations clean` leaves behind (otherwise
/// the conversation would keep showing up here). Not recoverable: the
/// binary conversation store is gone. IDE conversations are refused.
pub fn delete_cli_conversation(transcript: &Path) -> Result<(), String> {
    if is_fts_path(transcript) {
        return Err("这是从 FTS 索引只读恢复的会话，无独立转录文件，无法删除".to_string());
    }
    let root = app_root_of(transcript)
        .filter(|root| is_cli_root(root))
        .ok_or_else(|| {
            "这是 Antigravity IDE 创建的会话，只能在 Antigravity IDE 中删除".to_string()
        })?;
    let id = conversation_id_of(transcript)
        .ok_or_else(|| "Invalid Antigravity transcript path".to_string())?;
    crate::metadata::validate_session_id(&id)?;
    let conversation_dir = root.join("brain").join(&id);

    // A conversation whose store is already gone only needs its leftovers removed.
    if root.join("conversations").join(format!("{id}.db")).exists() {
        let agy = crate::cli::find_agy()
            .ok_or_else(|| "未找到 Antigravity CLI（agy），无法删除会话".to_string())?;
        let gemini_dir = root
            .parent()
            .ok_or_else(|| "Invalid Antigravity app directory".to_string())?;
        let output = crate::cli::background_command(&agy)
            .arg(format!("--gemini_dir={}", plain_path_string(gemini_dir)))
            .args(["conversations", "clean", "--yes", id.as_str()])
            .output()
            .map_err(|e| format!("Failed to run agy: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let detail = if stderr.trim().is_empty() { stdout } else { stderr };
            return Err(format!("agy 删除会话失败：{}", detail.trim()));
        }
    }

    if conversation_dir.exists() {
        fs::remove_dir_all(&conversation_dir)
            .map_err(|e| format!("会话已从 agy 删除，但清理记录目录失败：{e}"))?;
    }
    record_deleted_cli_id(&id);
    invalidate_sessions_cache();
    Ok(())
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

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Run a read-only SQLite query against `path`. If opening or reading the live
/// database hits a SQLite error (for example WAL lock contention with a running
/// Antigravity instance), snapshot the db plus its `-wal`/`-shm` sidecars into
/// a temporary directory and read the snapshot without touching the originals.
fn query_readonly_db<T>(
    path: &Path,
    query: impl Fn(&rusqlite::Connection) -> rusqlite::Result<T>,
) -> Result<T, String> {
    use rusqlite::{Connection, OpenFlags};

    if !path.is_file() {
        return Err(format!("Database not found: {}", path.display()));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if let Ok(connection) = Connection::open_with_flags(path, flags) {
        let _ = connection.busy_timeout(std::time::Duration::from_millis(500));
        match query(&connection) {
            Ok(result) => return Ok(result),
            Err(rusqlite::Error::SqliteFailure(_, _)) => {}
            Err(err) => return Err(format!("SQLite query failed: {err}")),
        }
    }

    let temp_dir = std::env::temp_dir().join(format!("asv-ag-db-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&temp_dir)
        .map_err(|e| format!("Failed to create temporary db snapshot dir: {e}"))?;
    let _guard = TempDirGuard(temp_dir.clone());
    let file_name = path
        .file_name()
        .ok_or_else(|| "Invalid Antigravity database path".to_string())?;
    let copied_db = temp_dir.join(file_name);
    fs::copy(path, &copied_db)
        .map_err(|e| format!("Failed to copy Antigravity database snapshot: {e}"))?;
    for suffix in ["-wal", "-shm"] {
        let mut src = path.as_os_str().to_owned();
        src.push(suffix);
        let src_path = PathBuf::from(src);
        if src_path.is_file() {
            let mut dst = copied_db.as_os_str().to_owned();
            dst.push(suffix);
            let _ = fs::copy(&src_path, PathBuf::from(dst));
        }
    }
    let connection = Connection::open_with_flags(&copied_db, flags)
        .map_err(|e| format!("Failed to open Antigravity database snapshot: {e}"))?;
    let _ = connection.busy_timeout(std::time::Duration::from_millis(500));
    query(&connection).map_err(|e| format!("SQLite snapshot query failed: {e}"))
}

fn has_table(connection: &rusqlite::Connection, table_name: &str) -> rusqlite::Result<bool> {
    let count: i64 = connection.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        rusqlite::params![table_name],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn read_summaries_db(path: &Path) -> HashMap<String, Summary> {
    query_readonly_db(path, |connection| {
        if !has_table(connection, "conversation_summaries")? {
            return Ok(HashMap::new());
        }
        let mut statement = connection.prepare(
            "SELECT conversation_id, title, workspace_uris, last_modified_time FROM conversation_summaries",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?;
        Ok(rows
            .flatten()
            .filter_map(|(id, title, workspaces, modified)| {
                let id = id.filter(|id| !id.is_empty())?;
                let workspace = workspaces
                    .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                    .and_then(|uris| uris.iter().find_map(|uri| file_uri_to_path(uri)));
                Some((
                    id,
                    Summary {
                        title: title
                            .map(|title| title.trim().to_string())
                            .filter(|title| !title.is_empty()),
                        workspace,
                        last_modified: modified.as_deref().and_then(normalize_timestamp),
                    },
                ))
            })
            .collect())
    })
    .unwrap_or_default()
}

struct FtsChunkRow {
    chunk_index: i64,
    chunk_first_step: i64,
    user_offsets: rusqlite::types::Value,
    agent_offsets: rusqlite::types::Value,
    user_body: Option<String>,
    agent_body: Option<String>,
}

type FtsBatchSummaries = HashMap<String, Option<TranscriptInfo>>;

struct FtsBatchResult {
    all_ids: HashSet<String>,
    summaries: FtsBatchSummaries,
}

struct FtsBatchCacheEntry {
    db_sig: FileSignature,
    all_ids: HashSet<String>,
    /// Computed FTS summary for each fetched conversation (`None` = empty / 0 text messages).
    summaries: FtsBatchSummaries,
}

type FtsBatchCache = HashMap<PathBuf, FtsBatchCacheEntry>;

fn fts_batch_cache() -> &'static Mutex<FtsBatchCache> {
    static CACHE: OnceLock<Mutex<FtsBatchCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn parse_step_offsets(value: rusqlite::types::Value) -> Vec<(u64, usize)> {
    let bytes = match value {
        rusqlite::types::Value::Blob(bytes) => bytes,
        rusqlite::types::Value::Text(text) => text.into_bytes(),
        _ => return Vec::new(),
    };
    let Ok(pairs) = serde_json::from_slice::<Vec<[u64; 2]>>(&bytes) else {
        return Vec::new();
    };
    pairs
        .into_iter()
        .map(|[step, offset]| (step, offset as usize))
        .collect()
}

fn slice_utf8_lossy(text: &str, start: usize, end: usize) -> String {
    let bytes = text.as_bytes();
    let start = start.min(bytes.len());
    let end = end.min(bytes.len()).max(start);
    String::from_utf8_lossy(&bytes[start..end]).trim().to_string()
}

/// Merge a text segment for `(step_index, role_order)` across chunks.
///
/// Antigravity's `conversations_fts` chunks use step-level sliding windows that
/// repeat overlapping steps verbatim across adjacent chunks. Identical or
/// subsumed duplicates are ignored; a strictly longer superset replaces the
/// shorter copy; genuinely distinct segments for the same step are joined with
/// a newline instead of overwriting earlier content.
fn merge_fts_segment(
    entries: &mut BTreeMap<(u64, u8), (&'static str, String)>,
    key: (u64, u8),
    role: &'static str,
    text: String,
) {
    if text.is_empty() {
        return;
    }
    match entries.get_mut(&key) {
        None => {
            entries.insert(key, (role, text));
        }
        Some((_, existing)) => {
            if existing.as_str() == text || existing.contains(&text) {
                return;
            }
            if text.contains(existing.as_str()) {
                *existing = text;
            } else {
                existing.push('\n');
                existing.push_str(&text);
            }
        }
    }
}

fn push_fts_body_segments(
    entries: &mut BTreeMap<(u64, u8), (&'static str, String)>,
    body: &str,
    offsets: &[(u64, usize)],
    fallback_step: u64,
    role: &'static str,
    role_order: u8,
) {
    if body.trim().is_empty() {
        return;
    }
    if offsets.is_empty() {
        let text = if role == "user" {
            user_request_text(body)
        } else {
            body.trim().to_string()
        };
        merge_fts_segment(entries, (fallback_step, role_order), role, text);
        return;
    }
    for (idx, &(step_index, start)) in offsets.iter().enumerate() {
        let end = offsets
            .get(idx + 1)
            .map_or(body.len(), |(_, next_offset)| *next_offset);
        let segment = slice_utf8_lossy(body, start, end);
        let text = if role == "user" {
            user_request_text(&segment)
        } else {
            segment
        };
        merge_fts_segment(entries, (step_index, role_order), role, text);
    }
}

fn fts_chunks_to_messages(chunks: Vec<FtsChunkRow>) -> (Vec<DisplayMessage>, usize) {
    let mut entries: BTreeMap<(u64, u8), (&'static str, String)> = BTreeMap::new();
    let mut approx_bytes = 0usize;
    for chunk in chunks {
        // Antigravity stores a metadata row at chunk_index = -1 with empty bodies.
        if chunk.chunk_index < 0 {
            continue;
        }
        let fallback_step = if chunk.chunk_first_step >= 0 {
            chunk.chunk_first_step as u64
        } else {
            (chunk.chunk_index as u64).saturating_mul(1000)
        };
        let user_offsets = parse_step_offsets(chunk.user_offsets);
        let agent_offsets = parse_step_offsets(chunk.agent_offsets);
        if let Some(body) = chunk.user_body {
            approx_bytes = approx_bytes.saturating_add(body.len());
            push_fts_body_segments(&mut entries, &body, &user_offsets, fallback_step, "user", 0);
        }
        if let Some(body) = chunk.agent_body {
            approx_bytes = approx_bytes.saturating_add(body.len());
            push_fts_body_segments(
                &mut entries,
                &body,
                &agent_offsets,
                fallback_step.saturating_add(1),
                "assistant",
                1,
            );
        }
    }

    let messages = entries
        .into_iter()
        .map(|((step_index, _), (role, text))| DisplayMessage {
            uuid: Some(format!("fts-step-{step_index}")),
            parent_uuid: None,
            role: role.to_string(),
            timestamp: None,
            model: None,
            content: vec![DisplayContentBlock::Text { text }],
        })
        .collect();
    (messages, approx_bytes)
}

fn read_fts_chunks_for_ids(
    connection: &rusqlite::Connection,
    needed_ids: &HashSet<String>,
) -> rusqlite::Result<FtsBatchSummaries> {
    if needed_ids.is_empty() || !has_table(connection, "conversations_fts")? {
        return Ok(HashMap::new());
    }
    let mut statement = connection.prepare(
        "SELECT conversation_id, chunk_index, chunk_first_step, user_step_byte_offsets, agent_step_byte_offsets, user_body, agent_body \
         FROM conversations_fts \
         WHERE chunk_index IS NULL OR chunk_index >= 0 \
         ORDER BY conversation_id ASC, chunk_index ASC",
    )?;
    let mut rows = statement.query([])?;
    let mut summaries: HashMap<String, Option<TranscriptInfo>> = HashMap::new();
    let mut current_id: Option<String> = None;
    let mut current_chunks: Vec<FtsChunkRow> = Vec::new();

    let flush = |id: String,
                 chunks: &mut Vec<FtsChunkRow>,
                 out: &mut HashMap<String, Option<TranscriptInfo>>| {
        let (messages, _) = fts_chunks_to_messages(std::mem::take(chunks));
        let msg_count = text_message_count(&messages);
        let info = (msg_count > 0).then(|| TranscriptInfo {
            first_prompt: first_user_prompt(&messages),
            message_count: msg_count,
            created: None,
            last_step: None,
            model: None,
            fts_recovered: true,
        });
        out.insert(id, info);
    };

    while let Some(row) = rows.next()? {
        let Some(conv_id) = row.get::<_, Option<String>>(0)? else {
            continue;
        };
        if !needed_ids.contains(&conv_id) {
            continue;
        }
        if current_id.as_deref() != Some(conv_id.as_str()) {
            if let Some(prev_id) = current_id.take() {
                flush(prev_id, &mut current_chunks, &mut summaries);
            }
            current_id = Some(conv_id);
        }
        current_chunks.push(FtsChunkRow {
            chunk_index: row.get::<_, i64>(1).unwrap_or(0),
            chunk_first_step: row.get::<_, i64>(2).unwrap_or(0),
            user_offsets: row.get::<_, rusqlite::types::Value>(3)?,
            agent_offsets: row.get::<_, rusqlite::types::Value>(4)?,
            user_body: row.get::<_, Option<String>>(5)?,
            agent_body: row.get::<_, Option<String>>(6)?,
        });
    }
    if let Some(prev_id) = current_id.take() {
        flush(prev_id, &mut current_chunks, &mut summaries);
    }
    for id in needed_ids {
        summaries.entry(id.clone()).or_insert(None);
    }
    Ok(summaries)
}

/// Load all valid FTS conversation IDs and batch-summarize every conversation
/// not in `skip_ids` within a single read-only SQLite connection/snapshot.
fn load_fts_fallback_batch(
    db_path: &Path,
    skip_ids: &HashSet<String>,
) -> Result<FtsBatchResult, String> {
    query_readonly_db(db_path, |connection| {
        if !has_table(connection, "conversations_fts")? {
            return Ok(FtsBatchResult {
                all_ids: HashSet::new(),
                summaries: HashMap::new(),
            });
        }
        let mut id_stmt = connection.prepare(
            "SELECT DISTINCT conversation_id FROM conversations_fts WHERE conversation_id IS NOT NULL AND conversation_id != ''",
        )?;
        let id_rows = id_stmt.query_map([], |row| row.get::<_, String>(0))?;
        let all_ids: HashSet<String> = id_rows
            .flatten()
            .filter(|id| {
                crate::paths::is_single_normal_component(id)
                    && crate::metadata::validate_session_id(id).is_ok()
            })
            .collect();
        let needed_ids: HashSet<String> = all_ids
            .iter()
            .filter(|id| !skip_ids.contains(id.as_str()))
            .cloned()
            .collect();
        let summaries = read_fts_chunks_for_ids(connection, &needed_ids)?;
        Ok(FtsBatchResult { all_ids, summaries })
    })
}

fn collect_fts_summaries(
    entry: &FtsBatchCacheEntry,
    skip_ids: &HashSet<String>,
) -> HashMap<String, TranscriptInfo> {
    entry
        .all_ids
        .iter()
        .filter(|id| !skip_ids.contains(id.as_str()))
        .filter_map(|id| {
            entry
                .summaries
                .get(id)
                .and_then(Option::as_ref)
                .map(|info| (id.clone(), info.clone()))
        })
        .collect()
}

fn load_fts_fallback_summaries_cached(
    db_path: &Path,
    skip_ids: &HashSet<String>,
) -> HashMap<String, TranscriptInfo> {
    let Some(sig) = db_signature(db_path) else {
        return HashMap::new();
    };

    let missing_ids: Option<HashSet<String>> = {
        let cache = fts_batch_cache().lock();
        if let Some(entry) = cache.get(db_path).filter(|entry| entry.db_sig == sig) {
            let missing: HashSet<String> = entry
                .all_ids
                .iter()
                .filter(|id| {
                    !skip_ids.contains(id.as_str()) && !entry.summaries.contains_key(id.as_str())
                })
                .cloned()
                .collect();
            if missing.is_empty() {
                return collect_fts_summaries(entry, skip_ids);
            }
            Some(missing)
        } else {
            None
        }
    };

    if let Some(missing) = missing_ids {
        if let Ok(extra) = query_readonly_db(db_path, |conn| read_fts_chunks_for_ids(conn, &missing))
        {
            let mut cache = fts_batch_cache().lock();
            if let Some(entry) = cache.get_mut(db_path).filter(|entry| entry.db_sig == sig) {
                entry.summaries.extend(extra);
                return collect_fts_summaries(entry, skip_ids);
            }
        }
    }

    let Ok(FtsBatchResult { all_ids, summaries }) = load_fts_fallback_batch(db_path, skip_ids) else {
        return HashMap::new();
    };
    let mut cache = fts_batch_cache().lock();
    let entry = FtsBatchCacheEntry {
        db_sig: sig,
        all_ids,
        summaries,
    };
    let result = collect_fts_summaries(&entry, skip_ids);
    cache.insert(db_path.to_path_buf(), entry);
    result
}

/// Recover user and assistant dialogue read-only from `conversations_fts` in
/// `conversation_summaries.db`, ordering chunks and per-step slices by `step_index`.
pub(crate) fn read_fts_messages(
    db_path: &Path,
    conversation_id: &str,
) -> Result<(Vec<DisplayMessage>, usize), String> {
    let chunks = query_readonly_db(db_path, |connection| {
        if !has_table(connection, "conversations_fts")? {
            return Ok(Vec::new());
        }
        let mut statement = connection.prepare(
            "SELECT chunk_index, chunk_first_step, user_step_byte_offsets, agent_step_byte_offsets, user_body, agent_body \
             FROM conversations_fts \
             WHERE conversation_id = ?1 AND (chunk_index IS NULL OR chunk_index >= 0) \
             ORDER BY chunk_index ASC",
        )?;
        let rows = statement.query_map(rusqlite::params![conversation_id], |row| {
            Ok(FtsChunkRow {
                chunk_index: row.get::<_, i64>(0).unwrap_or(0),
                chunk_first_step: row.get::<_, i64>(1).unwrap_or(0),
                user_offsets: row.get::<_, rusqlite::types::Value>(2)?,
                agent_offsets: row.get::<_, rusqlite::types::Value>(3)?,
                user_body: row.get::<_, Option<String>>(4)?,
                agent_body: row.get::<_, Option<String>>(5)?,
            })
        })?;
        Ok(rows.flatten().collect::<Vec<_>>())
    })?;

    Ok(fts_chunks_to_messages(chunks))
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
    for root in app_roots() {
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

/// Open an Antigravity transcript for raw pre-scan search, chaining the
/// sibling transcript file when present so terms recovered from the companion
/// file are not skipped before full parsing.
pub(crate) fn open_transcript_for_search(path: &Path) -> Result<Box<dyn BufRead>, String> {
    let primary = fs::File::open(path).map_err(|error| error.to_string())?;
    if let Some(companion) = sibling_transcript(path).filter(|candidate| candidate.is_file()) {
        if let Ok(secondary) = fs::File::open(&companion) {
            let combined = primary
                .chain(std::io::Cursor::new(b"\n"))
                .chain(secondary);
            return Ok(Box::new(BufReader::new(combined)));
        }
    }
    Ok(Box::new(BufReader::new(primary)))
}

// ── Transcript parsing ──

fn trim_ascii_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some(&first) = bytes.first() {
        if first.is_ascii_whitespace() {
            bytes = &bytes[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = bytes.last() {
        if last.is_ascii_whitespace() {
            bytes = &bytes[..bytes.len() - 1];
        } else {
            break;
        }
    }
    bytes
}

/// Parse one JSONL transcript into `step_index → Value`, reading byte-by-byte
/// so invalid UTF-8 lines are counted in `malformed` without aborting the rest
/// of the file. Later lines with the same `step_index` win because Antigravity
/// rewrites a step as it finishes.
fn read_jsonl_steps(path: &Path) -> Result<(BTreeMap<u64, Value>, usize, u64), String> {
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let file =
        fs::File::open(path).map_err(|e| format!("Failed to open Antigravity transcript: {e}"))?;
    let mut reader = BufReader::new(file);
    let mut steps: BTreeMap<u64, Value> = BTreeMap::new();
    let mut malformed = 0usize;
    let mut buf = Vec::new();
    let mut position = 0u64;
    loop {
        buf.clear();
        let read = reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| format!("Failed to read Antigravity transcript: {e}"))?;
        if read == 0 {
            break;
        }
        let current_pos = position;
        position += 1;
        let trimmed = trim_ascii_bytes(&buf);
        if trimmed.is_empty() {
            continue;
        }
        let Ok(raw_line) = std::str::from_utf8(trimmed) else {
            malformed += 1;
            continue;
        };
        let line = raw_line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() {
            continue;
        }
        let Ok(step) = serde_json::from_str::<Value>(line) else {
            malformed += 1;
            continue;
        };
        if !step.is_object() {
            malformed += 1;
            continue;
        }
        let index = step
            .get("step_index")
            .and_then(Value::as_u64)
            .unwrap_or(current_pos);
        steps.insert(index, step);
    }
    Ok((steps, malformed, size))
}

fn truncated_field_set(obj: &serde_json::Map<String, Value>) -> HashSet<String> {
    obj.get("truncated_fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect()
}

/// Merge two records for the same `step_index` (`primary` is preferred when
/// complete; `secondary` fills missing or truncated fields). Returns the merged
/// step and whether `secondary` contributed any field.
fn merge_step_values(mut primary: Value, secondary: Value) -> (Value, bool) {
    let (Some(p_obj), Some(s_obj)) = (primary.as_object_mut(), secondary.as_object()) else {
        return (primary, false);
    };
    let mut p_trunc = truncated_field_set(p_obj);
    let s_trunc = truncated_field_set(s_obj);
    let mut recovered = false;

    for key in ["content", "thinking", "error"] {
        let p_text = p_obj
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty());
        let s_text = s_obj
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty());
        let Some(s_str) = s_text else {
            continue;
        };
        let p_is_trunc = p_trunc.contains(key);
        let s_is_trunc = s_trunc.contains(key);
        let should_take = p_text.is_none()
            || (p_is_trunc && (!s_is_trunc || s_str.len() > p_text.map_or(0, str::len)));
        if should_take {
            p_obj.insert(key.to_string(), Value::String(s_str.to_string()));
            if !s_is_trunc {
                p_trunc.remove(key);
            }
            recovered = true;
        }
    }

    if let Some(s_calls) = s_obj.get("tool_calls").and_then(Value::as_array) {
        if !s_calls.is_empty() {
            let p_empty = p_obj
                .get("tool_calls")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty);
            let p_is_trunc = p_trunc.contains("tool_calls");
            let s_is_trunc = s_trunc.contains("tool_calls");
            if p_empty || (p_is_trunc && !s_is_trunc) {
                p_obj.insert("tool_calls".to_string(), Value::Array(s_calls.clone()));
                if !s_is_trunc {
                    p_trunc.remove("tool_calls");
                }
                recovered = true;
            }
        }
    }

    for key in [
        "created_at",
        "model",
        "status",
        "source",
        "type",
        "input_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
        "output_tokens",
    ] {
        let missing = match p_obj.get(key) {
            None | Some(Value::Null) => true,
            Some(Value::String(text)) => text.trim().is_empty(),
            _ => false,
        };
        if missing {
            if let Some(value) = s_obj.get(key) {
                let non_empty = match value {
                    Value::Null => false,
                    Value::String(text) => !text.trim().is_empty(),
                    _ => true,
                };
                if non_empty {
                    p_obj.insert(key.to_string(), value.clone());
                    recovered = true;
                }
            }
        }
    }

    if recovered {
        if p_trunc.is_empty() {
            p_obj.remove("truncated_fields");
        } else {
            let mut remaining: Vec<String> = p_trunc.into_iter().collect();
            remaining.sort();
            p_obj.insert(
                "truncated_fields".to_string(),
                Value::Array(remaining.into_iter().map(Value::String).collect()),
            );
        }
    }

    (primary, recovered)
}

fn collect_missing_ranges(steps: &BTreeMap<u64, Value>) -> Vec<(u64, u64)> {
    let mut ranges = Vec::new();
    let mut iter = steps.keys().copied();
    let Some(first) = iter.next() else {
        return ranges;
    };
    if first > 0 {
        ranges.push((0, first - 1));
    }
    let mut prev = first;
    for current in iter {
        if current > prev + 1 {
            ranges.push((prev + 1, current - 1));
        }
        prev = current;
    }
    ranges
}

/// Read `transcript_full.jsonl` and its companion `transcript.jsonl` (when
/// present), aligning and merging them by `step_index`.
fn read_merged_steps(path: &Path) -> Result<(Vec<Value>, StepReadReport), String> {
    let mut report = StepReadReport::default();

    let is_compact = path.file_name().and_then(|n| n.to_str()) == Some("transcript.jsonl");
    let sibling = sibling_transcript(path).filter(|candidate| candidate.is_file());
    let (primary_path, companion_path): (PathBuf, Option<PathBuf>) = match (is_compact, sibling) {
        (true, Some(full)) => (full, Some(path.to_path_buf())),
        (_, other) => (path.to_path_buf(), other),
    };

    let (mut merged, primary_malformed, primary_size) = read_jsonl_steps(&primary_path)?;
    report.malformed_lines += primary_malformed;
    report.sources.push(SourceFileInfo {
        name: primary_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("transcript_full.jsonl")
            .to_string(),
        kind: "transcript",
        size_bytes: primary_size,
    });

    if let Some(companion) = companion_path {
        if let Ok((secondary_map, sec_malformed, sec_size)) = read_jsonl_steps(&companion) {
            report.used_companion = true;
            report.malformed_lines += sec_malformed;
            report.sources.push(SourceFileInfo {
                name: companion
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("transcript.jsonl")
                    .to_string(),
                kind: "companion",
                size_bytes: sec_size,
            });
            for (index, secondary_step) in secondary_map {
                match merged.remove(&index) {
                    None => {
                        merged.insert(index, secondary_step);
                        report.companion_recovered_steps += 1;
                    }
                    Some(primary_step) => {
                        let (combined, recovered) = merge_step_values(primary_step, secondary_step);
                        if recovered {
                            report.companion_recovered_steps += 1;
                        }
                        merged.insert(index, combined);
                    }
                }
            }
        }
    }

    report.missing_step_ranges = collect_missing_ranges(&merged);
    for (&index, step) in &merged {
        if step
            .get("truncated_fields")
            .and_then(Value::as_array)
            .is_some_and(|fields| !fields.is_empty())
        {
            report.truncated_steps.push(index);
        }
    }
    Ok((merged.into_values().collect(), report))
}

fn read_steps(path: &Path) -> Result<Vec<Value>, String> {
    if is_fts_path(path) {
        return Ok(Vec::new());
    }
    read_merged_steps(path).map(|(steps, _)| steps)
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

fn try_fts_fallback_for_transcript(path: &Path) -> Option<(Vec<DisplayMessage>, usize)> {
    let root = app_root_buf_of(path)?;
    let id = conversation_id_of(path)?;
    if load_deleted_cli_ids().contains(&id) {
        return None;
    }
    let db_path = root.join(SUMMARIES_DB_FILE);
    if !db_path.is_file() {
        return None;
    }
    let (fts_messages, approx_bytes) = read_fts_messages(&db_path, &id).ok()?;
    (!fts_messages.is_empty()).then_some((fts_messages, approx_bytes))
}

/// Parse all messages of an Antigravity session (normal dual-log transcript or
/// FTS fallback path) together with a completeness/recovery report.
pub(crate) fn parse_all_messages_with_report(
    path: &Path,
) -> Result<(Vec<DisplayMessage>, StepReadReport), String> {
    if let Some((db_path, id)) = parse_fts_path(path) {
        let (messages, approx_bytes) = read_fts_messages(&db_path, &id)?;
        let report = StepReadReport {
            sources: vec![SourceFileInfo {
                name: format!("{SUMMARIES_DB_FILE} (conversations_fts)"),
                kind: "fts",
                size_bytes: approx_bytes as u64,
            }],
            used_fts_fallback: true,
            ..StepReadReport::default()
        };
        return Ok((messages, report));
    }

    let (steps, mut report) = read_merged_steps(path)?;
    let messages = step_messages(&steps);
    if !messages.is_empty() {
        return Ok((messages, report));
    }

    // Transcript JSONL existed but yielded zero messages (empty or fully corrupt):
    // attempt read-only fallback from `conversation_summaries.db` (`conversations_fts`).
    if let Some((fts_messages, approx_bytes)) = try_fts_fallback_for_transcript(path) {
        report.used_fts_fallback = true;
        report.sources.push(SourceFileInfo {
            name: format!("{SUMMARIES_DB_FILE} (conversations_fts)"),
            kind: "fts",
            size_bytes: approx_bytes as u64,
        });
        return Ok((fts_messages, report));
    }

    Ok((messages, report))
}

pub fn parse_all_messages(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    parse_all_messages_with_report(path).map(|(messages, _)| messages)
}

pub(crate) fn parse_navigation_messages(path: &Path) -> Result<Vec<NavigationMessage>, String> {
    navigation_from(parse_all_messages(path))
}

// ── Brain Markdown artifacts ──

fn artifact_priority(name: &str) -> usize {
    match name.to_ascii_lowercase().as_str() {
        "implementation_plan.md" => 0,
        "task.md" => 1,
        "walkthrough.md" => 2,
        "handoff.md" => 3,
        _ => 4,
    }
}

fn should_skip_artifact_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "scratch" | "browser_sandbox" | "node_modules" | "target"
        )
}

fn relative_slash_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            std::path::Component::Normal(part) => parts.push(part.to_str()?.to_string()),
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn walk_brain_artifacts(root: &Path, dir: &Path, depth: usize, out: &mut Vec<BrainArtifact>) {
    if depth > MAX_ARTIFACT_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let entry_path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&entry_path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(name_str) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if meta.is_dir() {
            if !should_skip_artifact_dir(&name_str) {
                walk_brain_artifacts(root, &entry_path, depth + 1, out);
            }
            continue;
        }
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_ARTIFACT_BYTES {
            continue;
        }
        let is_md = entry_path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
        if !is_md {
            continue;
        }
        let Some(rel_name) = relative_slash_path(root, &entry_path) else {
            continue;
        };
        let modified = meta.modified().ok().map(|time| {
            chrono::DateTime::<chrono::Utc>::from(time)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        });
        out.push(BrainArtifact {
            name: rel_name,
            path: entry_path,
            size_bytes: meta.len(),
            modified,
        });
    }
}

/// List non-empty Markdown artifacts (e.g. `implementation_plan.md`, `task.md`,
/// `walkthrough.md`) stored inside `brain/<id>/` for an Antigravity session.
pub(crate) fn list_brain_artifacts(path: &Path) -> Vec<BrainArtifact> {
    let Some(dir) = conversation_dir_for(path) else {
        return Vec::new();
    };
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut artifacts = Vec::new();
    walk_brain_artifacts(&dir, &dir, 0, &mut artifacts);
    artifacts.sort_by(|left, right| {
        artifact_priority(&left.name)
            .cmp(&artifact_priority(&right.name))
            .then_with(|| left.name.to_ascii_lowercase().cmp(&right.name.to_ascii_lowercase()))
    });
    artifacts
}

/// Billing streams of every finished planner step. Antigravity reports
/// `input_tokens` without cache reads and `output_tokens` with thinking
/// already included, so nothing is subtracted or added here.
pub(crate) fn transcript_usage(
    path: &Path,
) -> Result<Vec<crate::transcript_stats::TranscriptUsage>, String> {
    use crate::models::pricing::TokenCounts;

    if is_fts_path(path) {
        return Ok(Vec::new());
    }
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
    fts_recovered: bool,
}

fn transcript_info(path: &Path) -> Option<TranscriptInfo> {
    let (steps, _) = read_merged_steps(path).ok()?;
    let messages = step_messages(&steps);
    if messages.is_empty() {
        if let Some((recovered_messages, _)) = try_fts_fallback_for_transcript(path) {
            return Some(TranscriptInfo {
                first_prompt: first_user_prompt(&recovered_messages),
                message_count: text_message_count(&recovered_messages),
                created: None,
                last_step: None,
                model: None,
                fts_recovered: true,
            });
        }
    }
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
        fts_recovered: false,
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
        fts_recovered: info.fts_recovered,
        ..Default::default()
    })
}

/// Conversations that have no JSONL transcript under `brain/<id>` yet still
/// exist in `conversation_summaries.db`'s `conversations_fts` table, loaded
/// in a single batched query per app root.
fn fts_fallback_entries(skip_ids: &HashSet<String>) -> Vec<(PathBuf, PathBuf, TranscriptInfo)> {
    let mut found: HashMap<String, (PathBuf, PathBuf, u64, TranscriptInfo)> = HashMap::new();
    for root in app_roots() {
        let db_path = root.join(SUMMARIES_DB_FILE);
        if !db_path.is_file() {
            continue;
        }
        let modified = metadata_key(&db_path);
        for (id, info) in load_fts_fallback_summaries_cached(&db_path, skip_ids) {
            if found
                .get(&id)
                .is_none_or(|(_, _, existing, _)| modified > *existing)
            {
                let fts_path = fts_session_path(&db_path, &id);
                found.insert(id, (root.clone(), fts_path, modified, info));
            }
        }
    }
    found
        .into_values()
        .map(|(root, path, _, info)| (root, path, info))
        .collect()
}

pub(crate) fn load_all_sessions() -> Vec<SessionIndexEntry> {
    let files = transcript_files();
    let mut skip_ids: HashSet<String> = files
        .iter()
        .filter_map(|(_, transcript)| conversation_id_of(transcript))
        .collect();
    skip_ids.extend(load_deleted_cli_ids());

    let summaries = load_summaries();
    let mut cache = transcripts_cache().lock();
    cache.reconcile(
        1,
        files.iter().map(|(_, transcript)| transcript.clone()),
        FileSignature::of,
        |transcript| Some(transcript_info(transcript)),
    );
    let mut sessions: Vec<SessionIndexEntry> = files
        .iter()
        .filter_map(|(root, transcript)| {
            let entry = cache.entries.get(transcript.to_string_lossy().as_ref())?;
            let info = entry.value.as_ref()?;
            let summary = conversation_id_of(transcript).and_then(|id| summaries.get(&id));
            session_entry(root, transcript, info, summary)
        })
        .collect();
    drop(cache);

    for (root, fts_path, info) in fts_fallback_entries(&skip_ids) {
        let summary = conversation_id_of(&fts_path).and_then(|id| summaries.get(&id));
        if let Some(entry) = session_entry(&root, &fts_path, &info, summary) {
            sessions.push(entry);
        }
    }
    sessions
}

fn entry_project_id(entry: &SessionIndexEntry) -> &str {
    entry.cwd.as_deref().unwrap_or(NO_WORKSPACE_PROJECT)
}

/// Every conversation of every app root, billed from its transcript.
/// FTS-recovered sessions carry no token counters, so they are skipped.
pub(crate) fn usage_sessions() -> Vec<crate::transcript_stats::SessionRef> {
    load_all_sessions()
        .into_iter()
        .filter(|entry| !entry.fts_recovered && !is_fts_path(Path::new(&entry.file_path)))
        .map(|entry| crate::transcript_stats::SessionRef {
            project_id: entry_project_id(&entry).to_string(),
            session_id: entry.session_id,
            usage_paths: vec![PathBuf::from(&entry.file_path)],
            file_path: entry.file_path,
        })
        .collect()
}

pub(crate) fn usage_session_for_file(path: &Path) -> Option<crate::transcript_stats::SessionRef> {
    if is_fts_path(path) {
        return None;
    }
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
    fts_batch_cache().lock().clear();
    fts_signature_cache().lock().clear();
    crate::navigation::clear_cache();
}

/// Snapshots revalidate by mtime on the next read; a file event only needs to
/// drop the navigation index and cached facts of the touched transcripts.
pub fn invalidate_paths(paths: &[PathBuf]) {
    let mut cache = transcripts_cache().lock();
    for path in paths {
        crate::navigation::clear_cache_for_path(path);
        if let Some(companion) = sibling_transcript(path) {
            crate::state::clear_message_cache_for_path(&companion);
            if let Some(logs_dir) = path.parent() {
                cache
                    .entries
                    .retain(|cached, _| !Path::new(cached).starts_with(logs_dir));
                continue;
            }
        }
        cache
            .entries
            .retain(|cached, _| !Path::new(cached).starts_with(path));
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

/// Whole projects are not deleted: a project can mix IDE conversations (only
/// deletable in the IDE) with CLI ones, and `agy` deletion is permanent.
/// CLI conversations are deleted one by one from the session list.
pub fn delete_project(_project_id: &str) -> Result<super::claude::DeleteResult, String> {
    Err("Antigravity 不支持整个项目删除，请在会话列表中逐个或批量删除 CLI 会话".to_string())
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
        assert_eq!(private_gemini_dir(&transcript("antigravity-cli")), None);

        let profile = Path::new("/home/me/.cc-switch/agy/83b3a2d3")
            .join("antigravity-cli/brain/d87cf4ab/.system_generated/logs/transcript_full.jsonl");
        assert!(is_cli_transcript(&profile));
        assert_eq!(
            private_gemini_dir(&profile).map(|dir| dir.replace('\\', "/")).as_deref(),
            Some("/home/me/.cc-switch/agy/83b3a2d3")
        );
        assert_eq!(app_label(app_root_of(&profile).unwrap()), "CLI · cc-switch");
    }

    #[test]
    fn deleting_an_ide_conversation_is_refused() {
        let transcript = Path::new("/home/me/.gemini/antigravity")
            .join("brain/d87cf4ab/.system_generated/logs/transcript_full.jsonl");
        assert!(delete_cli_conversation(&transcript).is_err());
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

    #[test]
    fn fts_path_round_trips_and_rejects_traversal() {
        let db = Path::new("/home/me/.gemini/antigravity/conversation_summaries.db");
        let path = fts_session_path(db, "conv-123");
        assert!(is_fts_path(&path));
        assert!(!is_cli_transcript(&path));
        assert!(delete_cli_conversation(&path).is_err());
        let (parsed_db, parsed_id) = parse_fts_path(&path).unwrap();
        assert_eq!(parsed_db, db);
        assert_eq!(parsed_id, "conv-123");
        assert_eq!(conversation_id_of(&path).as_deref(), Some("conv-123"));

        // Traversal or non-summaries DB names must be rejected.
        assert!(parse_fts_path(Path::new("/home/me/other.db#conv-123")).is_none());
        assert!(parse_fts_path(Path::new(
            "/home/me/.gemini/antigravity/conversation_summaries.db#../evil"
        ))
        .is_none());
        assert!(parse_fts_path(Path::new(
            "/home/me/.gemini/antigravity/conversation_summaries.db#"
        ))
        .is_none());
    }

    #[test]
    fn merges_full_and_companion_transcripts_by_step_index() {
        let dir = std::env::temp_dir().join(format!("asv-ag-merge-{}", uuid::Uuid::new_v4()));
        let _guard = TempDirGuard(dir.clone());
        let logs = dir.join("brain/conv-1/.system_generated/logs");
        fs::create_dir_all(&logs).unwrap();

        let full = logs.join("transcript_full.jsonl");
        let compact = logs.join("transcript.jsonl");
        // Full has step 0, truncated step 1, a broken JSON line, and skips step 2 & 3 -> step 5.
        fs::write(
            &full,
            concat!(
                "{\"step_index\":0,\"type\":\"USER_INPUT\",\"content\":\"<USER_REQUEST>hello</USER_REQUEST>\"}\n",
                "{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"content\":\"short...\",\"truncated_fields\":[\"content\"]}\n",
                "{broken json line\n",
                "{\"step_index\":5,\"type\":\"PLANNER_RESPONSE\",\"content\":\"final\"}\n",
            ),
        )
        .unwrap();
        // Companion has intact step 1 content and recovers missing step 2.
        fs::write(
            &compact,
            concat!(
                "{\"step_index\":0,\"type\":\"USER_INPUT\",\"content\":\"truncated\",\"truncated_fields\":[\"content\"]}\n",
                "{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"content\":\"complete answer from companion\"}\n",
                "{\"step_index\":2,\"type\":\"USER_INPUT\",\"content\":\"follow-up\",\"truncated_fields\":[\"content\"]}\n",
            ),
        )
        .unwrap();

        let (steps, report) = read_merged_steps(&full).unwrap();
        assert!(report.used_companion);
        assert_eq!(report.companion_recovered_steps, 2);
        assert_eq!(report.malformed_lines, 1);
        assert_eq!(report.truncated_steps, vec![2]);
        assert_eq!(report.missing_step_ranges, vec![(3, 4)]);
        assert_eq!(steps.len(), 4);

        let messages = step_messages(&steps);
        assert!(matches!(
            &messages[0].content[0],
            DisplayContentBlock::Text { text } if text == "hello"
        ));
        assert!(matches!(
            &messages[1].content[0],
            DisplayContentBlock::Text { text } if text == "complete answer from companion"
        ));
        assert!(matches!(
            &messages[2].content[0],
            DisplayContentBlock::Text { text } if text == "follow-up"
        ));
        assert!(matches!(
            &messages[3].content[0],
            DisplayContentBlock::Text { text } if text == "final"
        ));
    }

    #[test]
    fn recovers_dialogue_from_conversations_fts_and_lists_brain_artifacts() {
        let dir = std::env::temp_dir().join(format!("asv-ag-fts-{}", uuid::Uuid::new_v4()));
        let _guard = TempDirGuard(dir.clone());
        let brain = dir.join("brain/conv-fts");
        let logs = brain.join(".system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        fs::create_dir_all(brain.join("scratch")).unwrap();
        fs::write(brain.join("task.md"), "# Task\n- item 1\n").unwrap();
        fs::write(brain.join("implementation_plan.md"), "# Plan\n").unwrap();
        fs::write(brain.join("notes.md"), "extra notes\n").unwrap();
        fs::write(brain.join("scratch/temp.md"), "ignored").unwrap();
        fs::write(brain.join(".system_generated/hidden.md"), "ignored").unwrap();

        let db_path = dir.join(SUMMARIES_DB_FILE);
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE conversations_fts (
                conversation_id TEXT,
                chunk_index INTEGER,
                chunk_first_step INTEGER,
                user_step_byte_offsets BLOB,
                agent_step_byte_offsets BLOB,
                user_body TEXT,
                agent_body TEXT
            )",
            [],
        )
        .unwrap();
        let user_body = "第一问\n第二问";
        let second_user_offset = "第一问\n".len();
        let agent_body = "第一答\n第二答";
        let second_agent_offset = "第一答\n".len();
        let user_offsets = format!("[[0,0],[2,{second_user_offset}]]").into_bytes();
        let agent_offsets = format!("[[1,0],[3,{second_agent_offset}]]").into_bytes();
        conn.execute(
            "INSERT INTO conversations_fts VALUES (?1, 0, 0, ?2, ?3, ?4, ?5)",
            rusqlite::params!["conv-fts", user_offsets, agent_offsets, user_body, agent_body],
        )
        .unwrap();
        drop(conn);

        let fts_path = fts_session_path(&db_path, "conv-fts");
        let (messages, report) = parse_all_messages_with_report(&fts_path).unwrap();
        assert!(report.used_fts_fallback);
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[2].role, "user");
        assert_eq!(messages[3].role, "assistant");
        assert!(matches!(
            &messages[0].content[0],
            DisplayContentBlock::Text { text } if text == "第一问"
        ));
        assert!(matches!(
            &messages[3].content[0],
            DisplayContentBlock::Text { text } if text == "第二答"
        ));

        // Corrupt/empty JSONL under the same app root automatically falls back to FTS.
        let empty_jsonl = logs.join("transcript_full.jsonl");
        fs::write(&empty_jsonl, "").unwrap();
        let (fallback_msgs, fallback_report) = parse_all_messages_with_report(&empty_jsonl).unwrap();
        assert!(fallback_report.used_fts_fallback);
        assert_eq!(fallback_msgs.len(), 4);

        let artifacts = list_brain_artifacts(&fts_path);
        let names: Vec<&str> = artifacts.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["implementation_plan.md", "task.md", "notes.md"]);
    }

    #[test]
    fn read_jsonl_steps_skips_invalid_utf8_without_truncating_later_steps() {
        let dir = std::env::temp_dir().join(format!("asv-ag-utf8-{}", uuid::Uuid::new_v4()));
        let _guard = TempDirGuard(dir.clone());
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("transcript_full.jsonl");
        let mut raw = Vec::new();
        raw.extend_from_slice(
            b"{\"step_index\":0,\"type\":\"USER_INPUT\",\"content\":\"first\"}\n",
        );
        raw.extend_from_slice(b"\xff\xfe\xfd invalid utf8 record\n");
        raw.extend_from_slice(b"{broken json\n");
        raw.extend_from_slice(
            b"{\"step_index\":1,\"type\":\"PLANNER_RESPONSE\",\"content\":\"second\"}\n",
        );
        fs::write(&file, raw).unwrap();

        let (steps, malformed, _) = read_jsonl_steps(&file).unwrap();
        assert_eq!(malformed, 2);
        assert_eq!(steps.len(), 2);
        assert_eq!(
            steps[&1].get("content").and_then(Value::as_str),
            Some("second")
        );
    }

    #[test]
    fn fts_merges_overlapping_and_split_chunks_and_skips_metadata_and_deleted_ids() {
        let dir = std::env::temp_dir().join(format!("asv-ag-batch-{}", uuid::Uuid::new_v4()));
        let _guard = TempDirGuard(dir.clone());
        fs::create_dir_all(&dir).unwrap();

        let db_path = dir.join(SUMMARIES_DB_FILE);
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "CREATE TABLE conversations_fts (
                conversation_id TEXT,
                chunk_index INTEGER,
                chunk_first_step INTEGER,
                user_step_byte_offsets BLOB,
                agent_step_byte_offsets BLOB,
                user_body TEXT,
                agent_body TEXT
            )",
            [],
        )
        .unwrap();

        // Metadata row at chunk_index = -1 must be ignored.
        conn.execute(
            "INSERT INTO conversations_fts VALUES ('conv-multi', -1, 0, NULL, NULL, '', '')",
            [],
        )
        .unwrap();
        // Chunk 0: step 0 user, step 1 agent (will overlap verbatim in chunk 1), step 2 agent part A.
        let c0_agent = "overlap answer\npart A";
        let c0_agent_off = format!("[[1,0],[2,{}]]", "overlap answer\n".len()).into_bytes();
        conn.execute(
            "INSERT INTO conversations_fts VALUES ('conv-multi', 0, 0, ?1, ?2, ?3, ?4)",
            rusqlite::params![b"[[0,0]]".to_vec(), c0_agent_off, "hello", c0_agent],
        )
        .unwrap();
        // Chunk 1: repeats step 1 verbatim (must deduplicate) and continues step 2 with part B (must join).
        let c1_agent = "overlap answer\npart B";
        let c1_agent_off = format!("[[1,0],[2,{}]]", "overlap answer\n".len()).into_bytes();
        conn.execute(
            "INSERT INTO conversations_fts VALUES ('conv-multi', 1, 1, ?1, ?2, ?3, ?4)",
            rusqlite::params![b"[]".to_vec(), c1_agent_off, "", c1_agent],
        )
        .unwrap();
        // Second conversation representing a deleted CLI session still lingering in FTS.
        conn.execute(
            "INSERT INTO conversations_fts VALUES ('conv-deleted', 0, 0, ?1, ?2, ?3, ?4)",
            rusqlite::params![b"[[0,0]]".to_vec(), b"[[1,0]]".to_vec(), "old ask", "old reply"],
        )
        .unwrap();
        drop(conn);

        let (messages, _) = read_fts_messages(&db_path, "conv-multi").unwrap();
        assert_eq!(messages.len(), 3);
        assert!(matches!(
            &messages[1].content[0],
            DisplayContentBlock::Text { text } if text == "overlap answer"
        ));
        assert!(matches!(
            &messages[2].content[0],
            DisplayContentBlock::Text { text } if text == "part A\npart B"
        ));

        // Persisted deleted CLI IDs exclude `conv-deleted` from batched FTS discovery.
        let deleted_file = dir.join(DELETED_CLI_IDS_FILE);
        let mut deleted = HashSet::new();
        deleted.insert("conv-deleted".to_string());
        save_deleted_cli_ids_to(&deleted_file, &deleted).unwrap();
        let reloaded = load_deleted_cli_ids_from(&deleted_file);
        assert!(reloaded.contains("conv-deleted"));

        let FtsBatchResult { all_ids, summaries } =
            load_fts_fallback_batch(&db_path, &reloaded).unwrap();
        assert!(all_ids.contains("conv-multi"));
        assert!(all_ids.contains("conv-deleted"));
        assert!(!summaries.contains_key("conv-deleted"));
        let multi_info = summaries
            .get("conv-multi")
            .and_then(Option::as_ref)
            .expect("conv-multi summary should be loaded in batch");
        assert_eq!(multi_info.message_count, 3);
        assert_eq!(multi_info.first_prompt.as_deref(), Some("hello"));
        assert!(multi_info.fts_recovered);
    }

    #[test]
    fn fts_sessions_are_indexed_again_only_when_their_own_rows_change() {
        let test = crate::search_index::tests::TestIndex::new();
        let db_path = test.root.join(SUMMARIES_DB_FILE);
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversations_fts (
                conversation_id TEXT, chunk_index INTEGER, chunk_first_step INTEGER,
                user_step_byte_offsets BLOB, agent_step_byte_offsets BLOB,
                user_body TEXT, agent_body TEXT
             );
             CREATE TABLE conversation_summaries (
                conversation_id TEXT, title TEXT, workspace_uris TEXT, last_modified_time TEXT
             );
             INSERT INTO conversations_fts VALUES
                ('conv-a', 0, 0, '[[0,0]]', '[[1,0]]', 'alpha ask', 'alpha reply'),
                ('conv-b', 0, 0, '[[0,0]]', '[[1,0]]', 'bravo ask', 'bravo reply');
             INSERT INTO conversation_summaries VALUES
                ('conv-a', 'A', NULL, '2026-12-01T00:00:00Z');",
        )
        .unwrap();

        let a = fts_session_path(&db_path, "conv-a");
        let b = fts_session_path(&db_path, "conv-b");
        let sync = || test.sync(crate::sources::Source::Antigravity, &[&a, &b]).stored;
        // File times can be too coarse to tell quick writes apart; these grow
        // the database so that its own signature certainly differs.
        let write = |sql: &str| {
            let before = db_signature(&db_path);
            conn.execute_batch(sql).unwrap();
            conn.execute_batch(&format!(
                "CREATE TABLE \"pad-{}\" (x); ",
                uuid::Uuid::new_v4()
            ))
            .unwrap();
            assert_ne!(db_signature(&db_path), before);
        };

        let first = FileSignature::of(&a).unwrap();
        assert_eq!(first.modified_key, 1_796_083_200_000_000_000);
        assert_eq!(FileSignature::of(&b).unwrap().modified_key, 0);
        assert!(i64::try_from(first.len).is_ok());
        assert_eq!(sync(), 2);

        // Another conversation and a metadata row.
        write(
            "INSERT INTO conversations_fts VALUES
                ('conv-c', 0, 0, '[[0,0]]', '[]', 'charlie', ''),
                ('conv-a', -1, 0, NULL, NULL, '', '');",
        );
        assert_eq!(FileSignature::of(&a), Some(first));
        assert_eq!(sync(), 0);

        // An edit of the same size.
        write("UPDATE conversations_fts SET agent_body = 'bravo REPLY' WHERE conversation_id = 'conv-b';");
        assert_eq!(FileSignature::of(&a), Some(first));
        assert_eq!(sync(), 1);

        // Growth.
        write(
            "INSERT INTO conversations_fts VALUES
                ('conv-a', 1, 2, '[[2,0]]', '[]', 'one more question', '');",
        );
        assert!(FileSignature::of(&a).unwrap().len > first.len);
        assert_eq!(sync(), 1);

        write("DELETE FROM conversations_fts WHERE conversation_id = 'conv-b';");
        assert!(FileSignature::of(&b).is_none());
    }
}
