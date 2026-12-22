use std::path::{Path, PathBuf};

/// The app's data directory: `<config dir>/ai-session-viewer`
/// (`%APPDATA%\ai-session-viewer` on Windows, `~/.config/ai-session-viewer`
/// on Linux, `~/Library/Application Support/ai-session-viewer` on macOS).
/// Data from the pre-rename `~/.claude-code-viewer` is moved here at startup
/// by [`crate::legacy_migration`].
pub fn get_app_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("ai-session-viewer"))
}

/// `<app dir>/<name>`, creating the directory. Holds rebuildable caches.
pub(crate) fn cache_file(name: &str) -> Option<PathBuf> {
    let dir = get_app_dir()?;
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join(name))
}

/// Read a JSON cache file, streaming (caches reach tens of MB). `None` when
/// the file is missing or does not parse; callers then rebuild.
pub(crate) fn read_json_cache<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let file = std::fs::File::open(path).ok()?;
    serde_json::from_reader(std::io::BufReader::with_capacity(256 * 1024, file)).ok()
}

/// Write a JSON cache file through a temporary file so readers never see a
/// half-written cache. When the rename fails (e.g. the target is locked on
/// Windows) the content is copied over instead; the temporary file is
/// always removed. Its name is unique, so concurrent writers (threads, or the
/// desktop app next to the web server) never write into the same file.
pub(crate) fn write_json_cache<T: serde::Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    use std::io::Write;
    let name = path
        .file_name()
        .ok_or("Missing cache file name")?
        .to_string_lossy()
        .into_owned();
    remove_abandoned_temporaries(path, &name);
    let tmp = path.with_file_name(format!("{name}.{}.tmp", uuid::Uuid::new_v4()));
    let written = std::fs::File::create(&tmp)
        .map_err(|error| error.to_string())
        .and_then(|file| {
            let mut writer = std::io::BufWriter::with_capacity(256 * 1024, file);
            serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
            writer.flush().map_err(|error| error.to_string())
        });
    let result = written.and_then(|()| {
        // One at a time: two fallback copies must not interleave.
        static PUBLISH: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _guard = PUBLISH.lock();
        std::fs::rename(&tmp, path)
            .or_else(|_| std::fs::copy(&tmp, path).map(|_| ()))
            .map_err(|error| error.to_string())
    });
    let _ = std::fs::remove_file(&tmp);
    result
}

/// Drop temporary files a process left behind by exiting in the middle of a
/// cache write. Recent ones may still belong to a running writer.
fn remove_abandoned_temporaries(path: &Path, name: &str) {
    const ABANDONED_AFTER: std::time::Duration = std::time::Duration::from_secs(60 * 60);
    let Some(entries) = path.parent().and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return;
    };
    let prefix = format!("{name}.");
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if !file_name.starts_with(&prefix) || !file_name.ends_with(".tmp") {
            continue;
        }
        let abandoned = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > ABANDONED_AFTER);
        if abandoned {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub fn get_recyclebin_dir() -> Option<PathBuf> {
    get_app_dir().map(|d| d.join("recyclebin"))
}

pub fn get_recyclebin_items_dir() -> Option<PathBuf> {
    get_recyclebin_dir().map(|d| d.join("items"))
}

pub fn get_recyclebin_manifest_path() -> Option<PathBuf> {
    get_recyclebin_dir().map(|d| d.join("manifest.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_cache_writes_never_mix() {
        let dir = std::env::temp_dir().join(format!("asv-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cache.json");
        let abandoned = dir.join("cache.json.old.tmp");
        std::fs::write(&abandoned, "half").unwrap();
        filetime::set_file_mtime(
            &abandoned,
            filetime::FileTime::from_unix_time(1_700_000_000, 0),
        )
        .unwrap();

        let writers: Vec<_> = (0..8u32)
            .map(|value| {
                let path = path.clone();
                // Whether a write wins or loses the rename is irrelevant here.
                std::thread::spawn(move || {
                    let _ = write_json_cache(&path, &vec![value; 20_000]);
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }

        let cached: Vec<u32> = read_json_cache(&path).unwrap();
        assert_eq!(cached.len(), 20_000);
        assert!(cached.iter().all(|value| *value == cached[0]));
        let left = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(left, 1, "temporary files are removed");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
