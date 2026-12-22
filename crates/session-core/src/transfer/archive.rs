//! Archive format shared by export and import.
//!
//! ```text
//! manifest.json                     – written last; describes everything below
//! files/<source>/<relative path>    – raw files, relative to the source root
//! extras/codex/threads.jsonl        – Codex `threads` rows (state_5.sqlite)
//! extras/codex/session_index.jsonl  – Codex Desktop thread names
//! extras/<source>/viewer-meta.json  – Viewer aliases/tags (Codex, Gemini CLI)
//! extras/bookmarks.json             – Viewer bookmarks of exported sessions
//! ```
//!
//! Source roots: Claude `~/.claude/projects`, Codex `$CODEX_HOME`, Grok
//! `~/.grok/sessions`, OMP sessions dir, Gemini CLI `~/.gemini/tmp`,
//! Antigravity `~/.gemini`. Relative paths always use `/`.
//!
//! Antigravity is export-only: see [`ANTIGRAVITY_IMPORT_REASON`].

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bookmarks::Bookmark;
use crate::paths::SessionSourceKind;
use crate::provider::{codex, gemini, grok, omp};

pub const FORMAT: &str = "ai-session-viewer-archive";
/// The newest archive version this build reads.
///
/// - 1: plain transcripts only.
/// - 2: may contain compressed Codex rollouts (`.jsonl.zst`), which version 1
///   readers reject. Archives without any are still written as version 1, so
///   older apps can import them; for version 2 they ask to be upgraded.
pub const VERSION: u32 = 2;
const PLAIN_VERSION: u32 = 1;

/// The lowest version that describes `sources`.
pub fn version_for(sources: &[ManifestSource]) -> u32 {
    let compressed = sources
        .iter()
        .flat_map(|source| &source.projects)
        .flat_map(|project| &project.sessions)
        .any(|session| codex::is_compressed_rollout(Path::new(&session.primary)));
    if compressed {
        VERSION
    } else {
        PLAIN_VERSION
    }
}
pub const MANIFEST: &str = "manifest.json";
pub const CODEX_THREADS: &str = "extras/codex/threads.jsonl";
pub const CODEX_SESSION_INDEX: &str = "extras/codex/session_index.jsonl";
pub const CODEX_VIEWER_META: &str = "extras/codex/viewer-meta.json";
pub const GEMINI_VIEWER_META: &str = "extras/gemini/viewer-meta.json";
pub const GROK_VIEWER_META: &str = "extras/grok/viewer-meta.json";
pub const OMP_VIEWER_META: &str = "extras/omp/viewer-meta.json";
/// Only a backup, like the Antigravity sessions themselves.
pub const ANTIGRAVITY_VIEWER_META: &str = "extras/antigravity/viewer-meta.json";
pub const BOOKMARKS: &str = "extras/bookmarks.json";

/// Shown wherever an Antigravity archive could be imported.
pub const ANTIGRAVITY_IMPORT_REASON: &str = "Antigravity 只支持导出备份，不支持导入：它的会话除了转录文件，还登记在 Antigravity 自己正在使用的数据库（conversation_summaries.db）和 conversations 目录里，这些是它的内部格式，外部写入可能损坏它的数据；只放回转录文件的话，agy --resume 和 IDE 都找不到这些会话。导出的备份可以用来存档，或解压后查看转录内容。";

/// Parse a source of the archive format. Unlike [`SessionSourceKind::parse`]
/// this also accepts Gemini CLI and Antigravity.
pub fn transfer_kind(source: &str) -> Result<SessionSourceKind, String> {
    match source {
        gemini::SOURCE => Ok(SessionSourceKind::Gemini),
        crate::provider::antigravity::SOURCE => Ok(SessionSourceKind::Antigravity),
        other => SessionSourceKind::parse(other),
    }
}

/// Whether sessions of `kind` can be imported.
pub fn importable(kind: SessionSourceKind) -> bool {
    kind != SessionSourceKind::Antigravity
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub app_version: String,
    pub created_at: String,
    pub host_os: String,
    pub file_count: u64,
    pub total_bytes: u64,
    pub sources: Vec<ManifestSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestSource {
    pub source: String,
    pub projects: Vec<ManifestProject>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestProject {
    /// Project id on the exporting machine (Claude: encoded dir name; others: cwd
    /// or a virtual bucket id).
    pub id: String,
    pub name: String,
    /// Real project directory on the exporting machine; `None` for virtual
    /// buckets, which cannot be remapped.
    pub path: Option<String>,
    pub sessions: Vec<ManifestSession>,
    /// Project-level files that belong to no single session (Claude memory,
    /// sessions-index.json, viewer metadata).
    #[serde(default)]
    pub files: Vec<ManifestFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestSession {
    pub id: String,
    /// Relative path of the file the providers list (and bookmarks point at).
    pub primary: String,
    /// Every file of the session, including `primary`.
    pub files: Vec<ManifestFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestFile {
    pub path: String,
    pub size: u64,
    /// Unix seconds. Restored on import so lists keep their order.
    #[serde(default)]
    pub mtime: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedBookmark {
    pub source: String,
    /// `primary` of the bookmarked session.
    pub primary: String,
    pub bookmark: Bookmark,
}

pub fn entry_name(source: &str, rel: &str) -> String {
    format!("files/{source}/{rel}")
}

pub fn host_os() -> &'static str {
    std::env::consts::OS
}

/// Root directory every relative path of `source` is resolved against.
pub fn source_root(kind: SessionSourceKind) -> Option<PathBuf> {
    match kind {
        SessionSourceKind::Claude => crate::parser::path_encoder::get_projects_dir(),
        SessionSourceKind::Codex => codex::get_sessions_dir()?.parent().map(Path::to_path_buf),
        SessionSourceKind::Grok => grok::get_sessions_dir(),
        SessionSourceKind::Omp => omp::get_sessions_dir(),
        SessionSourceKind::Gemini => gemini::get_sessions_dir(),
        SessionSourceKind::Antigravity => gemini::gemini_home(),
    }
}

/// `/`-joined path of `path` below `root`, or `None` if it is not below it.
pub fn relative_to(root: &Path, path: &Path) -> Option<String> {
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

fn valid_segment(segment: &str) -> bool {
    if segment.is_empty() || segment == "." || segment == ".." {
        return false;
    }
    if segment.contains(['/', '\\', '\0']) {
        return false;
    }
    // Names Windows cannot store would fail later with a confusing error.
    !(cfg!(windows) && segment.contains(['<', '>', ':', '"', '|', '?', '*']))
}

/// Split and validate an archive-relative path. Rejects absolute paths, `..`,
/// drive prefixes and separators inside segments, so a crafted manifest can
/// never address a file outside the source root.
pub fn split_rel(rel: &str) -> Result<Vec<&str>, String> {
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.iter().all(|part| valid_segment(part)) {
        Ok(parts)
    } else {
        Err(format!("归档包含非法路径：{rel}"))
    }
}

/// Validate the layout of a file path inside the source root.
pub fn validate_layout(kind: SessionSourceKind, rel: &str) -> Result<(), String> {
    let parts = split_rel(rel)?;
    let ok = match kind {
        SessionSourceKind::Claude => parts.len() >= 2,
        SessionSourceKind::Codex => {
            parts.len() >= 2
                && matches!(parts[0], "sessions" | "archived_sessions")
                && parts.last().is_some_and(|name| codex::is_rollout_name(name))
        }
        SessionSourceKind::Grok => parts.len() >= 3,
        SessionSourceKind::Omp => !parts.is_empty(),
        // `<project>/chats/session-*.jsonl` (or a legacy `.json`).
        SessionSourceKind::Gemini => {
            parts.len() == 3 && parts[1] == "chats" && gemini::is_session_file_name(parts[2])
        }
        // `antigravity*/brain/<id>/…` or `antigravity*/annotations/<id>.pbtxt`.
        SessionSourceKind::Antigravity => {
            parts.len() >= 3
                && parts[0].starts_with("antigravity")
                && matches!(parts[1], "brain" | "annotations")
        }
    };
    if ok {
        Ok(())
    } else {
        Err(format!("归档路径与 {} 的目录结构不符：{rel}", source_name(kind)))
    }
}

pub fn source_name(kind: SessionSourceKind) -> &'static str {
    kind.as_str()
}

/// Split a Windows verbatim prefix (`\\?\C:\…`, `\\?\UNC\server\…`) off a
/// path: `(prefix, path in its plain form)`. Codex stores some paths verbatim.
fn split_verbatim(path: &str) -> (&'static str, std::borrow::Cow<'_, str>) {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        (r"\\?\UNC\", format!(r"\\{rest}").into())
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        (r"\\?\", rest.into())
    } else {
        ("", path.into())
    }
}

fn is_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with(r"\\") || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
}

/// Replace the `from` directory prefix of `value` with `to`. Only whole path
/// components match (`/a/b` maps `/a/b/c` but not `/a/bc`); Windows paths
/// match case-insensitively and with or without a verbatim prefix. The
/// remainder's separators follow the style of `to`, so Windows ↔ Unix moves
/// stay valid.
pub fn remap_path(value: &str, from: &str, to: &str) -> Option<String> {
    let (verbatim, plain) = split_verbatim(value);
    let (_, from) = split_verbatim(from);
    let from = trim_separators(&from);
    let head = plain.get(..from.len())?;
    // Windows tools disagree on separators too (`C:/a` in ~/.claude.json).
    let matches = if is_windows_path(from) {
        head.chars().zip(from.chars()).all(|(a, b)| {
            a.eq_ignore_ascii_case(&b) || (matches!(a, '/' | '\\') && matches!(b, '/' | '\\'))
        })
    } else {
        head == from
    };
    let rest = &plain[from.len()..];
    if !matches || !(rest.is_empty() || rest.starts_with(['/', '\\'])) {
        return None;
    }
    let windows_style = to.contains('\\') && !to.contains('/');
    let rest = if windows_style {
        rest.replace('/', "\\")
    } else {
        rest.replace('\\', "/")
    };
    let to = trim_separators(to);
    // Keep Codex's verbatim form when the new location is a drive path too.
    let prefix = if !verbatim.is_empty() && is_windows_path(to) && !to.starts_with(r"\\") {
        r"\\?\"
    } else {
        ""
    };
    Some(format!("{prefix}{to}{rest}"))
}

fn trim_separators(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed.ends_with(':') {
        path // keep `/` and `C:\` intact
    } else {
        trimmed
    }
}

/// A path rewrite applied to the cwd fields of imported transcripts.
#[derive(Debug, Clone)]
pub struct Remap {
    pub from: String,
    pub to: String,
}

impl Remap {
    pub fn apply(&self, value: &str) -> Option<String> {
        remap_path(value, &self.from, &self.to)
    }

    /// Quick pre-check so unaffected lines are copied byte-for-byte.
    pub fn needle(&self) -> String {
        let (_, plain) = split_verbatim(&self.from);
        let from = trim_separators(&plain);
        // Drive letters differ in case between tools; skip `C:` in the filter.
        let from = if is_windows_path(from) && !from.starts_with(r"\\") {
            &from[2..]
        } else {
            from
        };
        let escaped = serde_json::to_string(from).unwrap_or_default();
        escaped.trim_matches('"').to_string()
    }
}

/// Keys whose value is a working directory or a list of workspace roots:
/// Claude/OMP rows (`cwd`), Grok summaries (`info.cwd`), and Codex
/// `session_meta` / `turn_context` / `thread_settings` / `world_state`.
const PATH_KEYS: &[&str] = &["cwd", "workspace_roots", "runtime_workspace_roots"];

/// Subtrees that are conversation history (message bodies, tool calls and
/// their output): paths quoted there stay as they were.
const HISTORY_KEYS: &[&str] = &[
    "message",
    "content",
    "text",
    "input",
    "output",
    "arguments",
    "toolUseResult",
    "base_instructions",
];

fn remap_string(value: &mut String, remap: &Remap) -> bool {
    match remap.apply(value) {
        Some(next) if next != *value => {
            *value = next;
            true
        }
        _ => false,
    }
}

/// Codex `world_state` describes the workspace as XML
/// (`<workspace_roots><root>…</root></workspace_roots>`); remap each root.
fn remap_xml_roots(xml: &mut String, remap: &Remap) -> bool {
    const OPEN: &str = "<root>";
    const CLOSE: &str = "</root>";
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml.as_str();
    let mut changed = false;
    while let Some(start) = rest.find(OPEN) {
        let body = start + OPEN.len();
        let Some(len) = rest[body..].find(CLOSE) else {
            break;
        };
        out.push_str(&rest[..body]);
        let mut root = rest[body..body + len].to_string();
        changed |= remap_string(&mut root, remap);
        out.push_str(&root);
        rest = &rest[body + len..];
    }
    if changed {
        out.push_str(rest);
        *xml = out;
    }
    changed
}

/// Rewrite the working-directory fields the supported CLIs persist (see
/// [`PATH_KEYS`]) wherever they appear in a row, so resume and listings follow
/// the new location. Message bodies are history and stay untouched.
pub fn rewrite_cwd_fields(value: &mut Value, remap: &Remap) -> bool {
    let mut changed = false;
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                let key = key.as_str();
                if HISTORY_KEYS.contains(&key) {
                    continue;
                }
                if PATH_KEYS.contains(&key) {
                    match child {
                        Value::String(path) => changed |= remap_string(path, remap),
                        Value::Array(items) => {
                            for item in items {
                                if let Value::String(path) = item {
                                    changed |= remap_string(path, remap);
                                }
                            }
                        }
                        _ => changed |= rewrite_cwd_fields(child, remap),
                    }
                } else if key == "filesystem" {
                    if let Value::String(xml) = child {
                        changed |= remap_xml_roots(xml, remap);
                    }
                } else {
                    changed |= rewrite_cwd_fields(child, remap);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                changed |= rewrite_cwd_fields(item, remap);
            }
        }
        _ => {}
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_kinds_include_read_only_sources() {
        assert_eq!(transfer_kind("gemini"), Ok(SessionSourceKind::Gemini));
        assert_eq!(transfer_kind("antigravity"), Ok(SessionSourceKind::Antigravity));
        assert_eq!(transfer_kind("claude"), Ok(SessionSourceKind::Claude));
        assert!(transfer_kind("nope").is_err());
        // Fork and the write paths still reject them.
        assert!(SessionSourceKind::parse("gemini").is_err());
        assert!(importable(SessionSourceKind::Gemini));
        assert!(!importable(SessionSourceKind::Antigravity));
    }

    #[test]
    fn gemini_and_antigravity_layouts() {
        let gemini = SessionSourceKind::Gemini;
        assert!(validate_layout(gemini, "proj/chats/session-2026-11-29T09-44-abcd.jsonl").is_ok());
        assert!(validate_layout(gemini, "proj/chats/session-old.json").is_ok());
        assert!(validate_layout(gemini, "proj/logs.json").is_err());
        assert!(validate_layout(gemini, "proj/chats/nested/session-x.jsonl").is_err());
        assert!(validate_layout(gemini, "../chats/session-x.jsonl").is_err());

        let agy = SessionSourceKind::Antigravity;
        assert!(validate_layout(agy, "antigravity-cli/brain/id/.system_generated/logs/transcript_full.jsonl").is_ok());
        assert!(validate_layout(agy, "antigravity/annotations/id.pbtxt").is_ok());
        assert!(validate_layout(agy, "antigravity/conversation_summaries.db").is_err());
        assert!(validate_layout(agy, "settings.json").is_err());
    }

    #[test]
    fn remap_matches_whole_components_and_converts_separators() {
        assert_eq!(
            remap_path("C:\\Users\\a\\proj\\sub", "C:\\Users\\a\\proj", "/home/b/proj").as_deref(),
            Some("/home/b/proj/sub")
        );
        assert_eq!(
            remap_path("/Users/a/proj", "/Users/a/proj/", "D:\\work\\proj").as_deref(),
            Some("D:\\work\\proj")
        );
        assert_eq!(remap_path("/Users/a/project", "/Users/a/proj", "/x"), None);
    }

    #[test]
    fn remap_handles_verbatim_and_drive_case() {
        // Codex SQLite stores verbatim paths; the rollout header does not.
        assert_eq!(
            remap_path(r"\\?\C:\Users\a\proj", r"C:\Users\a\proj", r"D:\work\proj").as_deref(),
            Some(r"\\?\D:\work\proj")
        );
        assert_eq!(
            remap_path(r"c:\users\a\proj\src", r"C:\Users\a\proj", "/home/b/proj").as_deref(),
            Some("/home/b/proj/src")
        );
        assert_eq!(
            remap_path(r"\\?\C:\Users\a\proj", r"C:\Users\a\proj", "/home/b/proj").as_deref(),
            Some("/home/b/proj")
        );
        assert_eq!(remap_path("/Users/A/proj", "/Users/a/proj", "/x"), None);
        assert_eq!(
            remap_path("C:/Users/a/proj/src", r"C:\Users\a\proj", r"D:\work\proj").as_deref(),
            Some(r"D:\work\proj\src")
        );
        let remap = Remap {
            from: r"C:\Users\a\proj".into(),
            to: "/x".into(),
        };
        assert_eq!(remap.needle(), r"\\Users\\a\\proj");
    }

    #[test]
    fn rejects_escaping_paths() {
        assert!(split_rel("../etc/passwd").is_err());
        assert!(split_rel("/abs").is_err());
        assert!(split_rel("a\\..\\b").is_err());
        assert!(split_rel("proj/sess.jsonl").is_ok());
        assert!(validate_layout(SessionSourceKind::Codex, "sessions/2026/01/01/x.jsonl").is_err());
        assert!(validate_layout(
            SessionSourceKind::Codex,
            "sessions/2026/01/01/rollout-x.jsonl"
        )
        .is_ok());
        assert!(validate_layout(
            SessionSourceKind::Codex,
            "archived_sessions/rollout-x.jsonl.zst"
        )
        .is_ok());
        assert!(validate_layout(SessionSourceKind::Codex, "sessions/rollout-x.zst").is_err());
        assert!(validate_layout(SessionSourceKind::Codex, "auth.json").is_err());
    }

    #[test]
    fn only_archives_with_compressed_rollouts_need_the_new_version() {
        let source = |primary: &str| ManifestSource {
            source: "codex".to_string(),
            projects: vec![ManifestProject {
                id: "/p".to_string(),
                name: "p".to_string(),
                path: Some("/p".to_string()),
                sessions: vec![ManifestSession {
                    id: "a".to_string(),
                    primary: primary.to_string(),
                    files: Vec::new(),
                }],
                files: Vec::new(),
            }],
        };
        let plain = "sessions/2026/01/01/rollout-x.jsonl";
        assert_eq!(version_for(&[source(plain)]), 1);
        assert_eq!(version_for(&[source(plain), source(&format!("{plain}.zst"))]), 2);
    }

    #[test]
    fn rewrites_known_cwd_fields_only() {
        let remap = Remap {
            from: "/old".into(),
            to: "/new".into(),
        };
        let mut row = serde_json::json!({
            "cwd": "/old/a",
            "payload": { "cwd": "/old" },
            "message": { "content": "/old/a stays" }
        });
        assert!(rewrite_cwd_fields(&mut row, &remap));
        assert_eq!(row["cwd"], "/new/a");
        assert_eq!(row["payload"]["cwd"], "/new");
        assert_eq!(row["message"]["content"], "/old/a stays");

        // Newer Codex rollouts also record workspace roots and thread settings.
        let mut meta = serde_json::json!({
            "type": "session_meta",
            "payload": { "cwd": "/old", "runtime_workspace_roots": ["/old", "/elsewhere"] }
        });
        assert!(rewrite_cwd_fields(&mut meta, &remap));
        assert_eq!(meta["payload"]["runtime_workspace_roots"], serde_json::json!(["/new", "/elsewhere"]));
        let mut settings = serde_json::json!({
            "type": "event_msg",
            "payload": { "thread_settings": { "cwd": "/old/x", "runtime_workspace_roots": ["/old/x"] } }
        });
        assert!(rewrite_cwd_fields(&mut settings, &remap));
        assert_eq!(settings["payload"]["thread_settings"]["cwd"], "/new/x");
        let mut world = serde_json::json!({
            "type": "world_state",
            "payload": { "state": { "environments": {
                "environments": { "local": { "cwd": "/old" } },
                "filesystem": "<filesystem><workspace_roots><root>/old</root><root>/oldish</root></workspace_roots></filesystem>"
            } } }
        });
        assert!(rewrite_cwd_fields(&mut world, &remap));
        let env = &world["payload"]["state"]["environments"];
        assert_eq!(env["environments"]["local"]["cwd"], "/new");
        assert_eq!(
            env["filesystem"],
            "<filesystem><workspace_roots><root>/new</root><root>/oldish</root></workspace_roots></filesystem>"
        );
        // The injected environment context of a user turn is history.
        let mut turn = serde_json::json!({
            "type": "response_item",
            "payload": { "content": [{ "text": "<cwd>/old</cwd>" }] }
        });
        assert!(!rewrite_cwd_fields(&mut turn, &remap));
    }
}
