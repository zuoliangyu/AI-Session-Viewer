use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::app_dir::{get_recyclebin_items_dir, get_recyclebin_manifest_path};
use crate::metadata::{metadata_path, MetadataFile, SessionMeta};
use crate::persistence::{read_json, StateLock};
use crate::usage_ledger;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecycledItem {
    pub id: String,
    pub item_type: String,
    pub reason: String,
    pub source: String,
    pub project_id: String,
    pub session_title: Option<String>,
    pub project_name: Option<String>,
    pub original_path: String,
    pub stored_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_original_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_stored_name: Option<String>,
    /// Grouped entries (a whole project whose sessions don't share one
    /// directory, e.g. OMP / Grok) store every path under `stored_name/`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<RecycledMember>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    session_metadata: HashMap<String, SessionMeta>,
    pub moved_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecycledMember {
    pub original_path: String,
    /// Path relative to the group's directory inside `items/`.
    pub stored_name: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecyclebinManifest {
    pub version: u32,
    pub items: Vec<RecycledItem>,
}

impl Default for RecyclebinManifest {
    fn default() -> Self {
        RecyclebinManifest {
            version: 1,
            items: vec![],
        }
    }
}

fn generate_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{:x}", ts)
}

fn manifest_path() -> Result<PathBuf, String> {
    get_recyclebin_manifest_path().ok_or_else(|| "Cannot determine recyclebin path".to_string())
}

fn load_manifest() -> Result<RecyclebinManifest, String> {
    read_json(&manifest_path()?)
}

fn save_manifest(lock: &StateLock, manifest: &RecyclebinManifest) -> Result<(), String> {
    lock.write_json(&manifest_path()?, manifest)
}

fn record_item(
    lock: &StateLock,
    manifest: RecyclebinManifest,
    item: RecycledItem,
    ids: &[String],
) -> Result<(), String> {
    record_item_at(lock, &manifest_path()?, manifest, item, ids)
}

// Save the snapshot before removing active metadata. If cleanup fails, the
// live copy is redundant but the recorded item remains recoverable.
fn record_item_at(
    lock: &StateLock,
    manifest_path: &Path,
    mut manifest: RecyclebinManifest,
    mut item: RecycledItem,
    ids: &[String],
) -> Result<(), String> {
    let mut cleanup = None;
    if !ids.is_empty() {
        let path = metadata_path(&item.source, &item.project_id)
            .ok_or("Cannot resolve metadata path")?;
        let mut meta: MetadataFile = read_json(&path)?;
        item.session_metadata = meta.take_sessions(ids);
        if !item.session_metadata.is_empty() {
            cleanup = Some((path, meta));
        }
    }
    manifest.items.push(item);
    lock.write_json(manifest_path, &manifest)?;
    if let Some((path, meta)) = cleanup {
        if let Err(error) = lock.write_json(&path, &meta) {
            eprintln!("[recyclebin] Failed to clean active metadata: {error}");
        }
    }
    Ok(())
}

/// 移动文件或目录到回收站 items/ 目录，追加 manifest，返回生成的 id。
pub fn move_to_recyclebin(
    original_path: &std::path::Path,
    item_type: &str,
    reason: &str,
    source: &str,
    project_id: &str,
    session_id: Option<&str>,
    project_name: Option<String>,
) -> Result<String, String> {
    let affected = [original_path.to_path_buf()];
    usage_ledger::before_delete(source, &affected);
    let lock = crate::persistence::StateLock::acquire()?;
    let manifest = load_manifest()?;
    let items_dir = get_recyclebin_items_dir()
        .ok_or_else(|| "Cannot determine recyclebin items path".to_string())?;
    fs::create_dir_all(&items_dir)
        .map_err(|e| format!("Failed to create recyclebin items dir: {}", e))?;

    let id = generate_id();

    // 计算 stored_name：目录用 id/，文件用 id.ext
    let stored_name = if original_path.is_dir() {
        id.clone()
    } else {
        match original_path.extension().and_then(|e| e.to_str()) {
            Some(ext) => format!("{}.{}", id, ext),
            None => id.clone(),
        }
    };

    let target: PathBuf = items_dir.join(&stored_name);

    // 目标已存在则报错（理论上 id 纳秒级不会重复）
    if target.exists() {
        return Err(format!("Target already exists: {:?}", target));
    }

    move_path(original_path, &target)
        .map_err(|e| format!("Failed to move to recyclebin: {}", e))?;

    let item = RecycledItem {
        id: id.clone(),
        item_type: item_type.to_string(),
        reason: reason.to_string(),
        source: source.to_string(),
        project_id: project_id.to_string(),
        session_title: None,
        session_metadata: HashMap::new(),
        project_name,
        original_path: original_path.to_string_lossy().to_string(),
        stored_name,
        companion_original_path: None,
        companion_stored_name: None,
        members: Vec::new(),
        moved_at: chrono::Utc::now().to_rfc3339(),
    };

    let id_for_meta = session_id.map(str::to_owned);
    record_item(&lock, manifest, item, id_for_meta.as_slice())
        .map_err(|error| undo_unrecorded_move(&target, original_path, error))?;

    drop(lock);
    usage_ledger::after_delete(source, &affected);
    Ok(id)
}

/// Put a path back after its manifest entry could not be written.
fn undo_unrecorded_move(target: &Path, original_path: &Path, error: String) -> String {
    match move_path_no_replace(target, original_path) {
        Ok(()) => format!("Failed to record recyclebin item: {error}"),
        Err(rollback_error) => format!(
            "Failed to record recyclebin item: {error}; failed to restore original path: {rollback_error}; file remains at {target:?}"
        ),
    }
}

/// Session tags of a Claude project, kept inside the project directory.
const CLAUDE_SESSION_META: &str = ".session-viewer-meta.json";

/// Files of a Claude project that give way to an existing copy when a
/// recycled project is merged back: the index and the project alias are
/// superseded by the newer ones, and the session metadata is merged from the
/// record's snapshot.
const SUPERSEDED_ON_MERGE: [&str; 3] =
    ["sessions-index.json", ".project-meta.json", CLAUDE_SESSION_META];

/// Move a whole Claude project directory (sessions, subagents, tool results,
/// `memory/`, index) into one recycle-bin entry. Either everything moves and
/// is recorded, or the directory stays where it was.
pub(crate) fn move_claude_project_to_recyclebin(
    project_dir: &Path,
    project_id: &str,
    project_name: Option<String>,
) -> Result<String, String> {
    let affected = [project_dir.to_path_buf()];
    usage_ledger::before_delete("claude", &affected);
    let lock = StateLock::acquire()?;
    let items_dir = get_recyclebin_items_dir()
        .ok_or_else(|| "Cannot determine recyclebin items path".to_string())?;
    let id = recycle_project_dir(
        &lock,
        &manifest_path()?,
        &items_dir,
        project_dir,
        project_id,
        project_name,
    )?;
    drop(lock);
    usage_ledger::after_delete("claude", &affected);
    Ok(id)
}

fn recycle_project_dir(
    lock: &StateLock,
    manifest_path: &Path,
    items_dir: &Path,
    project_dir: &Path,
    project_id: &str,
    project_name: Option<String>,
) -> Result<String, String> {
    let manifest: RecyclebinManifest = read_json(manifest_path)?;
    fs::create_dir_all(items_dir)
        .map_err(|e| format!("Failed to create recyclebin items dir: {e}"))?;
    let id = generate_id();
    let target = items_dir.join(&id);
    if target.exists() {
        return Err(format!("Target already exists: {target:?}"));
    }

    // The file travels with the directory; the snapshot is only needed when
    // the project is later merged into a new directory of the same name.
    let session_metadata = read_json::<MetadataFile>(&project_dir.join(CLAUDE_SESSION_META))
        .map(|meta| meta.sessions)
        .unwrap_or_else(|error| {
            eprintln!("[recyclebin] Session metadata not recorded: {error}");
            HashMap::new()
        });

    move_path(project_dir, &target)
        .map_err(|e| format!("Failed to move to recyclebin: {e}"))?;

    let item = RecycledItem {
        id: id.clone(),
        item_type: "project".to_string(),
        reason: "ManualDelete".to_string(),
        source: "claude".to_string(),
        project_id: project_id.to_string(),
        session_title: None,
        project_name,
        original_path: project_dir.to_string_lossy().to_string(),
        stored_name: id.clone(),
        companion_original_path: None,
        companion_stored_name: None,
        members: Vec::new(),
        session_metadata,
        moved_at: chrono::Utc::now().to_rfc3339(),
    };
    record_item_at(lock, manifest_path, manifest, item, &[])
        .map_err(|error| undo_unrecorded_move(&target, project_dir, error))?;
    Ok(id)
}

/// Recycle an already-validated session so desktop and web deletes behave the
/// same. Claude/Codex sessions are one JSONL file; Grok keeps a session in a
/// directory, and OMP pairs the JSONL with an artifact directory. Antigravity
/// CLI conversations are deleted through `agy` instead (not recoverable).
pub fn recycle_session(
    source: &str,
    session_path: &std::path::Path,
    project_id: &str,
    session_id: Option<&str>,
) -> Result<(), String> {
    match source {
        "antigravity" => {
            // Permanent: `agy` owns the binary store, so it deletes the
            // conversation itself and nothing goes to the recycle bin.
            let affected = [session_path.to_path_buf()];
            usage_ledger::before_delete(source, &affected);
            crate::provider::antigravity::delete_cli_conversation(session_path)?;
            usage_ledger::after_delete(source, &affected);
            crate::search_index::purge_soon();
        }
        "omp" => {
            move_omp_session_to_recyclebin(session_path, project_id, session_id, None)?;
        }
        "grok" => {
            let session_dir = session_path
                .parent()
                .ok_or_else(|| "Invalid Grok session path".to_string())?;
            move_to_recyclebin(
                session_dir,
                "session",
                "ManualDelete",
                source,
                project_id,
                session_id,
                None,
            )?;
        }
        _ => {
            // Another form of the same session (compressed, archived, …) is
            // hidden while this one exists and would show up after it is gone.
            let copies = session_copies(source, session_path);
            if copies.len() > 1 {
                let ids: Vec<String> = session_id.map(str::to_owned).into_iter().collect();
                let label = session_path.to_string_lossy().into_owned();
                move_group(&copies, "session", label, source, project_id, &ids, None)?;
                return Ok(());
            }
            move_to_recyclebin(
                session_path,
                "session",
                "ManualDelete",
                source,
                project_id,
                session_id,
                None,
            )?;
        }
    }
    Ok(())
}

/// Every file that holds the session at `path`, `path` included.
pub(crate) fn session_copies(source: &str, path: &Path) -> Vec<PathBuf> {
    match source {
        "codex" => crate::provider::codex::existing_forms(path),
        "gemini" => crate::provider::gemini::session_copies(path),
        _ => vec![path.to_path_buf()],
    }
}

/// Drop the in-memory session caches of one source after its files changed.
pub fn invalidate_source_cache(source: &str) {
    crate::sources::invalidate_all(source);
}

/// Move several paths (e.g. every session file and artifact directory of one
/// project) into a single recycle-bin entry, so the project is listed, restored
/// and deleted as one item instead of one row per session. All-or-nothing:
/// a failed move puts the already-moved paths back.
pub fn move_group_to_recyclebin(
    paths: &[PathBuf],
    source: &str,
    project_id: &str,
    session_ids: &[String],
    project_name: Option<String>,
) -> Result<String, String> {
    // The group stands for a project, which has no path of its own here.
    let label = project_id.to_string();
    move_group(paths, "project", label, source, project_id, session_ids, project_name)
}

fn move_group(
    paths: &[PathBuf],
    item_type: &str,
    original_path: String,
    source: &str,
    project_id: &str,
    session_ids: &[String],
    project_name: Option<String>,
) -> Result<String, String> {
    usage_ledger::before_delete(source, paths);
    let lock = crate::persistence::StateLock::acquire()?;
    let manifest = load_manifest()?;
    if paths.is_empty() {
        return Err("Nothing to move to recyclebin".to_string());
    }
    let items_dir = get_recyclebin_items_dir()
        .ok_or_else(|| "Cannot determine recyclebin items path".to_string())?;
    let id = generate_id();
    let group_dir = items_dir.join(&id);
    if group_dir.exists() {
        return Err(format!("Target already exists: {group_dir:?}"));
    }
    fs::create_dir_all(&group_dir)
        .map_err(|e| format!("Failed to create recyclebin group dir: {e}"))?;

    let mut members: Vec<RecycledMember> = Vec::with_capacity(paths.len());
    for (index, original) in paths.iter().enumerate() {
        let stored_name = match original.extension().and_then(|e| e.to_str()) {
            Some(ext) if original.is_file() => format!("{index}.{ext}"),
            _ => index.to_string(),
        };
        if let Err(error) = move_path(original, &group_dir.join(&stored_name)) {
            let operation_error = format!("Failed to move {original:?} to recyclebin: {error}");
            return Err(rollback_group_after_failure(
                &group_dir,
                &members,
                operation_error,
            ));
        }
        members.push(RecycledMember {
            original_path: original.to_string_lossy().to_string(),
            stored_name,
        });
    }

    let item = RecycledItem {
        id: id.clone(),
        item_type: item_type.to_string(),
        reason: "ManualDelete".to_string(),
        source: source.to_string(),
        project_id: project_id.to_string(),
        session_title: None,
        session_metadata: HashMap::new(),
        project_name,
        original_path,
        stored_name: id.clone(),
        companion_original_path: None,
        companion_stored_name: None,
        members,
        moved_at: chrono::Utc::now().to_rfc3339(),
    };
    if let Err(error) = record_item(&lock, manifest, item.clone(), session_ids) {
        let operation_error = format!("Failed to record recyclebin group: {error}");
        return Err(rollback_group_after_failure(
            &group_dir,
            &item.members,
            operation_error,
        ));
    }
    drop(lock);
    usage_ledger::after_delete(source, paths);
    Ok(id)
}

fn rollback_group_after_failure(
    group_dir: &std::path::Path,
    members: &[RecycledMember],
    operation_error: String,
) -> String {
    match rollback_group(group_dir, members) {
        // A cross-volume move can leave a complete copy of the failed
        // member here after deleting only part of its original directory.
        Ok(()) => match fs::remove_dir(group_dir) {
            Ok(()) => operation_error,
            Err(error) => format!(
                "{operation_error}; could not remove group: {error}; files remain in {group_dir:?}"
            ),
        },
        Err(rollback_error) => format!(
            "{operation_error}; rollback failed: {rollback_error}; files remain in {group_dir:?}"
        ),
    }
}

/// Put every already-moved group member back where it came from.
fn rollback_group(group_dir: &std::path::Path, members: &[RecycledMember]) -> Result<(), String> {
    let mut errors = Vec::new();
    for member in members.iter().rev() {
        if let Err(error) = move_path_no_replace(
            &group_dir.join(&member.stored_name),
            std::path::Path::new(&member.original_path),
        ) {
            errors.push(format!("{}: {error}", member.original_path));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// What merging a stored directory into an existing one takes.
#[derive(Default)]
struct MergePlan {
    /// `(stored, original)` of everything missing at the destination.
    moves: Vec<(PathBuf, PathBuf)>,
    /// Destination files that exist with different content.
    conflicts: Vec<PathBuf>,
}

fn plan_merge(
    stored: &Path,
    original: &Path,
    top_level: bool,
    plan: &mut MergePlan,
) -> std::io::Result<()> {
    for entry in fs::read_dir(stored)? {
        let entry = entry?;
        let name = entry.file_name();
        let from = entry.path();
        let to = original.join(&name);
        let existing = match fs::symlink_metadata(&to) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                plan.moves.push((from, to));
                continue;
            }
            Err(error) => return Err(error),
        };
        let kind = entry.file_type()?;
        if kind.is_dir() && existing.is_dir() {
            plan_merge(&from, &to, false, plan)?;
            continue;
        }
        let both_files = kind.is_file() && existing.is_file();
        let superseded = top_level && SUPERSEDED_ON_MERGE.iter().any(|file| name == *file);
        if !(both_files && (superseded || same_content(&from, &to)?)) {
            plan.conflicts.push(to);
        }
    }
    Ok(())
}

fn same_content(a: &Path, b: &Path) -> std::io::Result<bool> {
    Ok(fs::metadata(a)?.len() == fs::metadata(b)?.len() && fs::read(a)? == fs::read(b)?)
}

/// Move every member back, all-or-nothing. Existing files are never replaced:
/// an occupied destination is an error, except that with `merge` a stored
/// directory is merged into an existing one when no file conflicts.
fn restore_members(
    members: &[RecycledMember],
    dir: &Path,
    merge: bool,
    finish: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut merged_dirs: Vec<PathBuf> = Vec::new();
    for member in members {
        let stored = dir.join(&member.stored_name);
        if !stored.exists() {
            return Err(format!("Stored file not found: {stored:?}"));
        }
        let original = PathBuf::from(&member.original_path);
        if !original.exists() {
            moves.push((stored, original));
            continue;
        }
        if !(merge && stored.is_dir() && original.is_dir()) {
            return Err(format!("Destination already exists: {original:?}"));
        }
        let mut plan = MergePlan::default();
        plan_merge(&stored, &original, true, &mut plan)
            .map_err(|error| format!("Failed to compare {original:?} with the stored copy: {error}"))?;
        if !plan.conflicts.is_empty() {
            let shown: Vec<String> = plan
                .conflicts
                .iter()
                .take(3)
                .map(|path| path.strip_prefix(&original).unwrap_or(path).display().to_string())
                .collect();
            return Err(format!(
                "原位置已有内容不同的同名文件，未还原任何文件。请先移走或改名后重试：{} 中的 {}（共 {} 个）",
                original.display(),
                shown.join("、"),
                plan.conflicts.len()
            ));
        }
        moves.append(&mut plan.moves);
        merged_dirs.push(stored);
    }

    let mut restored = 0;
    let result = moves
        .iter()
        .try_for_each(|(stored, original)| {
            if let Some(parent) = original.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("Failed to create parent dir: {error}"))?;
            }
            move_path_no_replace(stored, original)
                .map_err(|error| format!("Failed to restore item: {error}"))?;
            restored += 1;
            Ok::<(), String>(())
        })
        .and_then(|()| finish());

    if let Err(error) = result {
        let mut errors = vec![error];
        for (stored, original) in moves[..restored].iter().rev() {
            if let Err(rollback) = move_path_no_replace(original, stored) {
                errors.push(format!(
                    "Failed to return {} to recyclebin: {rollback}",
                    original.display()
                ));
            }
        }
        return Err(errors.join("; "));
    }
    // Only duplicates of files that exist at the destination are left.
    for merged in merged_dirs {
        if let Err(error) = fs::remove_dir_all(&merged) {
            eprintln!("[recyclebin] Failed to remove merged copy {merged:?}: {error}");
        }
    }
    Ok(())
}

pub(crate) fn session_artifact_dir(
    session_path: &std::path::Path,
) -> Result<Option<PathBuf>, String> {
    let artifact_path = session_path.with_extension("");
    match fs::symlink_metadata(&artifact_path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!(
            "Failed to inspect session artifact directory: {error}"
        )),
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err("OMP session artifact directory must not be a symbolic link".to_string())
        }
        Ok(metadata) if metadata.is_dir() => Ok(Some(artifact_path)),
        Ok(_) => Err("OMP session artifact path is not a directory".to_string()),
    }
}

/// Move an OMP session JSONL and its sibling artifact directory as one
/// recoverable recycle-bin item. The artifact directory is optional because
/// plain text-only sessions do not create one.
pub fn move_omp_session_to_recyclebin(
    session_path: &std::path::Path,
    project_id: &str,
    session_id: Option<&str>,
    project_name: Option<String>,
) -> Result<String, String> {
    // The artifact directory holds the sub-agents' transcripts.
    let affected = [session_path.to_path_buf(), session_path.with_extension("")];
    usage_ledger::before_delete("omp", &affected);
    let lock = crate::persistence::StateLock::acquire()?;
    let manifest = load_manifest()?;
    if !session_path.is_file() {
        return Err("OMP session file not found".to_string());
    }
    let artifact_path = session_artifact_dir(session_path)?;
    let items_dir = get_recyclebin_items_dir()
        .ok_or_else(|| "Cannot determine recyclebin items path".to_string())?;
    fs::create_dir_all(&items_dir)
        .map_err(|error| format!("Failed to create recyclebin items dir: {error}"))?;

    let id = generate_id();
    let stored_name = format!("{id}.jsonl");
    let stored_path = items_dir.join(&stored_name);
    let companion_stored_name = artifact_path.as_ref().map(|_| format!("{id}.artifacts"));
    let companion_stored_path = companion_stored_name
        .as_ref()
        .map(|name| items_dir.join(name));
    if stored_path.exists()
        || companion_stored_path
            .as_ref()
            .is_some_and(|path| path.exists())
    {
        return Err("Recyclebin target already exists".to_string());
    }

    move_path(session_path, &stored_path)
        .map_err(|error| format!("Failed to move OMP session to recyclebin: {error}"))?;
    if let (Some(artifact_path), Some(companion_stored_path)) =
        (artifact_path.as_ref(), companion_stored_path.as_ref())
    {
        if let Err(error) = move_path(artifact_path, companion_stored_path) {
            let rollback = move_path_no_replace(&stored_path, session_path);
            return match rollback {
                Ok(()) => Err(format!("Failed to move OMP session artifacts to recyclebin: {error}")),
                Err(rollback_error) => Err(format!(
                    "Failed to move OMP session artifacts to recyclebin: {error}; failed to restore session file: {rollback_error}; session remains at {stored_path:?}"
                )),
            };
        }
    }

    let item = RecycledItem {
        id: id.clone(),
        item_type: "session".to_string(),
        reason: "ManualDelete".to_string(),
        source: "omp".to_string(),
        project_id: project_id.to_string(),
        session_title: None,
        session_metadata: HashMap::new(),
        project_name,
        original_path: session_path.to_string_lossy().to_string(),
        stored_name,
        companion_original_path: artifact_path
            .as_ref()
            .map(|path| path.to_string_lossy().to_string()),
        companion_stored_name,
        members: Vec::new(),
        moved_at: chrono::Utc::now().to_rfc3339(),
    };
    let id_for_meta = session_id.map(str::to_owned);
    if let Err(error) = record_item(&lock, manifest, item, id_for_meta.as_slice()) {
        let mut rollback_errors = Vec::new();
        if let (Some(artifact_path), Some(companion_stored_path)) =
            (artifact_path.as_ref(), companion_stored_path.as_ref())
        {
            if let Err(rollback_error) = move_path(companion_stored_path, artifact_path) {
                rollback_errors.push(rollback_error.to_string());
            }
        }
        if let Err(rollback_error) = move_path_no_replace(&stored_path, session_path) {
            rollback_errors.push(rollback_error.to_string());
        }
        if rollback_errors.is_empty() {
            return Err(format!("Failed to record OMP recyclebin item: {error}"));
        }
        return Err(format!(
            "Failed to record OMP recyclebin item: {error}; rollback failed: {}; remaining files are in {items_dir:?}",
            rollback_errors.join("; ")
        ));
    }

    drop(lock);
    usage_ledger::after_delete("omp", &affected);
    Ok(id)
}

/// 列出所有回收站条目，按 movedAt 倒序排列。
pub fn list_items() -> Result<Vec<RecycledItem>, String> {
    let mut items = load_manifest()?.items;
    for item in &mut items {
        item.session_metadata.clear();
    }
    items.sort_by(|a, b| b.moved_at.cmp(&a.moved_at));
    Ok(items)
}

/// 将条目还原到 original_path，自动创建父目录。
/// 还原成功后失效对应数据源的 sessions 缓存，避免 UI 不刷新。
pub fn restore_item(id: &str) -> Result<(), String> {
    let lock = StateLock::acquire()?;
    let items_dir = get_recyclebin_items_dir().ok_or("Cannot determine recyclebin items path")?;
    let source = restore_item_at(&lock, &manifest_path()?, items_dir, id)?;
    drop(lock);
    invalidate_source_cache(&source);
    Ok(())
}

/// Restore one entry and return its source.
fn restore_item_at(
    lock: &StateLock,
    manifest_path: &Path,
    mut dir: PathBuf,
    id: &str,
) -> Result<String, String> {
    let mut manifest: RecyclebinManifest = read_json(manifest_path)?;
    let pos = manifest
        .items
        .iter()
        .position(|item| item.id == id)
        .ok_or_else(|| format!("Item not found: {id}"))?;
    let mut item = manifest.items.remove(pos);
    let grouped = !item.members.is_empty();
    // A whole Claude project. Older versions recorded a project's transcripts
    // one by one under the same type; those are files and restored strictly.
    let project_dir = (item.source == "claude"
        && item.item_type == "project"
        && !grouped
        && dir.join(&item.stored_name).is_dir())
    .then(|| PathBuf::from(&item.original_path));
    if grouped {
        dir.push(&item.stored_name);
    } else {
        item.members.push(RecycledMember {
            original_path: item.original_path,
            stored_name: item.stored_name,
        });
        match (item.companion_original_path, item.companion_stored_name) {
            (None, None) => {}
            (Some(original_path), Some(stored_name)) => {
                item.members.push(RecycledMember { original_path, stored_name });
            }
            _ => return Err("Recyclebin companion metadata is incomplete".to_string()),
        }
    }

    restore_members(&item.members, &dir, project_dir.is_some(), || {
        if !item.session_metadata.is_empty() {
            let path = match &project_dir {
                Some(project_dir) => project_dir.join(CLAUDE_SESSION_META),
                None => metadata_path(&item.source, &item.project_id)
                    .ok_or("Cannot resolve metadata path")?,
            };
            let mut active: MetadataFile = read_json(&path)?;
            if active.restore_missing(&item.session_metadata) {
                lock.write_json(&path, &active)?;
            }
        }
        lock.write_json(manifest_path, &manifest)
    })?;
    if grouped {
        let _ = fs::remove_dir(dir);
    }
    Ok(item.source)
}

fn cross_device_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::CrossesDevices
}

/// Rename, falling back to copy + remove when the recycle bin lives on another
/// volume (e.g. session dirs bind-mounted into the web server's container).
/// On failure `source` is complete again, or the error names the full copy.
fn move_path(source: &std::path::Path, destination: &std::path::Path) -> std::io::Result<()> {
    match fs::rename(source, destination) {
        Err(error) if cross_device_error(&error) => {
            if let Err(copy_error) = copy_path(source, destination) {
                let _ = remove_path(destination);
                return Err(copy_error);
            }
            remove_path(source).map_err(|error| undo_partial_removal(source, destination, error))
        }
        result => result,
    }
}

/// The copy succeeded but `source` could only be removed in part (a file is
/// in use, say): copy back what is gone and drop the copy.
pub(crate) fn undo_partial_removal(source: &Path, copy: &Path, error: std::io::Error) -> std::io::Error {
    let outcome = match copy_missing(copy, source) {
        Ok(()) => {
            let _ = remove_path(copy);
            "nothing was moved".to_string()
        }
        Err(restore_error) => {
            format!("{restore_error}; complete copy retained at {copy:?}")
        }
    };
    std::io::Error::new(
        error.kind(),
        format!("Failed to clean up {source:?}: {error}; {outcome}"),
    )
}

/// Copy the parts of `from` that do not exist at `to`; replaces nothing.
fn copy_missing(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_missing(&entry.path(), &to.join(entry.file_name()))?;
        }
        return Ok(());
    }
    match fs::symlink_metadata(to) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => copy_path(from, to),
        Err(error) => Err(error),
    }
}

fn move_path_no_replace(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> std::io::Result<()> {
    match fs::symlink_metadata(destination) {
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "destination already exists",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            move_path(source, destination)
        }
        Err(error) => Err(error),
    }
}

fn copy_path(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    if src.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let to = dst.join(entry.file_name());
            copy_path(&entry.path(), &to)?;
        }
        Ok(())
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(src, dst)?;
        // Session lists show the file time, so a cross-volume move keeps it.
        if let Ok(metadata) = fs::metadata(src) {
            let modified = filetime::FileTime::from_last_modification_time(&metadata);
            let _ = filetime::set_file_mtime(dst, modified);
        }
        Ok(())
    }
}

pub(crate) fn remove_path(p: &std::path::Path) -> std::io::Result<()> {
    if p.is_dir() {
        fs::remove_dir_all(p)
    } else {
        fs::remove_file(p)
    }
}

/// 永久删除条目（从 items/ 删文件 + manifest 移除）。
pub fn permanently_delete_item(id: &str) -> Result<(), String> {
    let lock = crate::persistence::StateLock::acquire()?;
    let mut manifest = load_manifest()?;
    let pos = manifest
        .items
        .iter()
        .position(|item| item.id == id)
        .ok_or_else(|| format!("Item not found: {id}"))?;
    let item = manifest.items[pos].clone();
    let items_dir = get_recyclebin_items_dir()
        .ok_or_else(|| "Cannot determine recyclebin items path".to_string())?;
    if let Some(companion_stored_name) = &item.companion_stored_name {
        let companion_stored_path = items_dir.join(companion_stored_name);
        if companion_stored_path.exists() {
            remove_path(&companion_stored_path)
                .map_err(|error| format!("Failed to delete stored companion: {error}"))?;
        }
    }
    let stored_path = items_dir.join(&item.stored_name);
    if stored_path.exists() {
        remove_path(&stored_path)
            .map_err(|error| format!("Failed to delete stored item: {error}"))?;
    }

    manifest.items.remove(pos);
    save_manifest(&lock, &manifest)?;
    drop(lock);
    usage_ledger::after_delete(&item.source, &original_paths(&item));
    crate::search_index::purge_soon();
    Ok(())
}

/// Every place the files of an entry came from.
fn original_paths(item: &RecycledItem) -> Vec<PathBuf> {
    if !item.members.is_empty() {
        // `original_path` of a group is the project id.
        return item
            .members
            .iter()
            .map(|member| PathBuf::from(&member.original_path))
            .collect();
    }
    std::iter::once(&item.original_path)
        .chain(&item.companion_original_path)
        .map(PathBuf::from)
        .collect()
}

/// 清空回收站所有条目，返回删除数量。
pub fn empty_recyclebin() -> Result<usize, String> {
    let lock = crate::persistence::StateLock::acquire()?;
    let manifest = load_manifest()?;
    let count = manifest.items.len();
    if count == 0 {
        return Ok(0);
    }

    let items_dir = get_recyclebin_items_dir()
        .ok_or_else(|| "Cannot determine recyclebin items path".to_string())?;

    for item in &manifest.items {
        let stored_path = items_dir.join(&item.stored_name);
        if fs::symlink_metadata(&stored_path).is_ok() {
            remove_path(&stored_path)
                .map_err(|error| format!("Failed to delete stored item: {error}"))?;
        }
        if let Some(companion_stored_name) = &item.companion_stored_name {
            let companion_stored_path = items_dir.join(companion_stored_name);
            if fs::symlink_metadata(&companion_stored_path).is_ok() {
                remove_path(&companion_stored_path)
                    .map_err(|error| format!("Failed to delete stored companion: {error}"))?;
            }
        }
    }

    save_manifest(&lock, &RecyclebinManifest::default())?;
    drop(lock);
    let mut by_source: HashMap<&str, Vec<PathBuf>> = HashMap::new();
    for item in &manifest.items {
        by_source
            .entry(item.source.as_str())
            .or_default()
            .extend(original_paths(item));
    }
    for (source, paths) in by_source {
        usage_ledger::after_delete(source, &paths);
    }
    crate::search_index::purge_soon();
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn legacy_item_and_snapshot_round_trip_preserve_newer_metadata() {
        let mut item: RecycledItem = serde_json::from_value(serde_json::json!({
            "id": "1", "itemType": "session", "reason": "ManualDelete",
            "source": "codex", "projectId": "project", "originalPath": "old",
            "storedName": "1.jsonl", "movedAt": "2026-01-01"
        })).unwrap();
        assert!(item.session_metadata.is_empty());
        assert_eq!(original_paths(&item), [PathBuf::from("old")]);
        item.companion_original_path = Some("side".into());
        assert_eq!(original_paths(&item), [PathBuf::from("old"), PathBuf::from("side")]);
        item.members.push(RecycledMember { original_path: "a".into(), stored_name: "0".into() });
        assert_eq!(original_paths(&item), [PathBuf::from("a")], "a group's own path is its project");
        let mut active = MetadataFile::default();
        let ids = ["a", "b"].map(String::from);
        for id in &ids {
            active.sessions.insert(id.clone(), SessionMeta {
                alias: Some(id.clone()),
                tags: vec!["tag".into()],
            });
        }
        item.session_metadata = active.take_sessions(&ids);
        let bytes = serde_json::to_vec(&item).unwrap();
        let restored: RecycledItem = serde_json::from_slice(&bytes).unwrap();
        active.sessions.insert("b".into(), SessionMeta {
            alias: Some("new".into()),
            tags: vec![],
        });
        assert!(active.restore_missing(&restored.session_metadata));
        assert_eq!(active.sessions["a"].alias.as_deref(), Some("a"));
        assert_eq!(active.sessions["a"].tags, ["tag"]);
        assert_eq!(active.sessions["b"].alias.as_deref(), Some("new"));
        assert!(!active.restore_missing(&restored.session_metadata));
    }

    #[test]
    fn restore_metadata_failure_returns_all_members_to_recyclebin() {
        let dir = std::env::temp_dir().join(format!("asv-restore-{}", generate_id()));
        fs::create_dir_all(&dir).unwrap();
        let members = ["first", "second"].map(|name| {
            fs::write(dir.join(name), name).unwrap();
            RecycledMember {
                original_path: dir.join("original").join(name).to_string_lossy().into_owned(),
                stored_name: name.into(),
            }
        });
        let result =
            restore_members(&members, &dir, false, || Err("metadata write failed".into()));
        assert_eq!(result.unwrap_err(), "metadata write failed");
        for member in members {
            assert!(!std::path::Path::new(&member.original_path).exists());
            assert_eq!(fs::read_to_string(dir.join(&member.stored_name)).unwrap(), member.stored_name);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    struct TempRoot(PathBuf);

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A recycle bin and a Claude project directory under one temporary root.
    /// `root` comes last: the lock database must be closed before removal.
    struct ProjectFixture {
        lock: StateLock,
        manifest: PathBuf,
        items: PathBuf,
        project: PathBuf,
        root: TempRoot,
    }

    impl ProjectFixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("asv-project-bin-{}", uuid::Uuid::new_v4()));
            let project = root.join("projects").join("-work-app");
            let fixture = Self {
                lock: StateLock::acquire_at(
                    &root.join("lock.sqlite"),
                    std::time::Duration::from_secs(1),
                )
                .unwrap(),
                manifest: root.join("bin").join("manifest.json"),
                items: root.join("bin").join("items"),
                project,
                root: TempRoot(root),
            };
            fixture.write("a.jsonl", "session a");
            fixture.write("a/subagents/agent-1.jsonl", "subagent");
            fixture.write("a/tool-results/1.txt", "result");
            fixture.write("memory/MEMORY.md", "remember");
            fixture.write("sessions-index.json", "{\"old\":true}");
            fixture.write(
                CLAUDE_SESSION_META,
                r#"{"version":1,"sessions":{"a":{"tags":["old"]}}}"#,
            );
            fixture
        }

        fn write(&self, relative: &str, content: &str) {
            let path = self.project.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }

        fn read(&self, relative: &str) -> String {
            fs::read_to_string(self.project.join(relative)).unwrap()
        }

        fn recycle(&self) -> Result<String, String> {
            recycle_project_dir(
                &self.lock,
                &self.manifest,
                &self.items,
                &self.project,
                "-work-app",
                Some("app".to_string()),
            )
        }

        fn restore(&self, id: &str) -> Result<String, String> {
            restore_item_at(&self.lock, &self.manifest, self.items.clone(), id)
        }

        fn items(&self) -> Vec<RecycledItem> {
            read_json::<RecyclebinManifest>(&self.manifest).unwrap().items
        }
    }

    #[test]
    fn claude_project_moves_and_returns_as_one_entry() {
        let fixture = ProjectFixture::new();
        let id = fixture.recycle().unwrap();

        assert!(!fixture.project.exists());
        assert_eq!(fixture.items().len(), 1);
        let stored = fixture.items.join(&id);
        assert_eq!(fs::read_to_string(stored.join("memory/MEMORY.md")).unwrap(), "remember");
        assert!(stored.join("a/subagents/agent-1.jsonl").is_file());

        assert_eq!(fixture.restore(&id).unwrap(), "claude");
        assert!(fixture.items().is_empty());
        assert!(!stored.exists());
        assert_eq!(fixture.read("a.jsonl"), "session a");
        assert_eq!(fixture.read("a/subagents/agent-1.jsonl"), "subagent");
        assert_eq!(fixture.read("a/tool-results/1.txt"), "result");
        assert_eq!(fixture.read("memory/MEMORY.md"), "remember");
        assert!(fixture.read(CLAUDE_SESSION_META).contains("old"));
    }

    #[test]
    fn claude_project_merges_into_a_recreated_directory() {
        let fixture = ProjectFixture::new();
        let id = fixture.recycle().unwrap();
        fixture.write("b.jsonl", "session b");
        fixture.write("memory/notes.md", "new note");
        fixture.write("sessions-index.json", "{\"new\":true}");
        fixture.write(
            CLAUDE_SESSION_META,
            r#"{"version":1,"sessions":{"b":{"tags":["new"]}}}"#,
        );

        fixture.restore(&id).unwrap();
        assert_eq!(fixture.read("a.jsonl"), "session a");
        assert_eq!(fixture.read("b.jsonl"), "session b");
        assert_eq!(fixture.read("memory/MEMORY.md"), "remember");
        assert_eq!(fixture.read("memory/notes.md"), "new note");
        assert_eq!(fixture.read("sessions-index.json"), "{\"new\":true}");
        let meta: MetadataFile = read_json(&fixture.project.join(CLAUDE_SESSION_META)).unwrap();
        assert_eq!(meta.sessions["a"].tags, ["old"]);
        assert_eq!(meta.sessions["b"].tags, ["new"]);
        assert!(!fixture.items.join(&id).exists());
        assert!(fixture.items().is_empty());
    }

    #[test]
    fn conflicting_claude_project_restore_changes_nothing() {
        let fixture = ProjectFixture::new();
        let id = fixture.recycle().unwrap();
        fixture.write("memory/MEMORY.md", "rewritten");

        let error = fixture.restore(&id).unwrap_err();
        assert!(error.contains("MEMORY.md"), "{error}");
        assert_eq!(fixture.read("memory/MEMORY.md"), "rewritten");
        assert!(!fixture.project.join("a.jsonl").exists());
        assert_eq!(fixture.items().len(), 1);
        assert_eq!(
            fs::read_to_string(fixture.items.join(&id).join("memory/MEMORY.md")).unwrap(),
            "remember"
        );
    }

    #[test]
    fn unrecorded_claude_project_goes_back() {
        let fixture = ProjectFixture::new();
        // A directory in place of the manifest makes saving it fail.
        let blocked = fixture.root.0.join("blocked");
        fs::create_dir_all(blocked.join("keep")).unwrap();
        let item = RecycledItem {
            id: "1".into(),
            item_type: "project".into(),
            reason: "ManualDelete".into(),
            source: "claude".into(),
            project_id: "-work-app".into(),
            session_title: None,
            project_name: None,
            original_path: fixture.project.to_string_lossy().into_owned(),
            stored_name: "1".into(),
            companion_original_path: None,
            companion_stored_name: None,
            members: Vec::new(),
            session_metadata: HashMap::new(),
            moved_at: "2026-01-01".into(),
        };
        let target = fixture.items.join("1");
        fs::create_dir_all(&fixture.items).unwrap();
        move_path(&fixture.project, &target).unwrap();
        let error = record_item_at(
            &fixture.lock,
            &blocked,
            RecyclebinManifest::default(),
            item,
            &[],
        )
        .map_err(|error| undo_unrecorded_move(&target, &fixture.project, error))
        .unwrap_err();

        assert!(error.contains("Failed to record"), "{error}");
        assert!(!target.exists());
        assert_eq!(fixture.read("memory/MEMORY.md"), "remember");
        assert_eq!(fixture.read("a/subagents/agent-1.jsonl"), "subagent");
    }

    #[test]
    fn legacy_single_transcript_project_record_still_restores() {
        let fixture = ProjectFixture::new();
        fs::create_dir_all(&fixture.items).unwrap();
        fs::write(fixture.items.join("1.jsonl"), "legacy").unwrap();
        let original = fixture.project.join("legacy.jsonl");
        let manifest = serde_json::json!({ "version": 1, "items": [{
            "id": "1", "itemType": "project", "reason": "ManualDelete",
            "source": "claude", "projectId": "-work-app",
            "originalPath": original.to_string_lossy(),
            "storedName": "1.jsonl", "movedAt": "2026-01-01"
        }]});
        fs::write(&fixture.manifest, manifest.to_string()).unwrap();

        fixture.restore("1").unwrap();
        assert_eq!(fs::read_to_string(original).unwrap(), "legacy");
        assert!(fixture.items().is_empty());
    }

    #[test]
    fn partial_removal_is_undone_from_the_copy() {
        let fixture = ProjectFixture::new();
        let copy = fixture.root.0.join("copy");
        copy_path(&fixture.project, &copy).unwrap();
        fs::remove_dir_all(fixture.project.join("memory")).unwrap();
        fixture.write("a.jsonl", "session a, still written to");

        let error =
            undo_partial_removal(&fixture.project, &copy, std::io::Error::other("file in use"));
        assert!(error.to_string().contains("nothing was moved"), "{error}");
        assert_eq!(fixture.read("memory/MEMORY.md"), "remember");
        assert_eq!(fixture.read("a.jsonl"), "session a, still written to");
        assert!(!copy.exists());
    }

    #[test]
    fn partial_source_cleanup_keeps_untracked_copy_after_group_rollback() {
        let root = std::env::temp_dir().join(format!("asv-cross-volume-{}", generate_id()));
        let group = root.join("group");
        let source = root.join("artifacts");
        let copy = group.join("1");
        let original = root.join("session.jsonl");
        fs::create_dir_all(&group).unwrap();
        fs::create_dir_all(&source).unwrap();
        fs::write(group.join("0.jsonl"), "session").unwrap();
        fs::write(source.join("a"), "a").unwrap();
        fs::write(source.join("b"), "b").unwrap();
        copy_path(&source, &copy).unwrap();
        fs::remove_file(source.join("a")).unwrap();

        let member = RecycledMember {
            original_path: original.to_string_lossy().into_owned(),
            stored_name: "0.jsonl".into(),
        };
        let error = rollback_group_after_failure(&group, &[member], "cleanup failed".into());
        assert!(error.contains("files remain in"));
        assert_eq!(fs::read_to_string(original).unwrap(), "session");
        assert_eq!(fs::read_to_string(copy.join("a")).unwrap(), "a");
        assert_eq!(fs::read_to_string(copy.join("b")).unwrap(), "b");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_group_rollback_preserves_unrestored_files() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ai-session-viewer-recyclebin-rollback-{}-{unique}",
            std::process::id()
        ));
        let group_dir = root.join("group");
        let stored = group_dir.join("0.jsonl");
        let original = root.join("original");
        fs::create_dir_all(&group_dir).unwrap();
        fs::create_dir_all(&original).unwrap();
        fs::write(&stored, "preserve me").unwrap();

        let member = RecycledMember {
            original_path: original.to_string_lossy().to_string(),
            stored_name: "0.jsonl".to_string(),
        };
        let error =
            rollback_group_after_failure(&group_dir, &[member], "operation failed".to_string());

        assert!(error.contains("files remain in"));
        assert_eq!(fs::read_to_string(stored).unwrap(), "preserve me");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn move_path_no_replace_keeps_existing_destination() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ai-session-viewer-recyclebin-no-replace-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source");
        let destination = root.join("destination");
        fs::write(&source, "source").unwrap();
        fs::write(&destination, "destination").unwrap();

        assert!(move_path_no_replace(&source, &destination).is_err());
        assert_eq!(fs::read_to_string(source).unwrap(), "source");
        assert_eq!(fs::read_to_string(destination).unwrap(), "destination");
        fs::remove_dir_all(root).unwrap();
    }
}
