use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use chrono::Utc;
use rusqlite::Connection;
use uuid::Uuid;

use super::backup::{self, BackupMetadata, SessionMetaBackupItem};
use super::config;
use super::global_state;
use super::rollout::{self, RolloutMetaInfo};
use super::sqlite_state;
use super::types::*;
use crate::persistence::replace_file_preserving;

const GLOBAL_STATE_BAK: &str = ".codex-global-state.json.bak";

/// Same resolution as the Codex provider (`$CODEX_HOME`, else `~/.codex`), so
/// the tool reads and repairs the data Codex actually uses.
pub fn get_codex_home() -> Result<PathBuf, String> {
    crate::provider::codex::get_codex_home()
        .ok_or_else(|| "Cannot resolve user home directory".to_string())
}

/// What the status overview counts while walking the rollouts.
#[derive(Default)]
struct RolloutTally {
    compressed: u32,
    mismatched_compressed: u32,
    encrypted_warnings: HashMap<String, u32>,
}

/// Count the rollouts of one directory per provider, compressed ones
/// included. Returns the counts and how many plain files name a provider other
/// than `current`.
fn tally_rollouts(
    dir: &Path,
    current: &str,
    tally: &mut RolloutTally,
) -> (HashMap<String, u32>, u32) {
    let mut counts: HashMap<String, u32> = HashMap::new();
    let mut mismatched = 0u32;
    let mut paths = rollout::scan_session_dir(dir);
    paths.extend(rollout::scan_compressed_dir(dir));
    for path in &paths {
        let Some(meta) = rollout::read_meta(path, false) else {
            continue;
        };
        let differs = meta.provider != current;
        if meta.compressed {
            tally.compressed += 1;
            tally.mismatched_compressed += u32::from(differs);
        } else if differs {
            mismatched += 1;
            if rollout::contains_encrypted_content(path) {
                *tally
                    .encrypted_warnings
                    .entry(meta.provider.clone())
                    .or_insert(0) += 1;
            }
        }
        *counts.entry(meta.provider).or_insert(0) += 1;
    }
    (counts, mismatched)
}

pub fn get_status() -> Result<ProviderSyncStatus, String> {
    let codex_home = get_codex_home()?;
    let config_path = codex_home.join("config.toml");
    let (current_provider, implicit) = config::read_current_provider(&config_path);
    let (configured, config_error) = match config::parse_configured_providers(&config_path) {
        Ok(list) => (list, None),
        Err(e) => (config::list_configured_providers(&config_path), Some(e)),
    };

    let mut tally = RolloutTally::default();
    let (rollout_counts, mismatched_rollouts) =
        tally_rollouts(&codex_home.join("sessions"), &current_provider, &mut tally);
    let (archived_counts, mismatched_archived) = tally_rollouts(
        &codex_home.join("archived_sessions"),
        &current_provider,
        &mut tally,
    );

    let sqlite_path = sqlite_state::db_path(&codex_home);
    let sqlite_exists = sqlite_path.exists();
    let sqlite_stats: Vec<SqliteProviderCount> = if sqlite_exists {
        sqlite_state::read_provider_counts(&sqlite_path)
            .into_iter()
            .map(|(provider, archived, count)| SqliteProviderCount {
                provider,
                archived,
                count,
            })
            .collect()
    } else {
        Vec::new()
    };
    let mismatched_sqlite_threads = if sqlite_exists {
        sqlite_state::count_mismatched_threads(&sqlite_path, &current_provider)
    } else {
        0
    };

    let global_state_p = global_state::global_state_path(&codex_home);
    let backups = backup::list_backups(&codex_home);
    let missing_providers = find_missing_providers(
        &configured,
        &current_provider,
        &rollout_counts,
        &archived_counts,
        &sqlite_stats,
    );

    Ok(ProviderSyncStatus {
        codex_home: codex_home.to_string_lossy().into_owned(),
        current_provider,
        current_provider_implicit: implicit,
        config_toml_path: config_path.to_string_lossy().into_owned(),
        config_toml_exists: config_path.exists(),
        configured_providers: configured,
        rollout_stats: to_provider_counts(rollout_counts),
        archived_stats: to_provider_counts(archived_counts),
        sqlite_stats,
        sqlite_path: sqlite_path.to_string_lossy().into_owned(),
        sqlite_exists,
        global_state_path: global_state_p.to_string_lossy().into_owned(),
        global_state_exists: global_state_p.exists(),
        mismatched_rollouts,
        mismatched_archived,
        mismatched_sqlite_threads,
        compressed_rollouts: tally.compressed,
        mismatched_compressed: tally.mismatched_compressed,
        encrypted_warnings: tally
            .encrypted_warnings
            .into_iter()
            .map(|(provider, count)| EncryptedWarning { provider, count })
            .collect(),
        backups,
        missing_providers,
        config_error,
    })
}

/// Provider ids referenced by sessions (or by the root `model_provider`) that
/// Codex cannot resolve. Sessions with an empty provider are left out: Codex
/// falls back to the default provider for them.
fn find_missing_providers(
    configured: &[String],
    current_provider: &str,
    rollouts: &HashMap<String, u32>,
    archived: &HashMap<String, u32>,
    sqlite: &[SqliteProviderCount],
) -> Vec<MissingProvider> {
    fn entry<'a>(
        missing: &'a mut HashMap<String, MissingProvider>,
        configured: &[String],
        provider: &str,
    ) -> Option<&'a mut MissingProvider> {
        if provider.is_empty()
            || config::is_builtin_provider(provider)
            || configured.iter().any(|p| p == provider)
        {
            return None;
        }
        Some(
            missing
                .entry(provider.to_string())
                .or_insert_with(|| MissingProvider {
                    provider: provider.to_string(),
                    rollouts: 0,
                    archived: 0,
                    sqlite_threads: 0,
                    is_current: false,
                }),
        )
    }

    let mut missing: HashMap<String, MissingProvider> = HashMap::new();
    for (provider, count) in rollouts {
        if let Some(item) = entry(&mut missing, configured, provider) {
            item.rollouts += count;
        }
    }
    for (provider, count) in archived {
        if let Some(item) = entry(&mut missing, configured, provider) {
            item.archived += count;
        }
    }
    for row in sqlite {
        if let Some(item) = entry(&mut missing, configured, &row.provider) {
            item.sqlite_threads += row.count;
        }
    }
    if let Some(item) = entry(&mut missing, configured, current_provider) {
        item.is_current = true;
    }
    let mut list: Vec<MissingProvider> = missing.into_values().collect();
    list.sort_by(|a, b| {
        b.is_current
            .cmp(&a.is_current)
            .then((b.rollouts + b.archived).cmp(&(a.rollouts + a.archived)))
            .then(a.provider.cmp(&b.provider))
    });
    list
}

/// Make sessions saved under `providers` resumable again by appending
/// compatibility `[model_providers.<id>]` definitions to config.toml (see
/// [`config::append_compat_providers`]). Rollouts, SQLite and auth files are
/// not touched; config.toml is backed up first so the repair can be restored
/// from the backup list.
pub fn run_repair(
    providers: Vec<String>,
    template: Option<String>,
    keep: usize,
) -> Result<RepairResult, String> {
    let mut ids: Vec<String> = Vec::new();
    for id in providers.iter().map(|id| id.trim()) {
        if id.is_empty() {
            return Err("provider id cannot be empty".into());
        }
        if config::is_builtin_provider(id) {
            return Err(format!("「{id}」是 Codex 内置 provider，无需修复"));
        }
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_string());
        }
    }
    if ids.is_empty() {
        return Err("请至少选择一个需要修复的 provider".into());
    }
    let template = template
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    if let Some(source) = &template {
        if ids.contains(source) {
            return Err(format!("不能用「{source}」自身作为模板"));
        }
    }

    let codex_home = get_codex_home()?;
    let config_path = codex_home.join("config.toml");
    let backup_dir = backup::create_backup_dir(&codex_home)?;
    let config_existed = backup::copy_existing(&config_path, &backup_dir.join("config.toml"))?;
    let metadata = BackupMetadata {
        namespace: backup::NAMESPACE.to_string(),
        codex_home: codex_home.to_string_lossy().into_owned(),
        target_provider: ids.join(", "),
        created_at: Utc::now().to_rfc3339(),
        db_files: Vec::new(),
        config_existed: Some(config_existed),
        changed_session_files: Vec::new(),
        kind: "repair".to_string(),
    };
    write_backup_metadata(&backup_dir, &metadata)?;

    if let Err(error) = config::append_compat_providers(&config_path, &ids, template.as_deref()) {
        let _ = fs::remove_dir_all(&backup_dir);
        return Err(error);
    }
    let _ = backup::prune_backups(&codex_home, keep.max(1));

    Ok(RepairResult {
        backup_dir: backup_dir.to_string_lossy().into_owned(),
        config_toml_path: config_path.to_string_lossy().into_owned(),
        added_providers: ids,
        template,
    })
}

fn to_provider_counts(map: HashMap<String, u32>) -> Vec<ProviderCount> {
    let mut v: Vec<ProviderCount> = map
        .into_iter()
        .map(|(provider, count)| ProviderCount { provider, count })
        .collect();
    v.sort_by_key(|item| std::cmp::Reverse(item.count));
    v
}

pub fn run_sync(target_override: Option<String>, keep: usize) -> Result<SyncResult, String> {
    let codex_home = get_codex_home()?;
    let config_path = codex_home.join("config.toml");
    let target = target_override.unwrap_or_else(|| config::read_current_provider(&config_path).0);
    if target.trim().is_empty() {
        return Err("provider id cannot be empty".into());
    }
    let result = sync_to_target(&codex_home, &config_path, &target, keep, false)?;
    crate::provider::codex::invalidate_sessions_cache();
    Ok(result)
}

pub fn run_switch(new_provider: String, keep: usize) -> Result<SyncResult, String> {
    let codex_home = get_codex_home()?;
    let config_path = codex_home.join("config.toml");
    if new_provider.trim().is_empty() {
        return Err("provider id cannot be empty".into());
    }
    let result = sync_to_target(&codex_home, &config_path, &new_provider, keep, true)?;
    crate::provider::codex::invalidate_sessions_cache();
    Ok(result)
}

/// The path a clone's rollout file should take: the original filename with the
/// old session id swapped for the new one. Falls back to `rollout-<newid>.jsonl`
/// in the same directory if the old id isn't embedded in the name. Clones are
/// always written uncompressed, so a `.zst` suffix is dropped.
fn clone_target_path(orig: &Path, old_id: &str, new_id: &str) -> PathBuf {
    let name = orig.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let new_name = if !old_id.is_empty() && name.contains(old_id) {
        name.replace(old_id, new_id)
    } else {
        format!("rollout-{new_id}.jsonl")
    };
    orig.with_file_name(new_name)
}

/// Clone one session; returns the new id, its file and whether it carries
/// encrypted content.
fn clone_session(
    requested: &str,
    sqlite_path: &Path,
    target_provider: &str,
) -> Result<(String, PathBuf, bool), String> {
    let canonical = crate::paths::validate_session_file("codex", requested)?;
    // Codex stores plain paths, not the `\\?\` form canonicalisation yields.
    let path = PathBuf::from(global_state::normalize_path_string(
        &canonical.to_string_lossy(),
    ));
    let meta =
        rollout::read_meta(&path, true).ok_or_else(|| "找不到 session_meta 记录".to_string())?;
    let old_id = meta
        .session_id
        .clone()
        .ok_or_else(|| "session_meta 缺少会话 id".to_string())?;

    let new_id = Uuid::new_v4().to_string();
    let new_path = clone_target_path(&path, &old_id, &new_id);
    rollout::write_cloned_rollout(&meta, &new_path, target_provider, &new_id)?;

    // Mirror the clone into state_5.sqlite so Codex Desktop lists it. If the
    // INSERT fails, drop the just-written rollout to avoid an orphan file.
    if sqlite_path.exists() {
        if let Err(error) = sqlite_state::clone_thread(
            sqlite_path,
            &old_id,
            &new_id,
            &new_path.to_string_lossy(),
            target_provider,
        ) {
            let _ = fs::remove_file(&new_path);
            return Err(error);
        }
    }
    Ok((new_id, new_path, meta.has_encrypted_content))
}

/// Non-destructive clone: for each source rollout, write a copy carrying a new
/// id + `target` provider and insert a matching `threads` row, leaving the
/// originals untouched. Backs up `state_5.sqlite` first (we INSERT into it).
pub fn run_clone(
    file_paths: Vec<String>,
    target_provider: String,
    keep: usize,
) -> Result<CloneResult, String> {
    if target_provider.trim().is_empty() {
        return Err("provider id cannot be empty".into());
    }
    let codex_home = get_codex_home()?;
    let sqlite_path = sqlite_state::db_path(&codex_home);

    // Back up the DB before inserting rows, so a bad clone is recoverable.
    let mut metadata = BackupMetadata {
        namespace: backup::NAMESPACE.to_string(),
        codex_home: codex_home.to_string_lossy().into_owned(),
        target_provider: target_provider.clone(),
        created_at: Utc::now().to_rfc3339(),
        db_files: Vec::new(),
        config_existed: None,
        changed_session_files: Vec::new(),
        kind: "sync".to_string(),
    };
    // Publish a restorable DB backup before the first clone changes it.
    let backup_dir = create_backup(&codex_home, |dir| {
        metadata.db_files = backup::copy_database(&codex_home, dir, None)?;
        write_backup_metadata(dir, &metadata)
    })?;

    let mut skipped: Vec<SessionFailure> = Vec::new();
    let mut new_session_ids: Vec<String> = Vec::new();
    let mut encrypted_session_ids: Vec<String> = Vec::new();
    let mut created_files: Vec<String> = Vec::new();

    for requested in &file_paths {
        match clone_session(requested, &sqlite_path, &target_provider) {
            Ok((new_id, new_path, encrypted)) => {
                if encrypted {
                    encrypted_session_ids.push(new_id.clone());
                }
                created_files.push(new_path.to_string_lossy().into_owned());
                new_session_ids.push(new_id);
            }
            Err(reason) => skipped.push(SessionFailure {
                path: requested.clone(),
                reason,
            }),
        }
    }

    metadata.changed_session_files = created_files;
    let metadata_result = write_backup_metadata(&backup_dir, &metadata);

    let _ = backup::prune_backups(&codex_home, keep.max(1));
    crate::provider::codex::invalidate_sessions_cache();
    metadata_result?;

    Ok(CloneResult {
        backup_dir: backup_dir.to_string_lossy().into_owned(),
        target_provider,
        cloned: new_session_ids.len() as u32,
        skipped,
        new_session_ids,
        encrypted_session_ids,
    })
}

/// Create a backup directory and let `fill` populate it; an incomplete backup
/// is removed again.
fn create_backup(
    codex_home: &Path,
    fill: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let dir = backup::create_backup_dir(codex_home)?;
    if let Err(error) = fill(&dir) {
        let _ = fs::remove_dir_all(&dir);
        return Err(error);
    }
    Ok(dir)
}

/// Back up everything sync and restore can change: the database, config.toml,
/// the global state and the `session_meta` lines in `items`. `live` is an open
/// database connection to snapshot through, if there is one.
fn create_full_backup(
    codex_home: &Path,
    target_provider: &str,
    kind: &str,
    items: &[SessionMetaBackupItem],
    live: Option<&Connection>,
) -> Result<PathBuf, String> {
    create_backup(codex_home, |dir| {
        let db_files = backup::copy_database(codex_home, dir, live)?;
        let config_existed =
            backup::copy_existing(&codex_home.join("config.toml"), &dir.join("config.toml"))?;
        backup::copy_existing(
            &global_state::global_state_path(codex_home),
            &dir.join(".codex-global-state.json"),
        )?;
        backup::copy_existing(
            &codex_home.join(GLOBAL_STATE_BAK),
            &dir.join(GLOBAL_STATE_BAK),
        )?;
        let json = serde_json::to_string_pretty(items)
            .map_err(|e| format!("serialize session-meta-backup: {}", e))?;
        fs::write(dir.join("session-meta-backup.json"), json)
            .map_err(|e| format!("备份会话元数据失败：{e}"))?;
        write_backup_metadata(
            dir,
            &BackupMetadata {
                namespace: backup::NAMESPACE.to_string(),
                codex_home: codex_home.to_string_lossy().into_owned(),
                target_provider: target_provider.to_string(),
                created_at: Utc::now().to_rfc3339(),
                db_files,
                config_existed: Some(config_existed),
                changed_session_files: items.iter().map(|item| item.path.clone()).collect(),
                kind: kind.to_string(),
            },
        )
    })
}

fn meta_backup_item(meta: &RolloutMetaInfo) -> SessionMetaBackupItem {
    SessionMetaBackupItem {
        path: meta.path.to_string_lossy().into_owned(),
        original_line: meta.original_line.clone(),
        line_index: meta.session_meta_line_idx,
        original_mtime_secs: meta
            .stamp
            .modified
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0),
    }
}

fn write_backup_metadata(dir: &Path, metadata: &BackupMetadata) -> Result<(), String> {
    use std::io::Write;

    let json = serde_json::to_string_pretty(metadata)
        .map_err(|error| format!("序列化备份元数据失败：{error}"))?;
    let temporary = dir.join(format!("metadata-{}.tmp", Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| format!("创建备份元数据失败：{error}"))?;
    let result = file.write_all(json.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| fs::rename(&temporary, dir.join("metadata.json")));
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(format!("保存备份元数据失败：{error}"));
    }
    Ok(())
}

fn sync_to_target(
    codex_home: &Path,
    config_path: &Path,
    target: &str,
    keep: usize,
    switch_config: bool,
) -> Result<SyncResult, String> {
    let sessions_dir = codex_home.join("sessions");
    let archived_dir = codex_home.join("archived_sessions");

    let mut all_paths = rollout::scan_session_dir(&sessions_dir);
    all_paths.extend(rollout::scan_session_dir(&archived_dir));

    let mut to_rewrite: Vec<RolloutMetaInfo> = Vec::new();
    let mut thread_ids_with_user_event: Vec<String> = Vec::new();
    let mut cwd_updates: HashMap<String, String> = HashMap::new();
    let mut seen_ids: HashSet<String> = HashSet::new();

    for p in &all_paths {
        let Some(meta) = rollout::read_meta(p, false) else {
            continue;
        };
        if let Some(sid) = &meta.session_id {
            if seen_ids.insert(sid.clone()) {
                thread_ids_with_user_event.push(sid.clone());
                if let Some(cwd) = &meta.cwd {
                    let normalized = global_state::normalize_path_string(cwd);
                    cwd_updates.insert(sid.clone(), normalized);
                }
            }
        }
        if meta.provider != target {
            to_rewrite.push(meta);
        }
    }

    // Rewriting a compressed rollout means recompressing a file Codex manages
    // itself; report those instead of touching them.
    let mut compressed = rollout::scan_compressed_dir(&sessions_dir);
    compressed.extend(rollout::scan_compressed_dir(&archived_dir));
    let skipped_compressed: Vec<String> = compressed
        .iter()
        .filter(|path| rollout::read_meta(path, false).is_some_and(|meta| meta.provider != target))
        .map(|path| path.to_string_lossy().into_owned())
        .collect();

    // Every backup must succeed before anything is changed.
    let backup_items: Vec<SessionMetaBackupItem> = to_rewrite.iter().map(meta_backup_item).collect();
    let backup_dir = create_full_backup(codex_home, target, "sync", &backup_items, None)?;
    let with_backup = |error: String| format!("{error}（已备份到 {}）", backup_dir.display());

    // The database goes first: it is one transaction and the most likely to be
    // in use, so a failure there leaves everything unchanged.
    let sqlite_path = sqlite_state::db_path(codex_home);
    let updated_sqlite_rows = if sqlite_path.exists() {
        sqlite_state::update_threads(
            &sqlite_path,
            target,
            &thread_ids_with_user_event,
            &cwd_updates,
        )
        .map_err(with_backup)?
    } else {
        0
    };
    if switch_config {
        config::set_root_provider(config_path, target).map_err(with_backup)?;
    }

    let mut updated_rollouts = 0u32;
    let mut failed_rollouts: Vec<SessionFailure> = Vec::new();
    for meta in &to_rewrite {
        match rollout::rewrite_session_meta_provider(meta, target) {
            Ok(()) => updated_rollouts += 1,
            Err(reason) => failed_rollouts.push(SessionFailure {
                path: meta.path.to_string_lossy().into_owned(),
                reason,
            }),
        }
    }

    let (global_state_updated, global_state_error) =
        match global_state::normalize_paths(&global_state::global_state_path(codex_home)) {
            Ok(updated) => (updated, None),
            Err(error) => (false, Some(error)),
        };

    let _ = backup::prune_backups(codex_home, keep.max(1));

    Ok(SyncResult {
        backup_dir: backup_dir.to_string_lossy().into_owned(),
        target_provider: target.to_string(),
        updated_rollouts,
        updated_sqlite_rows,
        global_state_updated,
        global_state_error,
        config_updated: switch_config,
        failed_rollouts,
        skipped_compressed,
    })
}

pub fn run_restore(backup_dir: &str, opts: RestoreOptions) -> Result<RestoreResult, String> {
    let codex_home = get_codex_home()?;
    let result = restore_backup(&codex_home, Path::new(backup_dir), opts);
    // Also after a failure: part of the state may have been restored.
    crate::provider::codex::invalidate_sessions_cache();
    result
}

/// A rollout named by a backup, as it is now. The path comes from a file on
/// disk, so it must resolve to a plain rollout inside the session directories.
fn current_rollout(codex_home: &Path, requested: &str) -> Result<RolloutMetaInfo, String> {
    let path = PathBuf::from(requested);
    let canonical = path
        .canonicalize()
        .map_err(|_| "会话文件不存在（可能已被删除、归档或压缩）".to_string())?;
    let inside = ["sessions", "archived_sessions"]
        .iter()
        .filter_map(|name| codex_home.join(name).canonicalize().ok())
        .any(|root| canonical.starts_with(root));
    let is_rollout = canonical
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("rollout-") && name.ends_with(".jsonl"));
    if !inside || !is_rollout || !canonical.is_file() {
        return Err("路径不是 Codex 会话目录中的会话文件，已忽略".to_string());
    }
    rollout::read_meta(&path, false).ok_or_else(|| "找不到 session_meta 记录".to_string())
}

/// Write a backed-up file over the current one.
fn restore_file(source: &Path, target: &Path) -> Result<(), String> {
    let content =
        fs::read(source).map_err(|e| format!("读取备份文件 {} 失败：{e}", source.display()))?;
    let current = match fs::read(target) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(format!("读取 {} 失败：{error}", target.display())),
    };
    replace_file_preserving(target, &current, &content)
}

fn restore_backup(
    codex_home: &Path,
    dir: &Path,
    opts: RestoreOptions,
) -> Result<RestoreResult, String> {
    // ── Everything that can be checked without changing anything ──
    let dir = backup::resolve_backup_dir(codex_home, dir)?;
    let meta_text = fs::read_to_string(dir.join("metadata.json"))
        .map_err(|e| format!("read metadata.json: {}", e))?;
    let metadata: BackupMetadata =
        serde_json::from_str(&meta_text).map_err(|e| format!("parse metadata: {}", e))?;
    if metadata.namespace != backup::NAMESPACE {
        return Err("not a provider-sync backup".into());
    }
    let config_source = dir.join("config.toml");
    if opts.include_config && metadata.config_existed == Some(true) && !config_source.is_file() {
        return Err("备份中缺少 config.toml".to_string());
    }
    let items: Vec<SessionMetaBackupItem> = if opts.include_sessions {
        match fs::read_to_string(dir.join("session-meta-backup.json")) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| format!("parse session-meta-backup: {}", e))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(format!("读取 session-meta-backup.json 失败：{error}")),
        }
    } else {
        Vec::new()
    };
    let staged = if opts.include_db {
        backup::stage_database(codex_home, &dir, &metadata.db_files)?
    } else {
        None
    };

    // Lock the database before the safety backup: this fails while Codex is
    // running, and keeps it out until the restore is complete.
    let database = sqlite_state::db_path(codex_home);
    let mut live: Option<Connection> = if staged.is_some() && database.exists() {
        let connection = sqlite_state::open_exclusive(&database).map_err(|error| {
            format!("{error}。未做任何改动；若当前数据库已损坏，可在退出 Codex 后把 state_5.sqlite 及其 -wal、-shm 移到别处再恢复")
        })?;
        Some(connection)
    } else {
        None
    };

    let mut failed_sessions: Vec<SessionFailure> = Vec::new();
    let mut sessions: Vec<(RolloutMetaInfo, SessionMetaBackupItem)> = Vec::new();
    for item in items {
        match current_rollout(codex_home, &item.path) {
            Ok(current) => sessions.push((current, item)),
            Err(reason) => failed_sessions.push(SessionFailure {
                path: item.path,
                reason,
            }),
        }
    }

    // ── Save the current state, so the restore itself can be undone ──
    let config_path = codex_home.join("config.toml");
    let safety_items: Vec<SessionMetaBackupItem> = sessions
        .iter()
        .map(|(current, _)| meta_backup_item(current))
        .collect();
    let safety_dir = create_full_backup(
        codex_home,
        &config::read_current_provider(&config_path).0,
        "restore",
        &safety_items,
        live.as_ref(),
    )
    .map_err(|error| format!("恢复前备份当前状态失败，未做任何改动：{error}"))?;
    let with_backup =
        |error: String| format!("{error}（恢复前的状态已备份到 {}）", safety_dir.display());

    // ── Restore ──
    let mut restored_files = 0u32;
    let mut restored_sessions = 0u32;
    if let Some(staged) = &staged {
        if live.is_none() {
            live = Some(sqlite_state::open_exclusive(&database).map_err(with_backup)?);
        }
        if let Some(connection) = live.as_mut() {
            sqlite_state::restore_from(connection, &staged.path()).map_err(with_backup)?;
            restored_files += 1;
        }
    }
    if opts.include_config {
        if metadata.config_existed == Some(false) {
            match fs::remove_file(&config_path) {
                Ok(()) => restored_files += 1,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(with_backup(format!("恢复缺省 config.toml 失败：{error}")))
                }
            }
        } else if config_source.is_file() {
            restore_file(&config_source, &config_path).map_err(with_backup)?;
            restored_files += 1;
        }
    }
    if opts.include_global_state {
        for name in [".codex-global-state.json", GLOBAL_STATE_BAK] {
            let source = dir.join(name);
            if source.is_file() {
                restore_file(&source, &codex_home.join(name)).map_err(with_backup)?;
                restored_files += 1;
            }
        }
    }
    for (current, item) in &sessions {
        match rollout::restore_session_meta(current, item.line_index, &item.original_line) {
            Ok(()) => restored_sessions += 1,
            Err(reason) => failed_sessions.push(SessionFailure {
                path: item.path.clone(),
                reason,
            }),
        }
    }
    drop(live);

    Ok(RestoreResult {
        restored_files,
        restored_sessions,
        failed_sessions,
        safety_backup_dir: safety_dir.to_string_lossy().into_owned(),
    })
}

pub fn run_prune_backups(keep: usize) -> Result<u32, String> {
    let codex_home = get_codex_home()?;
    backup::prune_backups(&codex_home, keep)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestHome(PathBuf);

    impl TestHome {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("asv-provider-backup-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn config_only() -> RestoreOptions {
        RestoreOptions {
            include_config: true,
            include_db: false,
            include_sessions: false,
            include_global_state: false,
        }
    }

    #[test]
    fn switch_backup_restores_original_config_bytes() {
        let home = TestHome::new();
        let config_path = home.0.join("config.toml");
        let original = "# Keep this comment\nmodel_provider = \"old\"\nmodel = \"gpt-5\"\n";
        fs::write(&config_path, original).unwrap();

        let result = sync_to_target(&home.0, &config_path, "new", 5, true).unwrap();
        assert_eq!(config::read_current_provider(&config_path).0, "new");
        assert_eq!(
            fs::read_to_string(Path::new(&result.backup_dir).join("config.toml")).unwrap(),
            original
        );
        restore_backup(&home.0, Path::new(&result.backup_dir), config_only()).unwrap();
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original);
    }

    #[test]
    fn switch_backup_restores_absent_config() {
        let home = TestHome::new();
        let config_path = home.0.join("config.toml");

        let result = sync_to_target(&home.0, &config_path, "new", 5, true).unwrap();
        assert!(config_path.is_file());
        restore_backup(&home.0, Path::new(&result.backup_dir), config_only()).unwrap();
        assert!(!config_path.exists());
        assert_eq!(config::read_current_provider(&config_path), ("openai".to_string(), true));
    }

    #[test]
    fn failed_backup_leaves_config_database_and_rollout_unchanged() {
        let home = TestHome::new();
        let config_path = home.0.join("config.toml");
        let config = "model_provider = \"old\"\n";
        fs::write(&config_path, config).unwrap();
        create_database(&home.0, "old");
        let rollout_path = write_rollout(&home.0, "test", "old");
        let rollout = fs::read_to_string(&rollout_path).unwrap();
        // A directory cannot be copied as the global-state backup file.
        fs::create_dir(home.0.join(".codex-global-state.json")).unwrap();

        let error = sync_to_target(&home.0, &config_path, "new", 5, true).unwrap_err();
        assert!(error.contains("备份"));
        assert_eq!(fs::read_to_string(&config_path).unwrap(), config);
        assert_eq!(database_provider(&home.0), "old");
        assert_eq!(fs::read_to_string(&rollout_path).unwrap(), rollout);
        // The incomplete backup is not left behind either.
        assert_eq!(fs::read_dir(backup::backups_root(&home.0)).unwrap().count(), 0);
    }

    #[test]
    fn damaged_database_aborts_before_any_change() {
        let home = TestHome::new();
        let config_path = home.0.join("config.toml");
        fs::write(&config_path, "model_provider = \"old\"\n").unwrap();
        fs::write(home.0.join("state_5.sqlite"), b"not a database".repeat(100)).unwrap();
        let rollout_path = write_rollout(&home.0, "test", "old");

        let error = sync_to_target(&home.0, &config_path, "new", 5, true).unwrap_err();
        assert!(error.contains("损坏"), "{error}");
        assert_eq!(config::read_current_provider(&config_path).0, "old");
        assert!(fs::read_to_string(&rollout_path).unwrap().contains("\"old\""));
    }

    fn create_database(home: &Path, provider: &str) -> Connection {
        let connection = Connection::open(home.join("state_5.sqlite")).unwrap();
        connection
            .execute_batch(&format!(
                "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
                 CREATE TABLE threads (id TEXT PRIMARY KEY, model_provider TEXT);
                 INSERT INTO threads VALUES ('test', '{provider}');"
            ))
            .unwrap();
        connection
    }

    fn provider_in(path: &Path) -> String {
        Connection::open(path)
            .unwrap()
            .query_row("SELECT model_provider FROM threads WHERE id = 'test'", [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    fn database_provider(home: &Path) -> String {
        provider_in(&home.join("state_5.sqlite"))
    }

    fn write_rollout(home: &Path, id: &str, provider: &str) -> PathBuf {
        let dir = home.join("sessions").join("2026").join("01").join("02");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("rollout-{id}.jsonl"));
        fs::write(
            &path,
            format!(
                "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"model_provider\":\"{provider}\",\"cwd\":\"/project\"}}}}\n"
            ),
        )
        .unwrap();
        path
    }

    fn write_metadata(dir: &Path, db_files: &[&str]) {
        let metadata: BackupMetadata = serde_json::from_value(serde_json::json!({
            "namespace": "provider-sync", "codexHome": "/codex",
            "targetProvider": "new", "createdAt": "2026-01-01T00:00:00Z",
            "dbFiles": db_files, "changedSessionFiles": []
        }))
        .unwrap();
        write_backup_metadata(dir, &metadata).unwrap();
    }

    fn everything() -> RestoreOptions {
        RestoreOptions {
            include_config: true,
            include_db: true,
            include_sessions: true,
            include_global_state: true,
        }
    }

    #[test]
    fn snapshot_includes_uncheckpointed_wal_content() {
        let home = TestHome::new();
        // Still open: the rows only exist in the WAL.
        let live = create_database(&home.0, "old");
        let dir = backup::create_backup_dir(&home.0).unwrap();
        assert_eq!(
            backup::copy_database(&home.0, &dir, None).unwrap(),
            vec!["state_5.sqlite".to_string()]
        );
        live.execute("UPDATE threads SET model_provider = 'later'", [])
            .unwrap();
        assert_eq!(provider_in(&dir.join("db").join("state_5.sqlite")), "old");
        // An existing target is never overwritten.
        assert!(backup::copy_database(&home.0, &dir, None).is_err());
    }

    #[test]
    fn restore_undoes_a_sync_and_can_itself_be_undone() {
        let home = TestHome::new();
        let config_path = home.0.join("config.toml");
        fs::write(&config_path, "model_provider = \"old\"\n").unwrap();
        drop(create_database(&home.0, "old"));
        let rollout_path = write_rollout(&home.0, "test", "old");

        let synced = sync_to_target(&home.0, &config_path, "new", 5, true).unwrap();
        assert_eq!(synced.updated_rollouts, 1);
        assert!(synced.failed_rollouts.is_empty());
        assert_eq!(database_provider(&home.0), "new");

        let restored =
            restore_backup(&home.0, Path::new(&synced.backup_dir), everything()).unwrap();
        assert_eq!(restored.restored_sessions, 1);
        assert!(restored.failed_sessions.is_empty());
        assert_eq!(database_provider(&home.0), "old");
        assert_eq!(config::read_current_provider(&config_path).0, "old");
        assert_eq!(rollout::read_meta(&rollout_path, false).unwrap().provider, "old");

        restore_backup(&home.0, Path::new(&restored.safety_backup_dir), everything()).unwrap();
        assert_eq!(database_provider(&home.0), "new");
        assert_eq!(config::read_current_provider(&config_path).0, "new");
        assert_eq!(rollout::read_meta(&rollout_path, false).unwrap().provider, "new");
    }

    #[test]
    fn restore_is_refused_before_any_change_while_the_database_is_open() {
        let home = TestHome::new();
        let config_path = home.0.join("config.toml");
        fs::write(&config_path, "model_provider = \"old\"\n").unwrap();
        drop(create_database(&home.0, "old"));
        let synced = sync_to_target(&home.0, &config_path, "new", 5, true).unwrap();

        let codex = Connection::open(home.0.join("state_5.sqlite")).unwrap();
        let _: i64 = codex
            .query_row("SELECT COUNT(*) FROM threads", [], |row| row.get(0))
            .unwrap();
        let backups = backup::list_backups(&home.0).len();
        let error =
            restore_backup(&home.0, Path::new(&synced.backup_dir), everything()).unwrap_err();
        assert!(error.contains("退出 Codex"), "{error}");
        assert_eq!(config::read_current_provider(&config_path).0, "new");
        assert_eq!(backup::list_backups(&home.0).len(), backups);
        drop(codex);
        assert_eq!(database_provider(&home.0), "new");
    }

    #[test]
    fn old_backup_with_a_raw_wal_is_merged_before_restoring() {
        let home = TestHome::new();
        let dir = backup::create_backup_dir(&home.0).unwrap();
        let old = create_database(&home.0, "old");
        for name in ["state_5.sqlite", "state_5.sqlite-wal", "state_5.sqlite-shm"] {
            // The -shm file may be locked on Windows; its content is unused.
            if fs::copy(home.0.join(name), dir.join("db").join(name)).is_err() {
                fs::write(dir.join("db").join(name), b"").unwrap();
            }
        }
        write_metadata(&dir, &["state_5.sqlite", "state_5.sqlite-shm", "state_5.sqlite-wal"]);
        old.execute("UPDATE threads SET model_provider = 'new'", [])
            .unwrap();
        drop(old);

        restore_backup(&home.0, &dir, everything()).unwrap();
        assert_eq!(database_provider(&home.0), "old");
        // The backup keeps its original files and no working copy remains.
        assert!(dir.join("db").join("state_5.sqlite-wal").is_file());
        assert!(!fs::read_dir(backup::backups_root(&home.0))
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with(".restore-")));
    }

    #[test]
    fn restore_only_accepts_known_database_files_and_direct_backup_directories() {
        let home = TestHome::new();
        let dir = backup::create_backup_dir(&home.0).unwrap();
        write_metadata(&dir, &["../../../auth.json"]);
        let error = restore_backup(&home.0, &dir, everything()).unwrap_err();
        assert!(error.contains("不允许"), "{error}");

        write_metadata(&dir, &[]);
        let outside = home.0.join("elsewhere");
        fs::create_dir(&outside).unwrap();
        write_metadata(&outside, &[]);
        for rejected in [
            outside,
            dir.join("db"),
            backup::backups_root(&home.0),
            dir.join("..").join("..").join("..").join("elsewhere"),
        ] {
            assert!(restore_backup(&home.0, &rejected, everything()).is_err());
        }
        assert!(restore_backup(&home.0, &dir, everything()).is_ok());
    }

    #[test]
    fn restore_reports_sessions_it_did_not_touch() {
        let home = TestHome::new();
        let dir = backup::create_backup_dir(&home.0).unwrap();
        write_metadata(&dir, &[]);
        let line = |id: &str| {
            format!(r#"{{"type":"session_meta","payload":{{"id":"{id}","model_provider":"old"}}}}"#)
        };
        let outside = home.0.join("rollout-outside.jsonl");
        fs::write(&outside, format!("{}\n", line("outside"))).unwrap();
        let other = write_rollout(&home.0, "other", "new");
        let same = write_rollout(&home.0, "same", "new");
        let missing = home.0.join("sessions").join("rollout-missing.jsonl");
        let items: Vec<SessionMetaBackupItem> = [
            (&outside, "outside"),
            (&other, "someone-else"),
            (&same, "same"),
            (&missing, "missing"),
        ]
        .into_iter()
        .map(|(path, id)| SessionMetaBackupItem {
            path: path.to_string_lossy().into_owned(),
            original_line: line(id),
            line_index: 0,
            original_mtime_secs: 0,
        })
        .collect();
        fs::write(
            dir.join("session-meta-backup.json"),
            serde_json::to_string(&items).unwrap(),
        )
        .unwrap();
        let outside_before = fs::read(&outside).unwrap();

        let result = restore_backup(&home.0, &dir, everything()).unwrap();
        assert_eq!(result.restored_sessions, 1);
        assert_eq!(result.failed_sessions.len(), 3);
        assert_eq!(fs::read(&outside).unwrap(), outside_before);
        assert_eq!(rollout::read_meta(&other, false).unwrap().provider, "new");
        assert_eq!(rollout::read_meta(&same, false).unwrap().provider, "old");
    }

    #[test]
    fn clone_names_drop_the_compressed_suffix() {
        assert_eq!(
            clone_target_path(Path::new("/s/rollout-1-abc.jsonl.zst"), "abc", "def"),
            PathBuf::from("/s/rollout-1-def.jsonl")
        );
        assert_eq!(
            clone_target_path(Path::new("/s/rollout-1.jsonl"), "abc", "def"),
            PathBuf::from("/s/rollout-def.jsonl")
        );
    }

    #[test]
    fn old_backup_metadata_remains_readable() {
        let metadata: BackupMetadata = serde_json::from_value(serde_json::json!({
            "namespace": "provider-sync", "codexHome": "/codex",
            "targetProvider": "old", "createdAt": "2026-01-01T00:00:00Z",
            "dbFiles": [], "changedSessionFiles": []
        }))
        .unwrap();
        assert_eq!(metadata.config_existed, None);
    }
}
