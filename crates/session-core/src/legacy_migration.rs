//! Move data from the pre-rename locations into the app directory
//! ([`crate::app_dir::get_app_dir`], `<config dir>/ai-session-viewer`):
//!
//! - `~/.claude-code-viewer/` (recycle bin, pricing, transfer files, …) is
//!   merged into the app directory and then removed;
//! - `~/.session-viewer-bookmarks.json` becomes `<app dir>/bookmarks.json`.
//!
//! Desktop and web call [`migrate_legacy_app_dir`] at startup. It is safe to
//! repeat: anything left behind by an interrupted run, or written by an older
//! version still running, is merged on the next start. Nothing is deleted
//! from the old directory until it has been moved.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::persistence::StateLock;

/// File name of the bookmarks store inside the app directory.
pub(crate) const BOOKMARKS_FILE: &str = "bookmarks.json";
const LEGACY_DIR: &str = ".claude-code-viewer";
const LEGACY_BOOKMARKS: &str = ".session-viewer-bookmarks.json";
const LOCK_FILE: &str = "state-write-lock.sqlite";
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// JSON stores whose copies are merged entry by entry (keyed by `id`) instead
/// of one copy replacing the other. Paths are relative to the app directory.
const LIST_STORES: [(&str, &str); 2] = [("recyclebin/manifest.json", "items"), (BOOKMARKS_FILE, "bookmarks")];

/// Run the migration. Returns `Ok(false)` when there was nothing to move.
pub fn migrate_legacy_app_dir() -> Result<bool, String> {
    let (Some(home), Some(target)) = (dirs::home_dir(), crate::app_dir::get_app_dir()) else {
        return Ok(false);
    };
    migrate(&home.join(LEGACY_DIR), &home.join(LEGACY_BOOKMARKS), &target)
}

fn migrate(legacy_dir: &Path, legacy_bookmarks: &Path, target: &Path) -> Result<bool, String> {
    let has_dir = legacy_dir.is_dir();
    let has_bookmarks = legacy_bookmarks.is_file();
    if !has_dir && !has_bookmarks {
        return Ok(false);
    }
    fs::create_dir_all(target).map_err(|e| format!("创建应用目录 {} 失败：{e}", target.display()))?;
    // Lock order is always new then old, so two migrating processes can't
    // deadlock; holding the old lock keeps older app versions from writing
    // mid-move.
    let lock = StateLock::acquire_at(&target.join(LOCK_FILE), LOCK_TIMEOUT)?;
    let legacy_lock = if has_dir {
        Some(StateLock::acquire_at(&legacy_dir.join(LOCK_FILE), LOCK_TIMEOUT)?)
    } else {
        None
    };

    if has_bookmarks {
        place(&lock, legacy_bookmarks, &target.join(BOOKMARKS_FILE), Path::new(BOOKMARKS_FILE))?;
    }
    if has_dir {
        merge_dir(&lock, legacy_dir, target, Path::new(""))?;
    }

    drop(legacy_lock);
    if has_dir {
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let _ = fs::remove_file(legacy_dir.join(format!("{LOCK_FILE}{suffix}")));
        }
        remove_empty_tree(legacy_dir).map_err(|e| {
            format!("数据已迁移到 {}，但旧目录 {} 未能删除：{e}", target.display(), legacy_dir.display())
        })?;
    }
    Ok(true)
}

/// Move every entry of `from` into `to`, merging directories that exist on
/// both sides. `rel` is `from`'s path relative to the legacy root.
fn merge_dir(lock: &StateLock, from: &Path, to: &Path, rel: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("创建目录 {} 失败：{e}", to.display()))?;
    let entries = fs::read_dir(from).map_err(|e| format!("读取 {} 失败：{e}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取 {} 失败：{e}", from.display()))?;
        let name = entry.file_name();
        if rel.as_os_str().is_empty() && name.to_string_lossy().starts_with(LOCK_FILE) {
            continue; // the old lock is removed after it is released
        }
        let src = entry.path();
        let dst = to.join(&name);
        let child_rel = rel.join(&name);
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir && dst.is_dir() {
            merge_dir(lock, &src, &dst, &child_rel)?;
        } else {
            place(lock, &src, &dst, &child_rel)?;
        }
    }
    Ok(())
}

/// Put `src` at `dst`. A free destination takes `src` as is; otherwise list
/// stores merge their entries and other files keep the newer copy.
fn place(lock: &StateLock, src: &Path, dst: &Path, rel: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dst) {
        Err(error) if error.kind() == ErrorKind::NotFound => return move_path(src, dst),
        Err(error) => return Err(format!("读取 {} 失败：{error}", dst.display())),
        Ok(_) => {}
    }
    if same_contents(src, dst) {
        return remove_path(src);
    }
    if let Some((_, key)) = LIST_STORES.iter().find(|(path, _)| rel == Path::new(path)) {
        merge_list_store(lock, src, dst, key)?;
        return remove_path(src);
    }
    let modified = |path: &Path| fs::metadata(path).and_then(|m| m.modified()).ok();
    if src.is_file() && dst.is_file() && modified(src) > modified(dst) {
        move_path(src, dst)
    } else {
        remove_path(src)
    }
}

/// Union of two `{ "<key>": [ { "id": … }, … ] }` stores: everything in
/// `dst`, plus the entries of `src` whose id `dst` lacks.
fn merge_list_store(lock: &StateLock, src: &Path, dst: &Path, key: &str) -> Result<(), String> {
    let read = |path: &Path| -> Result<Value, String> {
        let bytes = fs::read(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
        serde_json::from_slice(&bytes).map_err(|e| format!("解析 {} 失败：{e}", path.display()))
    };
    let legacy = read(src)?;
    let mut merged = read(dst)?;
    let Some(list) = merged.get_mut(key).and_then(Value::as_array_mut) else {
        return Err(format!("{} 缺少 {key} 列表", dst.display()));
    };
    let id = |entry: &Value| entry.get("id").and_then(Value::as_str).map(str::to_owned);
    let known: std::collections::HashSet<String> = list.iter().filter_map(id).collect();
    for entry in legacy.get(key).and_then(Value::as_array).into_iter().flatten() {
        if id(entry).is_none_or(|entry_id| !known.contains(&entry_id)) {
            list.push(entry.clone());
        }
    }
    lock.write_json(dst, &merged)
}

fn same_contents(a: &Path, b: &Path) -> bool {
    const MAX_COMPARE: u64 = 64 * 1024 * 1024;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(ma), Ok(mb)) if ma.is_file() && mb.is_file() && ma.len() == mb.len() && ma.len() <= MAX_COMPARE => {
            matches!((fs::read(a), fs::read(b)), (Ok(x), Ok(y)) if x == y)
        }
        _ => false,
    }
}

/// Rename, falling back to copy + delete when the two directories are on
/// different file systems. The source is only removed once fully copied.
fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_tree(src, dst).map_err(|e| format!("迁移 {} 失败：{e}", src.display()))?;
    remove_path(src)
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    let file_type = fs::symlink_metadata(src)?.file_type();
    if file_type.is_symlink() {
        return Err(std::io::Error::other("跨文件系统时无法迁移符号链接"));
    }
    if !file_type.is_dir() {
        fs::copy(src, dst)?;
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        copy_tree(&entry.path(), &dst.join(entry.file_name()))?;
    }
    Ok(())
}

fn remove_path(path: &Path) -> Result<(), String> {
    let result = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    };
    result.map_err(|e| format!("删除 {} 失败：{e}", path.display()))
}

/// Remove a directory tree that should be empty by now. Never deletes files:
/// anything still inside (written after the move) keeps the directory and is
/// picked up by the next migration.
fn remove_empty_tree(dir: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove_empty_tree(&entry.path())?;
        }
    }
    fs::remove_dir(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("asv-migration-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn nothing_to_migrate() {
        let root = TestDir::new();
        let target = root.0.join("new");
        assert!(!migrate(&root.0.join("old"), &root.0.join("bm.json"), &target).unwrap());
        assert!(!target.exists());
    }

    #[test]
    fn moves_and_merges_into_the_app_dir_then_removes_the_old_one() {
        let root = TestDir::new();
        let legacy = root.0.join("old");
        let legacy_bookmarks = root.0.join("bm.json");
        let target = root.0.join("new");

        write(
            &legacy.join("recyclebin/manifest.json"),
            &json!({"version": 1, "items": [{"id": "a"}, {"id": "shared"}]}).to_string(),
        );
        write(&legacy.join("recyclebin/items/a.jsonl"), "old item");
        write(&legacy.join("pricing/settings.json"), "{\"online\":true}");
        write(&legacy.join("transfer/backups/1/x.json"), "backup");
        write(&legacy.join(LOCK_FILE), "");
        write(&legacy_bookmarks, &json!({"version": 1, "bookmarks": [{"id": "b1"}]}).to_string());

        write(
            &target.join("recyclebin/manifest.json"),
            &json!({"version": 1, "items": [{"id": "shared", "kept": true}, {"id": "c"}]}).to_string(),
        );
        write(&target.join("recyclebin/items/c.jsonl"), "new item");
        write(&target.join(BOOKMARKS_FILE), &json!({"version": 1, "bookmarks": [{"id": "b2"}]}).to_string());
        write(&target.join("stats-cache.json"), "{}");

        assert!(migrate(&legacy, &legacy_bookmarks, &target).unwrap());

        assert!(!legacy.exists());
        assert!(!legacy_bookmarks.exists());
        let ids = |value: Value, key: &str| -> Vec<String> {
            value[key].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_owned()).collect()
        };
        let manifest = read_json(&target.join("recyclebin/manifest.json"));
        assert_eq!(manifest["items"][0]["kept"], json!(true));
        assert_eq!(ids(manifest, "items"), ["shared", "c", "a"]);
        assert_eq!(ids(read_json(&target.join(BOOKMARKS_FILE)), "bookmarks"), ["b2", "b1"]);
        assert_eq!(fs::read_to_string(target.join("recyclebin/items/a.jsonl")).unwrap(), "old item");
        assert_eq!(fs::read_to_string(target.join("recyclebin/items/c.jsonl")).unwrap(), "new item");
        assert_eq!(fs::read_to_string(target.join("pricing/settings.json")).unwrap(), "{\"online\":true}");
        assert_eq!(fs::read_to_string(target.join("transfer/backups/1/x.json")).unwrap(), "backup");
        assert!(target.join("stats-cache.json").is_file());

        // Running again is a no-op.
        assert!(!migrate(&legacy, &legacy_bookmarks, &target).unwrap());
    }

    #[test]
    fn a_corrupt_store_stops_the_migration_without_losing_data() {
        let root = TestDir::new();
        let legacy = root.0.join("old");
        let target = root.0.join("new");
        write(&legacy.join("recyclebin/manifest.json"), "not json");
        write(&target.join("recyclebin/manifest.json"), &json!({"version": 1, "items": []}).to_string());

        assert!(migrate(&legacy, &root.0.join("bm.json"), &target).is_err());
        assert_eq!(fs::read_to_string(legacy.join("recyclebin/manifest.json")).unwrap(), "not json");
    }

    #[test]
    fn newer_copy_of_a_plain_file_wins() {
        let root = TestDir::new();
        let legacy = root.0.join("old");
        let target = root.0.join("new");
        write(&target.join("pricing/settings.json"), "target");
        std::thread::sleep(Duration::from_millis(20));
        write(&legacy.join("pricing/settings.json"), "legacy");

        assert!(migrate(&legacy, &root.0.join("bm.json"), &target).unwrap());
        assert_eq!(fs::read_to_string(target.join("pricing/settings.json")).unwrap(), "legacy");
        assert!(!legacy.exists());
    }
}
