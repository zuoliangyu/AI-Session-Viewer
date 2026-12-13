use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::parser::path_encoder::get_projects_dir;
use crate::paths::is_single_normal_component;
use crate::persistence::{self, StateLock};
use crate::provider::codex;

/// Per-session metadata (alias + tags)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// The metadata file structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetadataFile {
    pub version: u32,
    pub sessions: HashMap<String, SessionMeta>,
}

impl Default for MetadataFile {
    fn default() -> Self {
        Self {
            version: 1,
            sessions: HashMap::new(),
        }
    }
}

/// Resolve the metadata file path for a given source and project. Claude
/// keeps one file per project directory and Codex one file in `CODEX_HOME`;
/// Grok, Oh My Pi, Gemini CLI and Antigravity keep one file per source in
/// the app config directory (`<config dir>/ai-session-viewer/metadata/<source>.json`),
/// so the tools' own data directories are never written to.
pub(crate) fn metadata_path(source: &str, project_id: &str) -> Option<PathBuf> {
    match source {
        "claude" => {
            resolve_claude_project_dir(project_id).map(|dir| dir.join(".session-viewer-meta.json"))
        }
        "codex" => {
            let codex_home = codex::get_sessions_dir()?.parent()?.to_path_buf();
            Some(codex_home.join(".session-viewer-meta.json"))
        }
        other if crate::sources::Source::parse(other).is_ok() => crate::app_dir::get_app_dir()
            .map(|dir| dir.join("metadata").join(format!("{other}.json"))),
        _ => None,
    }
}

/// Sources whose session metadata lives in one file for all projects.
fn is_single_file_source(source: &str) -> bool {
    source != "claude" && crate::sources::Source::parse(source).is_ok()
}

/// Reject session ids that could escape a project directory or otherwise be
/// abused to address arbitrary files on disk. Real session ids are UUIDs (or
/// codex thread ids); anything containing a path separator, `..`, NUL, or an
/// outright empty string is bogus and likely an attack.
pub fn validate_session_id(session_id: &str) -> Result<(), String> {
    if session_id.is_empty() {
        return Err("session_id is empty".to_string());
    }
    if session_id.len() > 256 {
        return Err("session_id is too long".to_string());
    }
    if session_id.contains('/')
        || session_id.contains('\\')
        || session_id.contains('\0')
        || session_id == "."
        || session_id == ".."
        || session_id.starts_with("..")
    {
        return Err(format!("invalid session_id: {}", session_id));
    }
    if !is_single_normal_component(session_id) {
        return Err(format!("invalid session_id: {}", session_id));
    }
    Ok(())
}

fn resolve_claude_project_dir(project_id: &str) -> Option<PathBuf> {
    crate::paths::resolve_claude_project_dir(project_id).ok()
}

/// Load metadata file; returns default if not found
pub fn load_metadata(source: &str, project_id: &str) -> MetadataFile {
    try_load_metadata(source, project_id).unwrap_or_else(|error| {
        eprintln!("[metadata] {error}");
        MetadataFile::default()
    })
}

pub(crate) fn try_load_metadata(source: &str, project_id: &str) -> Result<MetadataFile, String> {
    let path = match metadata_path(source, project_id) {
        Some(p) => p,
        None => return Ok(MetadataFile::default()),
    };
    persistence::read_json(&path)
}

/// All writers, including importers, edit the latest snapshot under one lock.
/// The callback must not call another persistence mutation (the lock is not reentrant).
pub(crate) fn edit_metadata(
    source: &str,
    project_id: &str,
    edit: impl FnOnce(&mut MetadataFile) -> Result<bool, String>,
) -> Result<(), String> {
    let lock = StateLock::acquire()?;
    let path = metadata_path(source, project_id)
        .ok_or_else(|| "Cannot resolve metadata path".to_string())?;
    let mut metadata = persistence::read_json(&path)?;
    if edit(&mut metadata)? {
        lock.write_json(&path, &metadata)?;
    }
    Ok(())
}

/// Update metadata for a single session
pub fn update_session_meta(
    source: &str,
    project_id: &str,
    session_id: &str,
    alias: Option<String>,
    tags: Vec<String>,
) -> Result<(), String> {
    edit_metadata(source, project_id, |meta| {
        if alias.is_none() && tags.is_empty() {
            Ok(meta.sessions.remove(session_id).is_some())
        } else {
            meta.sessions
                .insert(session_id.to_string(), SessionMeta { alias, tags });
            Ok(true)
        }
    })
}

/// Rename a chat session's alias by project path (used by /rename in ChatInput).
///
/// For Claude: encodes the project_path → encoded directory name, finds
/// `<projects>/<encoded>/<session_id>.jsonl`, and appends a custom-title record
/// the same way the metadata editor does. Existing tags are preserved.
///
/// For Codex: writes the alias to the global metadata file. Existing tags
/// are preserved.
///
/// Returns the encoded project_id used so callers can invalidate caches.
pub fn rename_chat_session(
    source: &str,
    project_path: &str,
    session_id: &str,
    new_alias: Option<&str>,
) -> Result<String, String> {
    // Reject any session_id that could escape the project directory before
    // it's joined into a filesystem path.
    validate_session_id(session_id)?;

    let trimmed = new_alias
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    match source {
        "claude" => {
            let encoded = crate::parser::path_encoder::encode_project_path(project_path);
            let projects_dir = crate::parser::path_encoder::get_projects_dir()
                .ok_or_else(|| "Cannot resolve Claude projects directory".to_string())?;
            let project_dir = projects_dir.join(&encoded);
            if !project_dir.is_dir() {
                return Err(format!(
                    "Claude project directory not found for path: {}",
                    project_path
                ));
            }
            let jsonl_path = project_dir.join(format!("{}.jsonl", session_id));
            if !jsonl_path.exists() {
                return Err(format!("Session file not found: {}", jsonl_path.display()));
            }
            edit_metadata("claude", &encoded, |meta| {
                crate::parser::jsonl::append_custom_title(
                    &jsonl_path,
                    session_id,
                    trimmed.as_deref(),
                )?;
                Ok(set_alias_preserving_tags(meta, session_id, None))
            })?;
            Ok(encoded)
        }
        "codex" => {
            edit_metadata("codex", project_path, |meta| {
                Ok(set_alias_preserving_tags(meta, session_id, trimmed))
            })?;
            Ok(project_path.to_string())
        }
        _ => Err(format!("Unknown source: {}", source)),
    }
}

impl MetadataFile {
    pub(crate) fn take_sessions(&mut self, ids: &[String]) -> HashMap<String, SessionMeta> {
        ids.iter().filter_map(|id| self.sessions.remove_entry(id)).collect()
    }

    pub(crate) fn restore_missing(&mut self, snapshot: &HashMap<String, SessionMeta>) -> bool {
        let before = self.sessions.len();
        for (id, session) in snapshot {
            self.sessions.entry(id.clone()).or_insert_with(|| session.clone());
        }
        self.sessions.len() != before
    }
}

/// Remove metadata for a single session
pub fn remove_session_meta(source: &str, project_id: &str, session_id: &str) -> Result<(), String> {
    edit_metadata(source, project_id, |meta| {
        Ok(meta.sessions.remove(session_id).is_some())
    })
}

fn set_alias_preserving_tags(
    meta: &mut MetadataFile,
    session_id: &str,
    alias: Option<String>,
) -> bool {
    let has_tags = meta
        .sessions
        .get(session_id)
        .is_some_and(|entry| !entry.tags.is_empty());
    if alias.is_none() && !has_tags {
        return meta.sessions.remove(session_id).is_some();
    }
    meta.sessions
        .entry(session_id.to_string())
        .or_default()
        .alias = alias;
    true
}

/// Relocation merges both stores under the same global lock, including removal
/// of the source, so an editor cannot write between the merge and the removal.
pub(crate) fn merge_metadata_files(lock: &StateLock, from: &Path, to: &Path) -> Result<(), String> {
    if from == to {
        return Ok(());
    }
    let source: MetadataFile = persistence::read_json(from)?;
    let mut target: MetadataFile = persistence::read_json(to)?;
    for (id, meta) in source.sessions {
        target.sessions.entry(id).or_insert(meta);
    }
    lock.write_json(to, &target)?;
    match fs::remove_file(from) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("移除旧元数据 {} 失败：{error}", from.display())),
    }
}

/// Get all unique tags used in a project (for autocomplete)
pub fn get_all_tags(source: &str, project_id: &str) -> Vec<String> {
    let meta = load_metadata(source, project_id);
    let mut tags: Vec<String> = meta
        .sessions
        .values()
        .flat_map(|s| s.tags.iter().cloned())
        .collect::<std::collections::HashSet<String>>()
        .into_iter()
        .collect();
    tags.sort();
    tags
}

/// Get tags for all projects across the given source.
/// Returns a map: project_id (encoded_name for Claude, "" for single-file
/// sources) → deduplicated sorted tags.
///
/// Performance: for Claude, this used to read each project's
/// `.session-viewer-meta.json` sequentially. With many projects (50+) the
/// cumulative IO latency could stall the search page mount for several
/// seconds. We now collect the encoded project names first and read the
/// metadata files in parallel via rayon — disk IO scales with the
/// available rayon thread count, which usually means a 4-8x speedup on
/// SSDs and even more on NVMe.
pub fn get_all_cross_project_tags(source: &str) -> HashMap<String, Vec<String>> {
    match source {
        "claude" => {
            let projects_dir = match get_projects_dir() {
                Some(d) if d.exists() => d,
                _ => return HashMap::new(),
            };

            let encoded_names: Vec<String> = match fs::read_dir(&projects_dir) {
                Ok(entries) => entries
                    .flatten()
                    .filter_map(|entry| {
                        let path = entry.path();
                        if !path.is_dir() {
                            return None;
                        }
                        path.file_name()
                            .and_then(|n| n.to_str())
                            .map(str::to_string)
                    })
                    .collect(),
                Err(_) => return HashMap::new(),
            };

            encoded_names
                .into_par_iter()
                .filter_map(|encoded_name| {
                    let tags = get_all_tags("claude", &encoded_name);
                    if tags.is_empty() {
                        None
                    } else {
                        Some((encoded_name, tags))
                    }
                })
                .collect()
        }
        source if is_single_file_source(source) => {
            // One file holds every session of the source, so there's nothing
            // to parallelize on this branch — one read either way.
            let tags = get_all_tags(source, "");
            let mut result = HashMap::new();
            if !tags.is_empty() {
                result.insert(String::new(), tags);
            }
            result
        }
        _ => HashMap::new(),
    }
}

/// Overlay user tags (and, for non-Claude sources, aliases) onto a session
/// list. Claude aliases come from the transcript's own custom-title record.
pub fn merge_into_sessions(
    source: &str,
    project_id: &str,
    sessions: &mut [crate::models::session::SessionIndexEntry],
) {
    let meta = load_metadata(source, project_id);
    for session in sessions {
        if let Some(sm) = meta.sessions.get(&session.session_id) {
            if source != "claude" {
                session.alias = sm.alias.clone();
            }
            if !sm.tags.is_empty() {
                session.tags = Some(sm.tags.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_removal_only_takes_matching_sessions_once() {
        let mut meta = MetadataFile::default();
        for id in ["a", "b", "other"] {
            meta.sessions.insert(id.into(), SessionMeta {
                alias: Some(id.into()),
                tags: vec!["tag".into()],
            });
        }
        let ids = ["a", "missing", "a", "b"].map(String::from);
        let removed = meta.take_sessions(&ids);
        assert_eq!(removed.len(), 2);
        assert_eq!(removed["b"].alias.as_deref(), Some("b"));
        assert_eq!(removed["a"].tags, ["tag"]);
        assert!(meta.take_sessions(&ids).is_empty());
        assert_eq!(meta.sessions.len(), 1);
        assert!(meta.sessions.contains_key("other"));
    }

    #[test]
    fn read_only_sources_store_metadata_in_the_app_dir() {
        let Some(app_dir) = crate::app_dir::get_app_dir() else {
            return;
        };
        for source in ["grok", "omp", "gemini", "antigravity"] {
            assert!(is_single_file_source(source));
            assert_eq!(
                metadata_path(source, "any-project"),
                Some(app_dir.join("metadata").join(format!("{source}.json"))),
                "{source}"
            );
        }
        assert!(is_single_file_source("codex"));
        assert!(!is_single_file_source("claude"));
        assert!(!is_single_file_source("unknown"));
        assert_eq!(metadata_path("unknown", ""), None);
    }
}
