use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;
use rayon::prelude::*;

use crate::models::message::{DisplayMessage, PaginatedMessages};
use crate::models::project::ProjectEntry;
use crate::models::session::{
    SessionIndexEntry, SessionStatus, SessionsIndex, SessionsIndexFileEntry,
};
use crate::parser::jsonl as claude_parser;
use crate::parser::path_encoder::{
    decode_project_path_validated, encode_project_path, get_claude_config_json_path,
    get_projects_dir, short_name_from_path,
};
use crate::paths::resolve_claude_project_dir;
use crate::persistence::{self, StateLock};
use crate::scan_progress::{self, Phase, ScanToken};
use crate::state::{clear_message_cache, clear_message_cache_for_path, FileSignature};

use super::common::system_time_rfc3339;

#[derive(serde::Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum DeleteLevel {
    SessionOnly,
    WithCcConfig,
    /// Level 3：清理 history.jsonl。保留后端实现，前端 UI 不暴露。
    WithHistory,
}

#[derive(serde::Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DeleteResult {
    pub sessions_deleted: usize,
    pub config_cleaned: bool,
    pub bookmarks_removed: usize,
    /// Extra clean-up steps that failed although the project was deleted.
    pub cleanup_warnings: Vec<String>,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ProjectMeta {
    alias: Option<String>,
}

// v4: persist a cheap file signature for every project. Startup stats the
// tree and only drops projects changed while the viewer was not running.
// v5: activity times come from the session files, and subagent transcripts
// are never listed as sessions.
const CACHE_VERSION: u32 = 5;

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct ClaudeCacheFile {
    version: u32,
    #[serde(default)]
    projects: Option<CachedProjects>,
    #[serde(default)]
    sessions_by_project: HashMap<String, CachedSessions>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct CachedProjects {
    entries: Vec<ProjectEntry>,
    signatures: HashMap<String, ProjectSignature>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
struct CachedSessions {
    entries: Vec<SessionIndexEntry>,
    signature: ProjectSignature,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct ProjectSignature {
    jsonl_files: BTreeMap<String, FileSignature>,
    sessions_index: Option<FileSignature>,
    project_meta: Option<FileSignature>,
}

impl ProjectSignature {
    /// Whether a session list built from `other` is still current. The
    /// project alias is not part of that list.
    fn same_sessions(&self, other: &Self) -> bool {
        self.jsonl_files == other.jsonl_files && self.sessions_index == other.sessions_index
    }

    /// Modification time of the most recently written session file.
    fn latest_session_time(&self) -> Option<String> {
        let latest = self.jsonl_files.values().map(|file| file.modified_key).max()?;
        chrono::DateTime::from_timestamp((latest / 1_000_000_000) as i64, 0)
            .map(|time| time.to_rfc3339())
    }
}

/// The caches plus what is needed to discard scans that an invalidation
/// overtook: a scan notes `revision` when it starts, and its result for a
/// project is dropped when that project was invalidated in the meantime.
#[derive(Default)]
struct CacheState {
    file: ClaudeCacheFile,
    revision: u64,
    all_changed_at: u64,
    project_changed_at: HashMap<String, u64>,
}

impl CacheState {
    /// Forget everything.
    fn reset(&mut self) {
        self.revision += 1;
        self.all_changed_at = self.revision;
        self.project_changed_at.clear();
        self.file = ClaudeCacheFile::default();
    }

    /// Reject running scans of this project and drop the project list. The
    /// project's session list stays until it is replaced or removed.
    fn mark_project_changed(&mut self, project_id: &str) {
        self.revision += 1;
        self.project_changed_at
            .insert(project_id.to_string(), self.revision);
        self.file.projects = None;
    }

    /// Drop only the project list (e.g. an alias changed).
    fn mark_project_list_changed(&mut self) {
        self.revision += 1;
        self.file.projects = None;
    }

    fn unchanged_since(&self, project_id: &str, revision: u64) -> bool {
        self.all_changed_at <= revision
            && self
                .project_changed_at
                .get(project_id)
                .is_none_or(|changed_at| *changed_at <= revision)
    }

    fn store_sessions(&mut self, project_id: &str, revision: u64, sessions: CachedSessions) {
        if self.unchanged_since(project_id, revision) {
            self.file
                .sessions_by_project
                .insert(project_id.to_string(), sessions);
        }
    }

    fn store_scan(&mut self, revision: u64, scan: ProjectScan) {
        for (project_id, sessions) in scan.rescanned {
            self.store_sessions(&project_id, revision, sessions);
        }
        // The list covers every project, so any change since makes it stale.
        // It is cheap to build again from the session lists stored above.
        if self.revision == revision {
            self.file
                .sessions_by_project
                .retain(|project_id, _| scan.signatures.contains_key(project_id));
            self.file.projects = Some(CachedProjects {
                entries: scan.projects,
                signatures: scan.signatures,
            });
        }
    }
}

fn cache_path() -> Option<PathBuf> {
    crate::app_dir::cache_file("claude-list-cache.json")
}

fn file_signature(path: &Path) -> Option<FileSignature> {
    FileSignature::of(path)
}

fn project_signature(project_dir: &Path) -> Option<ProjectSignature> {
    let mut jsonl_files = BTreeMap::new();
    for entry in fs::read_dir(project_dir).ok()?.flatten() {
        let path = entry.path();
        if !path.is_file() || path.extension().map(|ext| ext != "jsonl").unwrap_or(true) {
            continue;
        }
        // A file deleted since `read_dir` is simply not part of the project.
        if let (Some(name), Some(signature)) = (path.file_name(), file_signature(&path)) {
            jsonl_files.insert(name.to_string_lossy().into_owned(), signature);
        }
    }

    Some(ProjectSignature {
        jsonl_files,
        sessions_index: file_signature(&project_dir.join("sessions-index.json")),
        project_meta: file_signature(&project_dir.join(".project-meta.json")),
    })
}

fn collect_project_signatures(projects_dir: &Path) -> HashMap<String, ProjectSignature> {
    let Ok(entries) = fs::read_dir(projects_dir) else {
        return HashMap::new();
    };

    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let id = path.file_name()?.to_str()?.to_string();
            project_signature(&path).map(|signature| (id, signature))
        })
        .collect()
}

fn reconcile_cache_with_signatures(
    mut cache: ClaudeCacheFile,
    current: &HashMap<String, ProjectSignature>,
) -> (ClaudeCacheFile, bool) {
    let projects_changed = cache
        .projects
        .as_ref()
        .map(|projects| &projects.signatures != current)
        .unwrap_or(false);
    if projects_changed {
        cache.projects = None;
    }

    let session_count = cache.sessions_by_project.len();
    cache
        .sessions_by_project
        .retain(|project_id, cached| {
            current
                .get(project_id)
                .is_some_and(|signature| signature.same_sessions(&cached.signature))
        });
    let sessions_changed = session_count != cache.sessions_by_project.len();

    (cache, projects_changed || sessions_changed)
}

fn read_cache_from_disk() -> ClaudeCacheFile {
    let Some(cache) = cache_path()
        .and_then(|path| crate::app_dir::read_json_cache::<ClaudeCacheFile>(&path))
        .filter(|cache| cache.version == CACHE_VERSION)
    else {
        return ClaudeCacheFile::default();
    };

    let current = get_projects_dir()
        .filter(|dir| dir.exists())
        .map(|dir| collect_project_signatures(&dir))
        .unwrap_or_default();
    let (cache, changed) = reconcile_cache_with_signatures(cache, &current);
    if changed {
        write_cache(&cache);
    }
    cache
}

fn cache_state() -> &'static Mutex<CacheState> {
    static CACHE_STATE: OnceLock<Mutex<CacheState>> = OnceLock::new();
    CACHE_STATE.get_or_init(|| {
        Mutex::new(CacheState {
            file: read_cache_from_disk(),
            ..Default::default()
        })
    })
}

fn write_cache(cache: &ClaudeCacheFile) {
    if let Some(path) = cache_path() {
        let _ = crate::app_dir::write_json_cache(&path, cache);
    }
}

/// Save the current state. The snapshot is taken while holding the save
/// lock, so the last write always carries the latest state and never brings
/// back something that was invalidated during an earlier write.
fn persist_cache() {
    static SAVE_LOCK: Mutex<()> = Mutex::new(());
    let _saving = SAVE_LOCK.lock();
    let mut snapshot = cache_state().lock().file.clone();
    if snapshot.projects.is_none() && snapshot.sessions_by_project.is_empty() {
        if let Some(path) = cache_path() {
            let _ = fs::remove_file(path);
        }
        return;
    }
    snapshot.version = CACHE_VERSION;
    write_cache(&snapshot);
}

fn cached_projects() -> Option<Vec<ProjectEntry>> {
    cache_state()
        .lock()
        .file
        .projects
        .as_ref()
        .map(|projects| projects.entries.clone())
}

fn cached_sessions(project_id: &str) -> Option<Vec<SessionIndexEntry>> {
    cache_state()
        .lock()
        .file
        .sessions_by_project
        .get(project_id)
        .map(|sessions| sessions.entries.clone())
}

pub fn invalidate_cache() {
    cache_state().lock().reset();
    clear_message_cache();
    persist_cache();
}

/// Drop one project's session list (`project_id` is the encoded directory
/// name under the projects directory) and the project list, keeping every
/// *other* project's sessions: the next `get_projects` reuses them and only
/// reads the changed project.
pub fn invalidate_project(project_id: &str) {
    drop_project_sessions(project_id);
    persist_cache();
}

fn drop_project_sessions(project_id: &str) {
    let mut state = cache_state().lock();
    state.mark_project_changed(project_id);
    state.file.sessions_by_project.remove(project_id);
}

/// What a changed path means for the caches.
#[derive(Debug, PartialEq, Eq)]
enum PathChange {
    /// The projects directory itself, or a path outside it.
    Everything,
    /// The project directory or its `sessions-index.json`.
    Project(String),
    /// A session file: a `.jsonl` directly in the project directory.
    Session(String),
    /// The project's alias.
    ProjectList,
    /// Anything else, notably everything in subdirectories: subagent
    /// transcripts (`<session>/subagents/agent-*.jsonl`), tool results and
    /// `memory/` are not sessions.
    Nothing,
}

/// `roots` are the spellings of the projects directory a path may start with
/// (as configured and canonical).
fn classify_change(path: &Path, roots: &[PathBuf]) -> PathChange {
    let Some(relative) = roots.iter().find_map(|root| path.strip_prefix(root).ok()) else {
        return PathChange::Everything;
    };
    let mut names = relative.components().map(|component| match component {
        Component::Normal(name) => name.to_str(),
        _ => None,
    });
    let project_id = match names.next() {
        Some(Some(name)) => name.to_string(),
        _ => return PathChange::Everything,
    };
    match (names.next(), names.next()) {
        (None, _) => PathChange::Project(project_id),
        (Some(Some(name)), None) => {
            if name.ends_with(".jsonl") {
                PathChange::Session(project_id)
            } else if name == "sessions-index.json" {
                PathChange::Project(project_id)
            } else if name == ".project-meta.json" {
                PathChange::ProjectList
            } else {
                PathChange::Nothing
            }
        }
        _ => PathChange::Nothing,
    }
}

/// Incrementally update the cache for a set of changed paths (called by the
/// fs watcher and after a single session changed). Only session files whose
/// signature differs are read again, so appending a message to one session
/// does not re-scan the others.
pub fn invalidate_paths(changed: &[PathBuf]) {
    let Some(projects_dir) = get_projects_dir() else {
        invalidate_cache();
        return;
    };
    let mut roots = vec![projects_dir.clone()];
    roots.extend(projects_dir.canonicalize());

    let mut dropped: BTreeSet<String> = BTreeSet::new();
    let mut updated: BTreeSet<String> = BTreeSet::new();
    let mut list_changed = false;
    for path in changed {
        if path.extension().is_some_and(|ext| ext == "jsonl") {
            clear_message_cache_for_path(path);
        }
        match classify_change(path, &roots) {
            PathChange::Everything => {
                invalidate_cache();
                return;
            }
            PathChange::Project(project_id) => {
                dropped.insert(project_id);
            }
            PathChange::Session(project_id) => {
                updated.insert(project_id);
            }
            PathChange::ProjectList => list_changed = true,
            PathChange::Nothing => {}
        }
    }
    if dropped.is_empty() && updated.is_empty() && !list_changed {
        return;
    }

    if list_changed {
        cache_state().lock().mark_project_list_changed();
    }
    for project_id in &dropped {
        drop_project_sessions(project_id);
    }
    for project_id in updated.difference(&dropped) {
        update_project_sessions(project_id, &projects_dir.join(project_id));
    }
    persist_cache();
}

/// Bring an already cached session list up to date; a project that is not
/// cached is read when it is next listed.
fn update_project_sessions(project_id: &str, project_dir: &Path) {
    let (revision, cached) = {
        let mut state = cache_state().lock();
        state.mark_project_changed(project_id);
        let cached = state.file.sessions_by_project.get(project_id).cloned();
        (state.revision, cached)
    };
    let Some(cached) = cached else { return };
    match project_signature(project_dir) {
        Some(signature) => {
            let sessions = load_sessions(project_dir, signature, Some(&cached), None);
            cache_state()
                .lock()
                .store_sessions(project_id, revision, sessions);
        }
        None => drop_project_sessions(project_id),
    }
}

fn project_path_from_index(index: &SessionsIndex) -> Option<String> {
    index.original_path.clone().or_else(|| {
        index
            .entries
            .iter()
            .find_map(|entry| entry.project_path.clone())
    })
}

fn read_sessions_index(project_dir: &Path) -> Option<SessionsIndex> {
    let index_path = project_dir.join("sessions-index.json");
    fs::read_to_string(&index_path)
        .ok()
        .and_then(|content| serde_json::from_str::<SessionsIndex>(&content).ok())
}

/// 读取项目别名（`.project-meta.json`）。文件不存在或无法解析时视为无别名。
fn read_project_alias(project_dir: &Path) -> Option<String> {
    let content = fs::read_to_string(project_dir.join(".project-meta.json")).ok()?;
    serde_json::from_str::<ProjectMeta>(&content).ok()?.alias
}

/// 写入别名。
///
/// - alias 为 Some(s)：写入 / 更新 .project-meta.json 中的 alias 字段
/// - alias 为 None：删除 alias 字段；若文件其余字段为空（{}）则删除文件
///
/// 已有文件损坏时报错，不覆盖。
pub fn set_project_alias(project_id: &str, alias: Option<String>) -> Result<(), String> {
    let meta_path = resolve_claude_project_dir(project_id)?.join(".project-meta.json");
    let lock = StateLock::acquire()?;
    let mut raw: serde_json::Map<String, serde_json::Value> = persistence::read_json(&meta_path)?;

    match alias.map(|alias| alias.trim().to_string()).filter(|alias| !alias.is_empty()) {
        Some(alias) => {
            raw.insert("alias".to_string(), serde_json::Value::String(alias));
        }
        None => {
            raw.remove("alias");
        }
    }

    if !raw.is_empty() {
        lock.write_json(&meta_path, &raw)?;
    } else if meta_path.exists() {
        fs::remove_file(&meta_path).map_err(|e| format!("Failed to remove project meta: {}", e))?;
    }
    drop(lock);

    cache_state().lock().mark_project_list_changed();
    persist_cache();
    Ok(())
}

/// Result of reading the whole projects directory.
struct ProjectScan {
    projects: Vec<ProjectEntry>,
    /// Every directory's signature, including those without sessions.
    signatures: HashMap<String, ProjectSignature>,
    /// Session lists that were not cached or no longer current.
    rescanned: Vec<(String, CachedSessions)>,
}

struct ScannedProject {
    id: String,
    signature: ProjectSignature,
    project: Option<ProjectEntry>,
    rescanned: Option<CachedSessions>,
}

fn scan_project(
    project_dir: &Path,
    cached: &HashMap<String, CachedSessions>,
) -> Option<ScannedProject> {
    let id = project_dir.file_name()?.to_str()?.to_string();
    // Taken before reading: a file written meanwhile differs from it and is
    // read again next time.
    let signature = project_signature(project_dir)?;
    let previous = cached.get(&id);
    let current = previous.filter(|sessions| sessions.signature.same_sessions(&signature));
    let rescanned = match current {
        Some(_) => None,
        None => Some(load_sessions(project_dir, signature.clone(), previous, None)),
    };
    let session_count = rescanned
        .as_ref()
        .or(current)
        .map(|sessions| {
            sessions
                .entries
                .iter()
                .filter(|entry| entry.status == SessionStatus::Valid)
                .count()
        })
        .unwrap_or(0);

    let project = (session_count > 0).then(|| {
        let (display_path, path_exists) = read_sessions_index(project_dir)
            .as_ref()
            .and_then(project_path_from_index)
            .map(|path| {
                let exists = Path::new(&path).exists();
                (path, exists)
            })
            .unwrap_or_else(|| {
                let decoded = decode_project_path_validated(&id);
                (decoded.display_path, decoded.path_exists)
            });
        ProjectEntry {
            source: "claude".to_string(),
            id: id.clone(),
            short_name: short_name_from_path(&display_path),
            display_path,
            session_count,
            last_modified: signature.latest_session_time(),
            model_provider: None,
            alias: read_project_alias(project_dir),
            path_exists,
            is_virtual: false,
            worktree_of: None,
            worktree_name: None,
        }
    });
    Some(ScannedProject {
        id,
        signature,
        project,
        rescanned,
    })
}

/// Read every project, reusing the session lists in `cached` that still match
/// the files on disk. Projects are read in parallel; nothing is stored here.
fn scan_projects_from_disk(
    projects_dir: &Path,
    cached: &HashMap<String, CachedSessions>,
) -> Result<ProjectScan, String> {
    let mut scan = ProjectScan {
        projects: Vec::new(),
        signatures: HashMap::new(),
        rescanned: Vec::new(),
    };
    if !projects_dir.exists() {
        return Ok(scan);
    }

    let project_dirs: Vec<PathBuf> = fs::read_dir(projects_dir)
        .map_err(|e| format!("Failed to read projects dir: {}", e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();

    let progress = scan_progress::begin(Phase::Projects, project_dirs.len() as u64);
    let scanned: Vec<ScannedProject> = project_dirs
        .into_par_iter()
        .filter_map(|project_dir| {
            let result = scan_project(&project_dir, cached);
            scan_progress::inc(progress);
            result
        })
        .collect();
    scan_progress::finish(progress);

    for item in scanned {
        scan.projects.extend(item.project);
        if let Some(sessions) = item.rescanned {
            scan.rescanned.push((item.id.clone(), sessions));
        }
        scan.signatures.insert(item.id, item.signature);
    }
    scan.projects
        .sort_by(|a, b| b.last_modified.cmp(&a.last_modified));
    Ok(scan)
}

pub fn refresh_projects_cache() -> Result<Vec<ProjectEntry>, String> {
    let projects_dir = get_projects_dir().ok_or("Could not find Claude projects directory")?;
    let (revision, cached) = {
        let state = cache_state().lock();
        (state.revision, state.file.sessions_by_project.clone())
    };
    let scan = scan_projects_from_disk(&projects_dir, &cached)?;
    let projects = scan.projects.clone();
    cache_state().lock().store_scan(revision, scan);
    persist_cache();
    Ok(projects)
}

/// Get all Claude projects
pub fn get_projects() -> Result<Vec<ProjectEntry>, String> {
    if let Some(projects) = cached_projects() {
        return Ok(projects);
    }

    refresh_projects_cache()
}

/// 扫描并写入"全分类"会话缓存（Valid + Empty + Corrupt 都在内）。
///
/// **API 契约变化（v3）**：返回的 Vec 不再 filter，**包含所有 status**。
/// 前端按 `entry.status` 自行 filter：
/// - 主列表：filter `status === "valid"`
/// - 损坏会话横幅 / 空会话清理：filter `status !== "valid"`
///
/// 这样把过去 SessionsPage 同时打两个 RPC（getSessions + getInvalidSessions）
/// 合并成一个 RPC，IO 减半，**避免冷缓存下两个调用各自启动一次完整扫描**。
pub fn refresh_sessions_cache(encoded_name: &str) -> Result<Vec<SessionIndexEntry>, String> {
    resolve_claude_project_dir(encoded_name)?;
    // Listed paths keep the configured spelling, not the canonical one.
    let project_dir = get_projects_dir()
        .ok_or("Could not find Claude projects directory")?
        .join(encoded_name);

    let (revision, cached) = {
        let state = cache_state().lock();
        let cached = state.file.sessions_by_project.get(encoded_name).cloned();
        (state.revision, cached)
    };
    let signature = project_signature(&project_dir)
        .ok_or_else(|| format!("Project directory not found: {}", encoded_name))?;
    let progress = scan_progress::begin(Phase::Sessions, signature.jsonl_files.len() as u64);
    let sessions = load_sessions(&project_dir, signature, cached.as_ref(), Some(progress));
    scan_progress::finish(progress);

    let entries = sessions.entries.clone();
    cache_state()
        .lock()
        .store_sessions(encoded_name, revision, sessions);
    persist_cache();
    Ok(entries)
}

/// 返回项目的全部会话（Valid + Empty + Corrupt 都在内）。
/// 由前端按 `status` 字段分别渲染主列表 / 异常项 banner。
pub fn get_sessions(encoded_name: &str) -> Result<Vec<SessionIndexEntry>, String> {
    if let Some(sessions) = cached_sessions(encoded_name) {
        return Ok(sessions);
    }
    refresh_sessions_cache(encoded_name)
}

/// 返回异常项清理页用的会话（仅 Empty + Corrupt）。
///
/// 与 `get_sessions` 共享同一份全分类缓存。若缓存已存在则不再读盘，
/// 否则触发一次 `refresh_sessions_cache` 然后从结果里 filter。这是
/// `InvalidItemsPage` 每个项目独立调用的入口。
pub fn get_invalid_sessions(encoded_name: &str) -> Result<Vec<SessionIndexEntry>, String> {
    Ok(super::common::invalid_only(get_sessions(encoded_name)?))
}

/// Parse messages from a Claude JSONL file
pub fn parse_session_messages(
    path: &std::path::Path,
    page: usize,
    page_size: usize,
    from_end: bool,
) -> Result<PaginatedMessages, String> {
    claude_parser::parse_session_messages(path, page, page_size, from_end)
}

/// Load `[start, end)` slice for the windowed message view.
pub fn parse_messages_range(
    path: &std::path::Path,
    start: usize,
    end: usize,
) -> Result<crate::models::message::RangeMessages, String> {
    claude_parser::parse_messages_range(path, start, end)
}

/// Parse all messages (for search)
pub fn parse_all_messages(path: &std::path::Path) -> Result<Vec<DisplayMessage>, String> {
    claude_parser::parse_all_messages(path)
}

/// Collect all JSONL files for search
pub fn collect_all_jsonl_files() -> Vec<(String, String, PathBuf)> {
    let projects_dir = match get_projects_dir() {
        Some(d) if d.exists() => d,
        _ => return Vec::new(),
    };

    let mut files: Vec<(String, String, PathBuf)> = Vec::new();

    let project_dirs = match fs::read_dir(&projects_dir) {
        Ok(d) => d,
        Err(_) => return files,
    };

    for entry in project_dirs.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let encoded_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => name.to_string(),
            None => continue,
        };

        // Prefer originalPath from sessions-index.json (same as get_projects)
        let index_path = path.join("sessions-index.json");
        let display_path = fs::read_to_string(&index_path)
            .ok()
            .and_then(|c| serde_json::from_str::<SessionsIndex>(&c).ok())
            .and_then(|idx| {
                idx.original_path
                    .or_else(|| idx.entries.iter().find_map(|e| e.project_path.clone()))
            })
            .unwrap_or_else(|| decode_project_path_validated(&encoded_name).display_path);
        let project_name = short_name_from_path(&display_path);

        if let Ok(dir_files) = fs::read_dir(&path) {
            for file_entry in dir_files.flatten() {
                let file_path = file_entry.path();
                if file_path.extension().map(|e| e == "jsonl").unwrap_or(false) {
                    files.push((encoded_name.clone(), project_name.clone(), file_path));
                }
            }
        }
    }

    files
}

// ── internal helpers ──

/// 读取项目目录下的会话，返回全分类（Valid + Empty + Corrupt）列表，
/// 调用方按 entry.status 自己 filter。只看顶层 `.jsonl`。
///
/// 文件签名与 `cached` 一致的条目直接复用，其余用 rayon 并行扫描。
/// sessions-index.json 变化时全部重读，因为它的内容已并入条目。
fn load_sessions(
    project_dir: &Path,
    signature: ProjectSignature,
    cached: Option<&CachedSessions>,
    progress: Option<ScanToken>,
) -> CachedSessions {
    let step = || {
        if let Some(token) = progress {
            scan_progress::inc(token);
        }
    };
    let cached =
        cached.filter(|sessions| sessions.signature.sessions_index == signature.sessions_index);
    let known: HashMap<&str, &SessionIndexEntry> = cached
        .into_iter()
        .flat_map(|sessions| sessions.entries.iter())
        .map(|entry| (entry.session_id.as_str(), entry))
        .collect();

    let mut entries: Vec<SessionIndexEntry> = Vec::with_capacity(signature.jsonl_files.len());
    let mut changed: Vec<PathBuf> = Vec::new();
    for (name, file) in &signature.jsonl_files {
        let unchanged =
            cached.is_some_and(|sessions| sessions.signature.jsonl_files.get(name) == Some(file));
        let reusable = name
            .strip_suffix(".jsonl")
            .filter(|_| unchanged)
            .and_then(|session_id| known.get(session_id));
        match reusable {
            Some(entry) => {
                entries.push((*entry).clone());
                step();
            }
            None => changed.push(project_dir.join(name)),
        }
    }

    let mut scanned: Vec<SessionIndexEntry> = changed
        .into_par_iter()
        .filter_map(|path| {
            let entry = scan_single_session_file(path);
            step();
            entry
        })
        .collect();
    // index 元数据补充（可选，失败时静默跳过）
    enrich_with_index(project_dir, &mut scanned);
    entries.append(&mut scanned);
    entries.sort_by(|a, b| b.modified.cmp(&a.modified));
    CachedSessions { entries, signature }
}

/// 扫描单个文件，返回带 status 的 entry；不是合法 .jsonl 或无法读取返回 None。
fn scan_single_session_file(path: PathBuf) -> Option<SessionIndexEntry> {
    if !path.is_file() {
        return None;
    }
    let ext = path.extension()?;
    if ext != "jsonl" {
        return None;
    }
    let session_id = path.file_stem().and_then(|s| s.to_str())?.to_string();
    if session_id.is_empty() {
        return None;
    }

    let file_meta = fs::metadata(&path).ok();
    let file_size = file_meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let modified = file_meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .map(system_time_rfc3339);
    let created = file_meta
        .as_ref()
        .and_then(|m| m.created().ok())
        .map(system_time_rfc3339);

    if file_size == 0 {
        // 0 字节文件直接归 Empty，不用打开
        return Some(SessionIndexEntry {
            source: "claude".to_string(),
            session_id,
            file_path: path.to_string_lossy().to_string(),
            first_prompt: None,
            thread_name: None,
            message_count: 0,
            created,
            modified,
            git_branch: None,
            project_path: None,
            is_sidechain: Some(false),
            cwd: None,
            model_provider: None,
            cli_version: None,
            alias: None,
            tags: None,
            status: SessionStatus::Empty,
            ..Default::default()
        });
    }

    let scan = claude_parser::scan_session_file_once(&path)?;
    let status = if !scan.has_messages {
        SessionStatus::Empty
    } else if scan.is_corrupt {
        SessionStatus::Corrupt
    } else {
        SessionStatus::Valid
    };

    Some(SessionIndexEntry {
        source: "claude".to_string(),
        session_id,
        file_path: path.to_string_lossy().to_string(),
        first_prompt: scan.first_prompt,
        thread_name: None,
        message_count: scan.message_count,
        created,
        modified,
        git_branch: scan.git_branch,
        project_path: scan.project_path,
        is_sidechain: Some(false),
        cwd: None,
        model_provider: None,
        cli_version: None,
        alias: scan.custom_title,
        tags: None,
        status,
        ..Default::default()
    })
}

/// Step 2：用 sessions-index.json 的元数据补充 valid_sessions。
/// 若 index 不存在或解析失败，直接返回，不影响 valid_sessions。
fn enrich_with_index(project_dir: &Path, sessions: &mut [SessionIndexEntry]) {
    if sessions.is_empty() {
        return;
    }
    let index_path = project_dir.join("sessions-index.json");
    let content = match fs::read_to_string(&index_path) {
        Ok(c) => c,
        Err(_) => return,
    };
    let index: SessionsIndex = match serde_json::from_str(&content) {
        Ok(i) => i,
        Err(_) => return,
    };

    let original_path = index.original_path.clone();

    // 构建 index_map: session_id -> IndexEntry
    let index_map: std::collections::HashMap<&str, &SessionsIndexFileEntry> = index
        .entries
        .iter()
        .map(|e| (e.session_id.as_str(), e))
        .collect();

    for session in sessions.iter_mut() {
        if let Some(idx_entry) = index_map.get(session.session_id.as_str()) {
            // 创建时间以 index 为准；修改时间取文件与 index 中较新的
            // （index 常常停在旧时间）
            if let Some(ref created) = idx_entry.created {
                session.created = Some(created.clone());
            }
            session.modified =
                newer_time(session.modified.take(), idx_entry.modified.as_deref());
            // 补充 git_branch（Step 1 未提取到时）
            if session.git_branch.is_none() {
                session.git_branch = idx_entry.git_branch.clone();
            }
            // 补充 is_sidechain
            if session.is_sidechain.is_none() {
                session.is_sidechain = idx_entry.is_sidechain;
            }
            // idx_entry.project_path 优先
            if session.project_path.is_none() {
                session.project_path = idx_entry.project_path.clone();
            }
        }
        // original_path 作为最终兜底（index 中没有该 session 或 idx_entry.project_path 为空时）
        if session.project_path.is_none() {
            session.project_path = original_path.clone();
        }
    }
}

/// The later of a file time and an index time, in the file times' format
/// (UTC, whole seconds) so lists sort by plain string comparison.
fn newer_time(file: Option<String>, index: Option<&str>) -> Option<String> {
    let seconds = |value: &str| {
        chrono::DateTime::parse_from_rfc3339(value)
            .ok()
            .map(|time| time.timestamp())
    };
    let Some(index_time) = index.and_then(seconds) else {
        return file;
    };
    if file
        .as_deref()
        .and_then(seconds)
        .is_some_and(|file_time| file_time >= index_time)
    {
        return file;
    }
    chrono::DateTime::from_timestamp(index_time, 0)
        .map(|time| time.to_rfc3339())
        .or(file)
}

/// 把整个项目目录（会话、子代理、工具结果、memory/、索引）作为一条记录
/// 移入回收站，并根据 level 执行额外清理。
pub fn delete_project(project_id: &str, level: DeleteLevel) -> Result<DeleteResult, String> {
    let canonical_dir = resolve_claude_project_dir(project_id)?;
    // The directory must carry exactly this name: a link to a sibling, or
    // `name.` on Windows, resolves to a project that was not asked for.
    if canonical_dir.file_name().and_then(|name| name.to_str()) != Some(project_id) {
        return Err(format!("Invalid project id: {}", project_id));
    }
    let project_dir = get_projects_dir()
        .ok_or_else(|| "Cannot find Claude projects directory".to_string())?
        .join(project_id);

    // 移动前读取：索引与会话都在目录内
    let signature = project_signature(&project_dir)
        .ok_or_else(|| format!("Project directory not found: {}", project_id))?;
    let cached = cache_state()
        .lock()
        .file
        .sessions_by_project
        .get(project_id)
        .cloned();
    let sessions = load_sessions(&project_dir, signature, cached.as_ref(), None).entries;
    let sessions_deleted = sessions
        .iter()
        .filter(|session| session.status == SessionStatus::Valid)
        .count();
    let project_path = project_real_path(&project_dir, project_id, &sessions);

    let moved = crate::recyclebin::move_claude_project_to_recyclebin(
        &project_dir,
        project_id,
        Some(short_name_from_path(&project_path)),
    );
    // Also after a failure: part of a cross-volume move may have been undone.
    invalidate_cache();
    moved?;

    let mut config_cleaned = false;
    let mut bookmarks_removed = 0;
    let mut cleanup_warnings = Vec::new();
    if level == DeleteLevel::WithCcConfig || level == DeleteLevel::WithHistory {
        // The project is in the recycle bin by now, so a failed extra step is
        // reported in the result instead of as a failed deletion.
        // Level 2a：清理 ~/.claude.json
        if let Some(config_path) = get_claude_config_json_path() {
            // Several projects can be deleted at once; the lock keeps their
            // rewrites of the same file from overwriting each other.
            let cleaned = StateLock::acquire()
                .and_then(|_lock| clean_claude_config(&config_path, &project_path));
            match cleaned {
                Ok(cleaned) => config_cleaned = cleaned,
                Err(error) => cleanup_warnings.push(format!("清理 Claude 配置失败：{error}")),
            }
        }
        // Level 2b：清理书签
        match crate::bookmarks::remove_project_bookmarks("claude", project_id) {
            Ok(removed) => bookmarks_removed = removed,
            Err(error) => cleanup_warnings.push(format!("清理收藏失败：{error}")),
        }
    }
    // Level 3 (WithHistory) 的 history.jsonl 清理逻辑预留此处，本次不实现具体功能。

    Ok(DeleteResult {
        sessions_deleted,
        config_cleaned,
        bookmarks_removed,
        cleanup_warnings,
    })
}

/// The directory a project belongs to: from the index, else a session's
/// working directory that encodes to this project, else the decoded name.
fn project_real_path(
    project_dir: &Path,
    project_id: &str,
    sessions: &[SessionIndexEntry],
) -> String {
    read_sessions_index(project_dir)
        .as_ref()
        .and_then(project_path_from_index)
        .or_else(|| {
            sessions
                .iter()
                .filter_map(|session| session.project_path.as_deref())
                .find(|path| encode_project_path(path) == project_id)
                .map(str::to_string)
        })
        .unwrap_or_else(|| decode_project_path_validated(project_id).display_path)
}

/// Whether two spellings name the same project directory. Claude Code keys
/// Windows projects as `C:/a/b`, while sessions record `C:\a\b`.
fn same_project_path(a: &str, b: &str) -> bool {
    fn is_windows(path: &str) -> bool {
        path.starts_with(r"\\") || path.as_bytes().get(1) == Some(&b':')
    }
    if !(is_windows(a) && is_windows(b)) {
        return a == b;
    }
    let normalize = |path: &str| {
        path.replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    };
    normalize(a) == normalize(b)
}

/// 从 Claude Code 的全局配置中删除 projects[real_path]，返回是否删除。
/// 配置在读取后被 Claude Code 改写时重新读取再试，不覆盖它的修改。
fn clean_claude_config(config_path: &Path, real_path: &str) -> Result<bool, String> {
    const ATTEMPTS: usize = 3;
    if real_path.is_empty() {
        return Ok(false);
    }
    let mut last_error = String::new();
    for _ in 0..ATTEMPTS {
        let bytes = match fs::read(config_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(format!("读取 {} 失败：{error}", config_path.display())),
        };
        let mut json: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|error| format!("解析 {} 失败：{error}", config_path.display()))?;
        let Some(projects) = json.get_mut("projects").and_then(|p| p.as_object_mut()) else {
            return Ok(false);
        };
        let before = projects.len();
        projects.retain(|path, _| !same_project_path(path, real_path));
        if projects.len() == before {
            return Ok(false);
        }
        let new = serde_json::to_vec_pretty(&json).map_err(|error| error.to_string())?;
        match persistence::replace_file_preserving(config_path, &bytes, &new) {
            Ok(()) => return Ok(true),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

/// 扫描所有项目目录，将孤儿 UUID 子目录批量移入回收站。
/// 返回成功移入的数量。
pub fn cleanup_all_orphan_dirs() -> Result<usize, String> {
    let projects_dir =
        get_projects_dir().ok_or_else(|| "Cannot find Claude projects directory".to_string())?;
    if !projects_dir.exists() {
        return Ok(0);
    }

    let project_dirs: Vec<PathBuf> = fs::read_dir(&projects_dir)
        .map_err(|e| format!("Failed to read projects dir: {}", e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();

    let mut moved = 0usize;

    for project_dir in project_dirs {
        let project_id = match project_dir.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };

        // 收集本项目中已有的 valid session ID
        let valid_ids: std::collections::HashSet<String> = match fs::read_dir(&project_dir) {
            Ok(entries) => entries
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if p.is_file() && p.extension().map(|ext| ext == "jsonl").unwrap_or(false) {
                        p.file_stem()
                            .and_then(|s| s.to_str())
                            .map(|s| s.to_string())
                    } else {
                        None
                    }
                })
                .collect(),
            Err(_) => continue,
        };

        // 查找孤儿 UUID 子目录
        if let Ok(entries) = fs::read_dir(&project_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let dir_name = match path.file_name().and_then(|n| n.to_str()) {
                    Some(n) => n.to_string(),
                    None => continue,
                };
                // UUID 格式：36 字符，含 4 个连字符；跳过最近 5 分钟内修改的（可能是 CC subagent 正在使用）
                let recently_modified = fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .and_then(|t| {
                        std::time::SystemTime::now()
                            .duration_since(t)
                            .map_err(|e| std::io::Error::other(e.to_string()))
                    })
                    .map(|d| d.as_secs() < 300)
                    .unwrap_or(true);
                if dir_name.len() == 36
                    && dir_name.chars().filter(|&c| c == '-').count() == 4
                    && !valid_ids.contains(&dir_name)
                    && !recently_modified
                {
                    match crate::recyclebin::move_to_recyclebin(
                        &path,
                        "orphanDir",
                        "OrphanDir",
                        "claude",
                        &project_id,
                        None,
                        None,
                    ) {
                        Ok(_) => moved += 1,
                        Err(e) => eprintln!("[cleanup_orphan] Failed to move {:?}: {}", path, e),
                    }
                }
            }
        }
    }

    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("asv-claude-projects-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        /// Write `relative` with a fixed modification time.
        fn write(&self, relative: &str, content: &str, modified: i64) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            filetime::set_file_mtime(&path, filetime::FileTime::from_unix_time(modified, 0))
                .unwrap();
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const MESSAGE: &str =
        r#"{"type":"user","sessionId":"s","message":{"role":"user","content":"hi"}}"#;

    fn time(seconds: i64) -> String {
        chrono::DateTime::from_timestamp(seconds, 0)
            .unwrap()
            .to_rfc3339()
    }

    #[test]
    fn project_ids_that_reach_other_directories_are_rejected() {
        for id in ["", ".", "..", "./", "x/..", "../x", "a/b"] {
            assert!(delete_project(id, DeleteLevel::SessionOnly).is_err(), "{id:?}");
            assert!(set_project_alias(id, Some("a".into())).is_err(), "{id:?}");
            assert!(refresh_sessions_cache(id).is_err(), "{id:?}");
        }
    }

    #[test]
    fn scan_keeps_session_lists_and_ignores_subagents() {
        let dir = TestDir::new();
        dir.write("p/a.jsonl", MESSAGE, 1_700_000_000);
        dir.write("p/b.jsonl", MESSAGE, 1_700_000_500);
        dir.write("p/a/subagents/agent-1.jsonl", MESSAGE, 1_800_000_000);
        dir.write("memory-only/memory/MEMORY.md", "note", 1_700_000_000);

        let scan = scan_projects_from_disk(&dir.0, &HashMap::new()).unwrap();
        assert_eq!(scan.projects.len(), 1);
        assert_eq!(scan.projects[0].session_count, 2);
        // The newest session's file time, not the directory's or a subagent's.
        assert_eq!(scan.projects[0].last_modified, Some(time(1_700_000_500)));
        assert!(scan.signatures.contains_key("memory-only"));

        let mut state = CacheState::default();
        state.store_scan(0, scan);
        let sessions = &state.file.sessions_by_project["p"];
        let ids: Vec<&str> = sessions
            .entries
            .iter()
            .map(|entry| entry.session_id.as_str())
            .collect();
        assert_eq!(ids, ["b", "a"]);

        // Nothing changed: every list is reused.
        let again = scan_projects_from_disk(&dir.0, &state.file.sessions_by_project).unwrap();
        assert!(again.rescanned.is_empty());
        assert_eq!(again.projects[0].session_count, 2);

        // One changed file is picked up, the deleted one disappears.
        dir.write("p/c.jsonl", MESSAGE, 1_700_000_900);
        fs::remove_file(dir.0.join("p/a.jsonl")).unwrap();
        let changed = scan_projects_from_disk(&dir.0, &state.file.sessions_by_project).unwrap();
        let (_, sessions) = &changed.rescanned[0];
        let ids: Vec<&str> = sessions
            .entries
            .iter()
            .map(|entry| entry.session_id.as_str())
            .collect();
        assert_eq!(ids, ["c", "b"]);
    }

    #[test]
    fn session_time_is_the_newer_of_file_and_index() {
        let dir = TestDir::new();
        dir.write("p/stale.jsonl", MESSAGE, 1_700_000_000);
        dir.write("p/ahead.jsonl", MESSAGE, 1_700_000_000);
        let index = serde_json::json!({ "version": 1, "entries": [
            { "sessionId": "stale", "modified": "2020-01-01T00:00:00.000Z" },
            { "sessionId": "ahead", "modified": "2025-01-01T08:00:00.000+08:00" },
        ]});
        dir.write("p/sessions-index.json", &index.to_string(), 1_700_000_000);

        let project = dir.0.join("p");
        let signature = project_signature(&project).unwrap();
        let entries = load_sessions(&project, signature, None, None).entries;
        assert_eq!(entries[0].session_id, "ahead");
        assert_eq!(entries[0].modified.as_deref(), Some("2025-01-01T00:00:00+00:00"));
        assert_eq!(entries[1].modified, Some(time(1_700_000_000)));
    }

    #[test]
    fn only_files_directly_in_a_project_change_its_sessions() {
        let root = PathBuf::from("projects");
        let roots = [root.clone()];
        let classify = |relative: &str| classify_change(&root.join(relative), &roots);
        assert_eq!(classify("p/a.jsonl"), PathChange::Session("p".into()));
        assert_eq!(classify("p/a/subagents/agent-1.jsonl"), PathChange::Nothing);
        assert_eq!(classify("p/memory/notes.jsonl"), PathChange::Nothing);
        assert_eq!(classify("p/a/tool-results/x.json"), PathChange::Nothing);
        assert_eq!(classify("p/sessions-index.json"), PathChange::Project("p".into()));
        assert_eq!(classify("p"), PathChange::Project("p".into()));
        assert_eq!(classify("p/.project-meta.json"), PathChange::ProjectList);
        assert_eq!(classify_change(&root, &roots), PathChange::Everything);
        assert_eq!(
            classify_change(Path::new("elsewhere/p/a.jsonl"), &roots),
            PathChange::Everything
        );
    }

    #[test]
    fn a_scan_overtaken_by_an_invalidation_is_not_stored() {
        let scan = || ProjectScan {
            projects: Vec::new(),
            signatures: HashMap::from([("p".into(), signature(1)), ("q".into(), signature(1))]),
            rescanned: vec![
                ("p".into(), CachedSessions::default()),
                ("q".into(), CachedSessions::default()),
            ],
        };
        let mut state = CacheState::default();
        let started = state.revision;
        state.mark_project_changed("p");
        state.store_scan(started, scan());
        assert!(!state.file.sessions_by_project.contains_key("p"));
        assert!(state.file.sessions_by_project.contains_key("q"));
        assert!(state.file.projects.is_none());

        let started = state.revision;
        state.reset();
        state.store_scan(started, scan());
        assert!(state.file.sessions_by_project.is_empty());

        state.store_scan(state.revision, scan());
        assert_eq!(state.file.sessions_by_project.len(), 2);
        assert!(state.file.projects.is_some());
    }

    #[test]
    fn config_cleanup_removes_only_the_matching_project() {
        let dir = TestDir::new();
        let config = serde_json::json!({
            "projects": { "C:/work/app": {}, "C:/work/app2": {}, "/work/app": {} },
            "userID": "u",
        });
        let path = dir.write("config.json", &config.to_string(), 1_700_000_000);

        assert!(clean_claude_config(&path, r"C:\work\app").unwrap());
        assert!(!clean_claude_config(&path, r"C:\work\app").unwrap());
        assert!(!clean_claude_config(&dir.0.join("missing.json"), "/work/app").unwrap());
        let left: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            left,
            serde_json::json!({
                "projects": { "C:/work/app2": {}, "/work/app": {} },
                "userID": "u",
            })
        );
    }

    fn signature(modified_key: u64) -> ProjectSignature {
        ProjectSignature {
            jsonl_files: BTreeMap::from([(
                "session.jsonl".to_string(),
                FileSignature {
                    modified_key,
                    len: 128,
                },
            )]),
            sessions_index: None,
            project_meta: None,
        }
    }

    #[test]
    fn startup_reconcile_only_drops_changed_project_sessions() {
        let alpha = signature(1);
        let beta = signature(2);
        let cache = ClaudeCacheFile {
            version: CACHE_VERSION,
            projects: Some(CachedProjects {
                entries: Vec::new(),
                signatures: HashMap::from([
                    ("alpha".to_string(), alpha.clone()),
                    ("beta".to_string(), beta.clone()),
                ]),
            }),
            sessions_by_project: HashMap::from([
                (
                    "alpha".to_string(),
                    CachedSessions {
                        entries: Vec::new(),
                        signature: alpha.clone(),
                    },
                ),
                (
                    "beta".to_string(),
                    CachedSessions {
                        entries: Vec::new(),
                        signature: beta,
                    },
                ),
            ]),
        };
        let current = HashMap::from([
            ("alpha".to_string(), alpha),
            ("beta".to_string(), signature(3)),
            ("new-project".to_string(), signature(4)),
        ]);

        let (cache, changed) = reconcile_cache_with_signatures(cache, &current);

        assert!(changed);
        assert!(cache.projects.is_none());
        assert!(cache.sessions_by_project.contains_key("alpha"));
        assert!(!cache.sessions_by_project.contains_key("beta"));
    }
}
