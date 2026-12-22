use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::sqlite_state::{self, DB_FILE, SHM_FILE, WAL_FILE};
use super::types::BackupSummary;

pub const NAMESPACE: &str = "provider-sync";

pub fn backups_root(codex_home: &Path) -> PathBuf {
    codex_home.join("backups_state").join(NAMESPACE)
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackupMetadata {
    pub namespace: String,
    pub codex_home: String,
    pub target_provider: String,
    pub created_at: String,
    /// Files under `db/`. Current backups hold one consistent
    /// `state_5.sqlite`; older ones may list its raw `-wal` / `-shm` too.
    pub db_files: Vec<String>,
    /// None for older backups or operations that did not change config.toml.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_existed: Option<bool>,
    pub changed_session_files: Vec<String>,
    /// `repair` for config-only repairs, `restore` for the state saved right
    /// before a restore; older backups default to `sync`.
    #[serde(default = "default_kind")]
    pub kind: String,
}

fn default_kind() -> String {
    "sync".to_string()
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SessionMetaBackupItem {
    pub path: String,
    pub original_line: String,
    pub line_index: usize,
    pub original_mtime_secs: i64,
}

pub fn create_backup_dir(codex_home: &Path) -> Result<PathBuf, String> {
    let now: DateTime<Utc> = Utc::now();
    let slug = now.format("%Y%m%dT%H%M%SZ").to_string();
    let root = backups_root(codex_home);
    let mut dir = root.join(&slug);
    let mut suffix = 0u32;
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    loop {
        match fs::create_dir(&dir) {
            Ok(()) => break,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                suffix += 1;
                dir = root.join(format!("{}-{}", slug, suffix));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    fs::create_dir(dir.join("db")).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// Whether `path` exists; anything but absence is an error.
fn is_present(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("读取备份源 {} 失败：{error}", path.display())),
    }
}

/// Missing optional files are fine; unreadable or uncopyable files are not.
/// Callers must finish every required backup before changing source data.
pub fn copy_existing(source: &Path, destination: &Path) -> Result<bool, String> {
    if !is_present(source)? {
        return Ok(false);
    }
    fs::copy(source, destination)
        .map_err(|error| format!("备份 {} 失败：{error}", source.display()))?;
    Ok(true)
}

/// Snapshot `state_5.sqlite` into `<backup_dir>/db/` as one consistent file.
/// Copying the database and its WAL separately could mix two points in time,
/// so the copy goes through SQLite. `live` is an already open connection to
/// use instead of a new one (needed while it holds the exclusive lock).
pub fn copy_database(
    codex_home: &Path,
    backup_dir: &Path,
    live: Option<&Connection>,
) -> Result<Vec<String>, String> {
    let source = sqlite_state::db_path(codex_home);
    if !is_present(&source)? {
        return Ok(Vec::new());
    }
    let destination = backup_dir.join("db").join(DB_FILE);
    match live {
        Some(connection) => sqlite_state::snapshot(connection, &destination)?,
        None => sqlite_state::snapshot_file(&source, &destination)?,
    }
    // SQLite creates the copy with default permissions; keep a private
    // database private.
    #[cfg(unix)]
    {
        if let Ok(metadata) = fs::metadata(&source) {
            let _ = fs::set_permissions(&destination, metadata.permissions());
        }
    }
    Ok(vec![DB_FILE.to_string()])
}

/// A client-supplied backup directory: it must be an existing directory
/// directly under the backup root (symbolic links are resolved first).
pub fn resolve_backup_dir(codex_home: &Path, requested: &Path) -> Result<PathBuf, String> {
    let root = backups_root(codex_home)
        .canonicalize()
        .map_err(|e| format!("找不到备份目录：{e}"))?;
    let dir = requested
        .canonicalize()
        .map_err(|e| format!("找不到备份：{e}"))?;
    if !dir.is_dir() || dir.parent() != Some(root.as_path()) {
        return Err("备份必须是 provider-sync 备份目录下的一份备份".to_string());
    }
    Ok(dir)
}

/// A temporary working copy of a backup's database, removed on drop. It lives
/// in the backup root so its content stays as private as the backups.
pub struct StagedDatabase {
    dir: PathBuf,
}

impl StagedDatabase {
    pub fn path(&self) -> PathBuf {
        self.dir.join(DB_FILE)
    }
}

impl Drop for StagedDatabase {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Turn the database files of a backup into one verified, self-contained
/// database, folding in the raw WAL that older backups carry. `None` when the
/// backup has no database.
pub fn stage_database(
    codex_home: &Path,
    backup_dir: &Path,
    db_files: &[String],
) -> Result<Option<StagedDatabase>, String> {
    if let Some(unknown) = db_files
        .iter()
        .find(|name| ![DB_FILE, WAL_FILE, SHM_FILE].contains(&name.as_str()))
    {
        return Err(format!("备份元数据包含不允许的数据库文件名：{unknown}"));
    }
    if db_files.is_empty() {
        return Ok(None);
    }
    let dir = backups_root(codex_home).join(format!(".restore-{}", Uuid::new_v4()));
    fs::create_dir(&dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let staged = StagedDatabase { dir };
    // The -shm file is only an index of the WAL; SQLite rebuilds it.
    for name in [DB_FILE, WAL_FILE] {
        if db_files.iter().any(|file| file == name) {
            let source = backup_dir.join("db").join(name);
            fs::copy(&source, staged.dir.join(name))
                .map_err(|e| format!("读取备份中的 {name} 失败：{e}"))?;
        }
    }
    if !staged.path().is_file() {
        return Err(format!("备份中缺少 {DB_FILE}"));
    }
    sqlite_state::merge_wal(&staged.path())?;
    Ok(Some(staged))
}

pub fn list_backups(codex_home: &Path) -> Vec<BackupSummary> {
    let Ok(read) = fs::read_dir(backups_root(codex_home)) else {
        return Vec::new();
    };
    let mut out: Vec<BackupSummary> = read
        .flatten()
        .filter(|e| e.file_type().ok().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|entry| {
            let path = entry.path();
            let text = fs::read_to_string(path.join("metadata.json")).ok()?;
            let meta: BackupMetadata = serde_json::from_str(&text).ok()?;
            if meta.namespace != NAMESPACE {
                return None;
            }
            let name = path.file_name()?.to_string_lossy().into_owned();
            Some(BackupSummary {
                name,
                path: path.to_string_lossy().into_owned(),
                created_at: meta.created_at,
                target_provider: meta.target_provider,
                changed_session_count: meta.changed_session_files.len() as u32,
                kind: meta.kind,
            })
        })
        .collect();
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out
}

pub fn prune_backups(codex_home: &Path, keep: usize) -> Result<u32, String> {
    let backups = list_backups(codex_home);
    if backups.len() <= keep {
        return Ok(0);
    }
    let mut removed = 0u32;
    for old in &backups[keep..] {
        if fs::remove_dir_all(&old.path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}
