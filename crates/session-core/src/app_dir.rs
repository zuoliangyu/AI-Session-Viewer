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
/// always removed.
pub(crate) fn write_json_cache<T: serde::Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let written = std::fs::File::create(&tmp)
        .map_err(|error| error.to_string())
        .and_then(|file| {
            let mut writer = std::io::BufWriter::with_capacity(256 * 1024, file);
            serde_json::to_writer(&mut writer, value).map_err(|error| error.to_string())?;
            writer.flush().map_err(|error| error.to_string())
        });
    let result = written.and_then(|()| {
        std::fs::rename(&tmp, path)
            .or_else(|_| std::fs::copy(&tmp, path).map(|_| ()))
            .map_err(|error| error.to_string())
    });
    let _ = std::fs::remove_file(&tmp);
    result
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
