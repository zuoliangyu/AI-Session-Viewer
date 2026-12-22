use std::fs;
use std::io::{BufRead, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use filetime::{set_file_mtime, FileTime};
use serde_json::Value;

use crate::provider::codex;

const META_SCAN_LINES: usize = 50;

/// What a rollout looked like when it was read. A rewrite is refused when it
/// no longer matches, because Codex appended to the file in the meantime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub modified: SystemTime,
}

impl FileStamp {
    pub fn of(path: &Path) -> Result<Self, String> {
        let metadata = fs::metadata(path).map_err(|e| e.to_string())?;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified().map_err(|e| e.to_string())?,
        })
    }

    fn ensure_unchanged(&self, path: &Path) -> Result<(), String> {
        if Self::of(path)? == *self {
            Ok(())
        } else {
            Err("会话文件在处理期间被修改（可能正在 Codex 中使用），未改动".to_string())
        }
    }
}

pub struct RolloutMetaInfo {
    pub path: PathBuf,
    pub provider: String,
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub session_meta_line_idx: usize,
    pub original_line: String,
    /// Taken before the file was read.
    pub stamp: FileStamp,
    /// `.jsonl.zst`: readable, but never rewritten in place.
    pub compressed: bool,
    pub has_encrypted_content: bool,
}

/// Every uncompressed `rollout-*.jsonl` under `dir`.
pub fn scan_session_dir(dir: &Path) -> Vec<PathBuf> {
    walk_rollouts(dir)
        .into_iter()
        .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("jsonl"))
        .collect()
}

/// Every compressed `rollout-*.jsonl.zst` under `dir` whose uncompressed twin
/// is not lying next to it (Codex prefers the plain file then).
pub fn scan_compressed_dir(dir: &Path) -> Vec<PathBuf> {
    walk_rollouts(dir)
        .into_iter()
        .filter(|path| codex::is_compressed_rollout(path) && !path.with_extension("").is_file())
        .collect()
}

fn walk_rollouts(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !dir.exists() {
        return out;
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(read) = fs::read_dir(&current) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.starts_with("rollout-") {
                out.push(path);
            }
        }
    }
    out
}

/// Parse a line as a `session_meta` record.
fn parse_session_meta(line: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(line.trim_start_matches('\u{feff}').trim()).ok()?;
    (value.get("type").and_then(Value::as_str) == Some("session_meta")).then_some(value)
}

fn payload_string(meta: &Value, key: &str) -> Option<String> {
    meta.get("payload")?
        .get(key)?
        .as_str()
        .map(ToString::to_string)
}

pub fn read_meta(path: &Path, scan_encrypted: bool) -> Option<RolloutMetaInfo> {
    let stamp = FileStamp::of(path).ok()?;
    let reader = codex::open_rollout(path).ok()?;

    let mut found: Option<(usize, String, Value)> = None;
    for (idx, line) in reader.lines().take(META_SCAN_LINES).enumerate() {
        let Ok(raw) = line else { continue };
        if let Some(value) = parse_session_meta(&raw) {
            found = Some((idx, raw, value));
            break;
        }
    }
    let (line_idx, original_line, meta) = found?;
    meta.get("payload")?;

    Some(RolloutMetaInfo {
        path: path.to_path_buf(),
        provider: payload_string(&meta, "model_provider").unwrap_or_default(),
        session_id: payload_string(&meta, "id"),
        cwd: payload_string(&meta, "cwd"),
        session_meta_line_idx: line_idx,
        original_line,
        stamp,
        compressed: codex::is_compressed_rollout(path),
        has_encrypted_content: scan_encrypted && contains_encrypted_content(path),
    })
}

/// Whether the rollout carries `encrypted_content` (reads the whole file).
pub fn contains_encrypted_content(path: &Path) -> bool {
    let needle = b"encrypted_content";
    let Ok(mut file) = codex::open_rollout(path) else {
        return false;
    };
    let mut buf = vec![0u8; 64 * 1024];
    let keep = needle.len() - 1;
    let mut tail: Vec<u8> = Vec::with_capacity(keep);
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => return false,
            Ok(n) => n,
            Err(_) => return false,
        };
        let mut chunk = Vec::with_capacity(tail.len() + n);
        chunk.extend_from_slice(&tail);
        chunk.extend_from_slice(&buf[..n]);
        if chunk.windows(needle.len()).any(|w| w == needle) {
            return true;
        }
        if chunk.len() > keep {
            tail = chunk[chunk.len() - keep..].to_vec();
        } else {
            tail = chunk;
        }
    }
}

/// Byte range of line `index`, without its line ending.
fn line_range(bytes: &[u8], index: usize) -> Option<Range<usize>> {
    let newline_after =
        |start: usize| bytes[start..].iter().position(|byte| *byte == b'\n').map(|at| start + at);
    let mut start = 0;
    for _ in 0..index {
        start = newline_after(start)? + 1;
    }
    if start >= bytes.len() {
        return None;
    }
    let mut end = newline_after(start).unwrap_or(bytes.len());
    if end > start && bytes[end - 1] == b'\r' {
        end -= 1;
    }
    Some(start..end)
}

/// `bytes` with the session_meta line of `meta` replaced; every other byte
/// (including CRLF line endings) stays as it is.
fn splice_meta_line(
    bytes: &[u8],
    meta: &RolloutMetaInfo,
    new_line: &str,
) -> Result<Vec<u8>, String> {
    let range = line_range(bytes, meta.session_meta_line_idx)
        .filter(|range| &bytes[range.clone()] == meta.original_line.as_bytes())
        .ok_or_else(|| "会话文件的 session_meta 行已变化，未改动".to_string())?;
    let mut out = Vec::with_capacity(bytes.len() - range.len() + new_line.len());
    out.extend_from_slice(&bytes[..range.start]);
    out.extend_from_slice(new_line.as_bytes());
    out.extend_from_slice(&bytes[range.end..]);
    Ok(out)
}

/// Swap the session_meta line of `meta` for `new_line` through a temporary
/// file, keeping permissions and (almost, see `restore_time_after_rewrite`)
/// the mtime. The size and mtime seen by [`read_meta`] are checked again right
/// before the rename.
fn replace_meta_line(meta: &RolloutMetaInfo, new_line: &str) -> Result<(), String> {
    if meta.compressed {
        return Err("压缩会话（.jsonl.zst）不支持改写".to_string());
    }
    let path = &meta.path;
    meta.stamp.ensure_unchanged(path)?;
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let content = splice_meta_line(&bytes, meta, new_line)?;
    let permissions = fs::metadata(path).map_err(|e| e.to_string())?.permissions();

    let temporary = temporary_beside(path)?;
    let result = write_new_file(&temporary, &content)
        .and_then(|()| {
            crate::state::restore_time_after_rewrite(&temporary, meta.stamp.modified);
            fs::set_permissions(&temporary, permissions).map_err(|e| e.to_string())
        })
        .and_then(|()| meta.stamp.ensure_unchanged(path))
        .and_then(|()| {
            fs::rename(&temporary, path).map_err(|e| format!("替换会话文件失败：{e}"))
        });
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// A unique name the session scanners ignore, on the same volume.
fn temporary_beside(path: &Path) -> Result<PathBuf, String> {
    path.parent()
        .map(|dir| dir.join(format!(".asv-write-{}.tmp", uuid::Uuid::new_v4())))
        .ok_or_else(|| "会话文件缺少上级目录".to_string())
}

/// Create `path` (which must not exist) with `content`; a half-written file is
/// removed again.
fn write_new_file(path: &Path, content: &[u8]) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    let result = file.write_all(content).and_then(|()| file.sync_all());
    drop(file);
    result.map_err(|e| {
        let _ = fs::remove_file(path);
        e.to_string()
    })
}

pub fn rewrite_session_meta_provider(
    meta: &RolloutMetaInfo,
    new_provider: &str,
) -> Result<(), String> {
    let mut value = parse_session_meta(&meta.original_line)
        .ok_or_else(|| "session_meta 行无法解析".to_string())?;
    let payload = value
        .get_mut("payload")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "session_meta 缺少 payload".to_string())?;
    payload.insert(
        "model_provider".into(),
        Value::String(new_provider.to_string()),
    );
    let new_line = serde_json::to_string(&value).map_err(|e| e.to_string())?;
    replace_meta_line(meta, &new_line)
}

/// Write a non-destructive clone of `meta`'s rollout to `dst`, rewriting only
/// the `session_meta` line so the copy carries a new `model_provider`, a new
/// `id` (and `session_id` when present). The conversation body is copied
/// verbatim — like the reference tool, this is a *shallow* clone: event rows
/// deeper in the file keep references to the original id, which is fine for
/// viewing/resume. A compressed source yields a plain `.jsonl` clone. `dst`
/// must not exist yet.
pub fn write_cloned_rollout(
    meta: &RolloutMetaInfo,
    dst: &Path,
    new_provider: &str,
    new_id: &str,
) -> Result<(), String> {
    let mut bytes = Vec::new();
    codex::open_rollout(&meta.path)?
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let mut value = parse_session_meta(&meta.original_line)
        .ok_or_else(|| "session_meta 行无法解析".to_string())?;
    let payload = value
        .get_mut("payload")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "session_meta 缺少 payload".to_string())?;
    payload.insert(
        "model_provider".into(),
        Value::String(new_provider.to_string()),
    );
    payload.insert("id".into(), Value::String(new_id.to_string()));
    if payload.contains_key("session_id") {
        payload.insert("session_id".into(), Value::String(new_id.to_string()));
    }
    let new_line = serde_json::to_string(&value).map_err(|e| e.to_string())?;
    let content = splice_meta_line(&bytes, meta, &new_line)?;
    // A source that grew while it was read may end in half a line.
    meta.stamp.ensure_unchanged(&meta.path)?;

    write_new_file(dst, &content)
        .map_err(|error| format!("写入副本 {} 失败：{error}", dst.display()))?;
    let _ = set_file_mtime(dst, FileTime::from_system_time(meta.stamp.modified));
    Ok(())
}

/// Put a backed-up `session_meta` line back. `current` is the rollout as it is
/// now; its line must still describe the same session. The file keeps its
/// current mtime: the original rewrite preserved it, so a different one means
/// the session was continued since.
pub fn restore_session_meta(
    current: &RolloutMetaInfo,
    line_idx: usize,
    original_line: &str,
) -> Result<(), String> {
    let original = parse_session_meta(original_line)
        .ok_or_else(|| "备份中的记录不是 session_meta".to_string())?;
    let original_id = payload_string(&original, "id");
    if original_id.is_none()
        || original_id != current.session_id
        || current.session_meta_line_idx != line_idx
    {
        return Err("文件中的 session_meta 与备份不是同一会话，未改动".to_string());
    }
    if current.original_line == original_line {
        return Ok(());
    }
    replace_meta_line(current, original_line)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("asv-rollout-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn rollout(&self, content: &str) -> PathBuf {
            let path = self.0.join("rollout-test.jsonl");
            fs::write(&path, content).unwrap();
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn meta_line(id: &str, provider: &str) -> String {
        format!(
            r#"{{"payload":{{"cwd":"/project","id":"{id}","model_provider":"{provider}"}},"type":"session_meta"}}"#
        )
    }

    #[test]
    fn rewrite_changes_only_the_meta_line_and_keeps_line_endings_and_mtime() {
        let dir = TestDir::new();
        let tail = "{\"type\":\"event_msg\"}\r\nnot json\n";
        let path = dir.rollout(&format!("{}\r\n{tail}", meta_line("s1", "old")));
        let meta = read_meta(&path, false).unwrap();
        rewrite_session_meta_provider(&meta, "new").unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            format!("{}\r\n{tail}", meta_line("s1", "new"))
        );
        // "old" and "new" are equally long: the time must tell caches that the
        // file changed, without moving the session in the lists.
        let modified = FileStamp::of(&path).unwrap().modified;
        let moved = modified.duration_since(meta.stamp.modified).unwrap();
        assert!(!moved.is_zero() && moved <= std::time::Duration::from_secs(2));
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn concurrent_append_refuses_the_rewrite() {
        let dir = TestDir::new();
        let path = dir.rollout(&format!("{}\n", meta_line("s1", "old")));
        let meta = read_meta(&path, false).unwrap();
        let appended = format!("{}\n{{\"type\":\"event_msg\"}}\n", meta_line("s1", "old"));
        fs::write(&path, &appended).unwrap();
        assert!(rewrite_session_meta_provider(&meta, "new").is_err());
        assert!(restore_session_meta(&meta, 0, &meta_line("s1", "older")).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), appended);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn restore_requires_the_same_session() {
        let dir = TestDir::new();
        let path = dir.rollout(&format!("{}\nbody\n", meta_line("s1", "new")));
        let meta = read_meta(&path, false).unwrap();
        assert!(restore_session_meta(&meta, 0, &meta_line("other", "old")).is_err());
        assert!(restore_session_meta(&meta, 1, &meta_line("s1", "old")).is_err());
        assert!(restore_session_meta(&meta, 0, "{\"type\":\"event_msg\"}").is_err());
        restore_session_meta(&meta, 0, &meta_line("s1", "old")).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            format!("{}\nbody\n", meta_line("s1", "old"))
        );
    }

    #[test]
    fn clone_never_overwrites_an_existing_file() {
        let dir = TestDir::new();
        let path = dir.rollout(&format!("{}\nbody\n", meta_line("s1", "old")));
        let meta = read_meta(&path, false).unwrap();
        let clone = dir.0.join("rollout-clone.jsonl");
        write_cloned_rollout(&meta, &clone, "new", "s2").unwrap();
        assert_eq!(
            fs::read_to_string(&clone).unwrap(),
            format!("{}\nbody\n", meta_line("s2", "new"))
        );
        assert!(write_cloned_rollout(&meta, &path, "new", "s3").is_err());
        assert!(path.is_file());
    }
}
