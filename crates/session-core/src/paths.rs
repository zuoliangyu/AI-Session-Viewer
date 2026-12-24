//! Path-validation helpers shared between Tauri commands and the web server.
//!
//! Every API entry that accepts a user-supplied session file path *must* run
//! it through [`validate_session_file`] before reading or modifying the file.
//! The validation rejects:
//!   - non-existent or non-`.jsonl` paths (Codex also has `.jsonl.zst`)
//!   - paths outside the source's allowed root
//!     (`~/.claude/projects/`, `$CODEX_HOME/sessions/` or
//!     `$CODEX_HOME/archived_sessions/`, or `~/.grok/sessions/`)
//!   - paths with the wrong layout (e.g. a Codex rollout file not under
//!     `<year>/<month>/<day>/`)
//!
//! Both backends call into here so neither one can drift past the other.
//! Without this, a path like `~/.ssh/id_rsa` could be passed in and acted on.

use std::path::{Component, Path, PathBuf};

use crate::parser::path_encoder::get_projects_dir;
use crate::provider::antigravity;
use crate::provider::codex;
use crate::provider::gemini;
use crate::provider::grok;
use crate::provider::omp;

/// A writable session source (fork and transfer only handle these; the
/// read-only Gemini CLI and Antigravity are rejected as unknown).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionSourceKind {
    Claude,
    Codex,
    Grok,
    Omp,
    /// Known only to session transfer (`transfer::archive::transfer_kind`);
    /// [`SessionSourceKind::parse`], used by fork and the write paths, never
    /// returns it.
    Gemini,
    /// Transfer only, and export only — see `transfer::archive`.
    Antigravity,
}

impl SessionSourceKind {
    pub fn parse(source: &str) -> Result<Self, String> {
        crate::sources::Source::parse(source)
            .ok()
            .and_then(crate::sources::Source::writable_kind)
            .ok_or_else(|| format!("Unknown source: {}", source))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Grok => "grok",
            Self::Omp => "omp",
            Self::Gemini => gemini::SOURCE,
            Self::Antigravity => antigravity::SOURCE,
        }
    }
}

/// A path without the Windows verbatim prefix (`\\?\C:\…` → `C:\…`,
/// `\\?\UNC\server\…` → `\\server\…`) that `canonicalize` adds. Everything
/// stored in an index or sent to the UI uses this form, so the same file is
/// never known under two spellings.
pub(crate) fn strip_verbatim(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Whether `value` is exactly one plain path component (no separators,
/// `..`, roots or prefixes) — the shape of project and session ids.
pub fn is_single_normal_component(value: &str) -> bool {
    let mut components = Path::new(value).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

/// The canonical directory of a Claude project id (an encoded directory name
/// directly under `~/.claude/projects/`).
pub fn resolve_claude_project_dir(project_id: &str) -> Result<PathBuf, String> {
    if !is_single_normal_component(project_id) {
        return Err(format!("Invalid project id: {}", project_id));
    }
    let base = canonical_claude_root()?;
    let candidate = base.join(project_id);
    if !candidate.exists() {
        return Err(format!("Project directory not found: {}", project_id));
    }
    let canonical = candidate
        .canonicalize()
        .map_err(|e| format!("Failed to resolve project directory: {}", e))?;
    if !canonical.is_dir() {
        return Err(format!("Project directory not found: {}", project_id));
    }
    let relative = canonical
        .strip_prefix(&base)
        .map_err(|_| format!("Invalid project id: {}", project_id))?;
    if relative.components().count() != 1 {
        return Err(format!("Invalid project id: {}", project_id));
    }
    Ok(canonical)
}

fn canonicalize_dir(path: PathBuf, label: &str) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("Failed to resolve {}: {}", label, e))?;
    if !canonical.is_dir() {
        return Err(format!("{} is not a directory", label));
    }
    Ok(canonical)
}

fn canonical_claude_root() -> Result<PathBuf, String> {
    let path =
        get_projects_dir().ok_or_else(|| "Could not find Claude projects directory".to_string())?;
    canonicalize_dir(path, "Claude projects directory")
}

fn canonical_codex_root() -> Result<PathBuf, String> {
    let path = codex::get_sessions_dir()
        .ok_or_else(|| "Could not find Codex sessions directory".to_string())?;
    canonicalize_dir(path, "Codex sessions directory")
}

fn canonical_codex_archived_root() -> Option<PathBuf> {
    let root = codex::get_sessions_dir()?
        .parent()?
        .join("archived_sessions");
    root.canonicalize().ok().filter(|path| path.is_dir())
}

fn canonical_grok_root() -> Result<PathBuf, String> {
    let path = grok::get_sessions_dir()
        .ok_or_else(|| "Could not find Grok sessions directory".to_string())?;
    canonicalize_dir(path, "Grok sessions directory")
}

fn canonical_omp_root() -> Result<PathBuf, String> {
    let path = omp::get_sessions_dir()
        .ok_or_else(|| "Could not find OMP sessions directory".to_string())?;
    canonicalize_dir(path, "OMP sessions directory")
}

fn validate_claude_layout(path: &Path, base: &Path) -> Result<(), String> {
    let relative = path
        .strip_prefix(base)
        .map_err(|_| "Session file is outside the Claude projects directory".to_string())?;
    if relative.components().count() != 2 {
        return Err("Claude session file must live directly under a project directory".to_string());
    }
    Ok(())
}

fn validate_codex_layout(
    path: &Path,
    base: Option<&Path>,
    archived: Option<&Path>,
) -> Result<(), String> {
    let relative = if let Some(relative) = base.and_then(|root| path.strip_prefix(root).ok()) {
        if relative.components().count() != 4 {
            return Err(
                "Codex session file must live under sessions/<year>/<month>/<day>/".to_string(),
            );
        }
        relative
    } else if let Some(archived_root) = archived {
        path.strip_prefix(archived_root)
            .map_err(|_| "Session file is outside the Codex sessions directory".to_string())?
    } else {
        return Err("Session file is outside the Codex sessions directory".to_string());
    };
    let components: Vec<_> = relative.components().collect();
    if components.is_empty()
        || components
            .iter()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("Codex session file must live under a Codex session root".to_string());
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "Invalid session file name".to_string())?;
    if !file_name.starts_with("rollout-") {
        return Err("Codex session file name must start with 'rollout-'".to_string());
    }
    Ok(())
}

fn validate_grok_layout(path: &Path, base: &Path) -> Result<(), String> {
    let relative = path
        .strip_prefix(base)
        .map_err(|_| "Session file is outside the Grok sessions directory".to_string())?;
    let components: Vec<_> = relative.components().collect();
    if components.len() != 3
        || components
            .iter()
            .any(|component| !matches!(component, Component::Normal(_)))
        || path.file_name().and_then(|name| name.to_str()) != Some("chat_history.jsonl")
    {
        return Err(
            "Grok session file must be sessions/<encoded-cwd>/<session-id>/chat_history.jsonl"
                .to_string(),
        );
    }
    Ok(())
}

fn validate_omp_layout(path: &Path, base: &Path) -> Result<(), String> {
    let relative = path
        .strip_prefix(base)
        .map_err(|_| "Session file is outside the OMP sessions directory".to_string())?;
    let components: Vec<_> = relative.components().collect();
    let valid_components = match components.as_slice() {
        [Component::Normal(_)] => true,
        [Component::Normal(parent), Component::Normal(_)] => {
            !base.join(parent).with_extension("jsonl").is_file()
        }
        _ => false,
    };
    if !valid_components {
        return Err(
            "OMP session file must live at sessions/<session>.jsonl or sessions/<project>/<session>.jsonl"
                .to_string(),
        );
    }
    if omp::extract_session_meta(path).is_none() {
        return Err("OMP session file has an invalid session header".to_string());
    }
    Ok(())
}

/// Gemini CLI: `~/.gemini/tmp/<project>/chats/session-*.jsonl` (or the
/// legacy `session-*.json`).
fn validate_gemini_file(path: &Path) -> Result<(), String> {
    let base = gemini::get_sessions_dir()
        .ok_or_else(|| "Could not find Gemini CLI tmp directory".to_string())?;
    let base = canonicalize_dir(base, "Gemini CLI tmp directory")?;
    let relative = path
        .strip_prefix(&base)
        .map_err(|_| "Session file is outside the Gemini CLI tmp directory".to_string())?;
    let components: Vec<_> = relative.components().collect();
    let valid = matches!(
        components.as_slice(),
        [Component::Normal(_), Component::Normal(chats), Component::Normal(name)]
            if *chats == "chats"
                && name.to_str().is_some_and(gemini::is_session_file_name)
    );
    if !valid {
        return Err(
            "Gemini session file must be tmp/<project>/chats/session-*.jsonl".to_string(),
        );
    }
    Ok(())
}

/// Antigravity: `<app>/brain/<id>/.system_generated/logs/transcript*.jsonl`
/// under the IDE or CLI app directory (including cc-switch agy profiles).
fn validate_antigravity_file(path: &Path) -> Result<(), String> {
    let roots: Vec<PathBuf> = antigravity::all_sessions_dirs()
        .into_iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect();
    if roots.is_empty() {
        return Err("Could not find Antigravity brain directory".to_string());
    }
    let relative = roots
        .iter()
        .find_map(|root| path.strip_prefix(root).ok())
        .ok_or_else(|| "Session file is outside the Antigravity brain directory".to_string())?;
    let components: Vec<_> = relative.components().collect();
    let valid = matches!(
        components.as_slice(),
        [Component::Normal(_), Component::Normal(generated), Component::Normal(logs), Component::Normal(name)]
            if *generated == ".system_generated"
                && *logs == "logs"
                && name.to_str().is_some_and(|name| antigravity::TRANSCRIPT_FILES.contains(&name))
    );
    if !valid {
        return Err(
            "Antigravity session file must be brain/<id>/.system_generated/logs/transcript_full.jsonl"
                .to_string(),
        );
    }
    Ok(())
}

/// Antigravity FTS fallback: `<app>/conversation_summaries.db` directly under
/// an allowed Antigravity app directory (IDE, CLI, IDE profile, ACP, or cc-switch).
fn validate_antigravity_fts_db(db_path: &Path) -> Result<(), String> {
    let roots: Vec<PathBuf> = antigravity::all_app_roots()
        .into_iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect();
    if roots.is_empty() {
        return Err("Could not find Antigravity app directory".to_string());
    }
    let relative = roots
        .iter()
        .find_map(|root| db_path.strip_prefix(root).ok())
        .ok_or_else(|| "Session file is outside the Antigravity app directory".to_string())?;
    let components: Vec<_> = relative.components().collect();
    let valid = matches!(
        components.as_slice(),
        [Component::Normal(name)] if name.to_str() == Some(antigravity::SUMMARIES_DB_FILE)
    );
    if !valid {
        return Err(
            "Antigravity FTS session must reference <app>/conversation_summaries.db#<id>"
                .to_string(),
        );
    }
    Ok(())
}

/// Canonicalize and validate a user-supplied session file path. Returns the
/// canonical path on success; returns an error if anything looks suspicious.
pub fn validate_session_file(source: &str, file_path: &str) -> Result<PathBuf, String> {
    if file_path.trim().is_empty() {
        return Err("Session file path is required".to_string());
    }
    // Read-only sources outside `SessionSourceKind`: fork and transfer reject
    // them by construction because they parse the kind themselves.
    if source == gemini::SOURCE || source == antigravity::SOURCE {
        if source == antigravity::SOURCE {
            if let Some((db_path, id)) = antigravity::parse_fts_path(Path::new(file_path)) {
                let canonical_db = db_path
                    .canonicalize()
                    .map_err(|e| format!("Failed to resolve session file: {}", e))?;
                if !canonical_db.is_file() {
                    return Err(format!("Session file not found: {}", file_path));
                }
                validate_antigravity_fts_db(&canonical_db)?;
                return Ok(antigravity::fts_session_path(&canonical_db, &id));
            }
        }
        let canonical = PathBuf::from(file_path)
            .canonicalize()
            .map_err(|e| format!("Failed to resolve session file: {}", e))?;
        if !canonical.is_file() {
            return Err(format!("Session file not found: {}", file_path));
        }
        if source == gemini::SOURCE {
            validate_gemini_file(&canonical)?;
        } else {
            validate_antigravity_file(&canonical)?;
        }
        return Ok(canonical);
    }
    let kind = SessionSourceKind::parse(source)?;
    let requested = PathBuf::from(file_path);
    // Codex may have compressed or archived the thread since the path was
    // listed or bookmarked; follow it. The result is validated all the same.
    let requested = match kind {
        SessionSourceKind::Codex => codex::resolve_rollout_path(&requested).unwrap_or(requested),
        _ => requested,
    };
    let canonical = requested
        .canonicalize()
        .map_err(|e| format!("Failed to resolve session file: {}", e))?;

    if !canonical.is_file() {
        return Err(format!("Session file not found: {}", file_path));
    }
    let is_jsonl = canonical.extension().and_then(|ext| ext.to_str()) == Some("jsonl");
    let is_rollout = kind == SessionSourceKind::Codex
        && canonical
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(codex::is_rollout_name);
    if !is_jsonl && !is_rollout {
        return Err("Session file must be a .jsonl file".to_string());
    }

    match kind {
        SessionSourceKind::Claude => {
            let base = canonical_claude_root()?;
            validate_claude_layout(&canonical, &base)?;
        }
        SessionSourceKind::Codex => {
            let base = canonical_codex_root().ok();
            let archived = canonical_codex_archived_root();
            if base.is_none() && archived.is_none() {
                return Err("Could not find Codex sessions directory".to_string());
            }
            validate_codex_layout(&canonical, base.as_deref(), archived.as_deref())?;
        }
        SessionSourceKind::Grok => {
            let base = canonical_grok_root()?;
            validate_grok_layout(&canonical, &base)?;
        }
        SessionSourceKind::Omp => {
            let base = canonical_omp_root()?;
            validate_omp_layout(&canonical, &base)?;
        }
        // `parse` never yields these; they are validated above.
        SessionSourceKind::Gemini | SessionSourceKind::Antigravity => {
            return Err(format!("Unknown source: {source}"));
        }
    }

    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temporary_dir() -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("ai-session-viewer-paths-{unique}"))
    }

    #[test]
    fn verbatim_prefixes_are_removed() {
        let strip = |path: &str| strip_verbatim(Path::new(path)).to_string_lossy().into_owned();
        assert_eq!(strip(r"\\?\C:\Users\a"), r"C:\Users\a");
        assert_eq!(strip(r"\\?\UNC\server\share"), r"\\server\share");
        assert_eq!(strip("/home/a"), "/home/a");
    }

    #[test]
    fn omp_layout_allows_project_sessions_and_rejects_artifacts() {
        let root = temporary_dir();
        let artifact_dir = root.join("session");
        fs::create_dir_all(&artifact_dir).unwrap();
        let valid = root.join("session.jsonl");
        fs::write(
            &valid,
            r#"{"type":"session","id":"session","cwd":"/workspace"}"#,
        )
        .unwrap();
        let project_dir = root.join("project");
        fs::create_dir_all(&project_dir).unwrap();
        let project_session = project_dir.join("project-session.jsonl");
        fs::write(
            &project_session,
            r#"{"type":"session","id":"project-session","cwd":"/workspace"}"#,
        )
        .unwrap();
        let artifact_child = artifact_dir.join("child.jsonl");
        fs::write(
            &artifact_child,
            r#"{"type":"session","id":"child","cwd":"/workspace"}"#,
        )
        .unwrap();
        let invalid = root.join("invalid.jsonl");
        fs::write(&invalid, r#"{"type":"session","id":"missing-cwd"}"#).unwrap();

        assert!(validate_omp_layout(&valid, &root).is_ok());
        assert!(validate_omp_layout(&project_session, &root).is_ok());
        assert!(validate_omp_layout(&artifact_child, &root).is_err());
        assert!(validate_omp_layout(&invalid, &root).is_err());

        let _ = fs::remove_dir_all(root);
    }
}
