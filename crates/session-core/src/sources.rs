//! The single place that maps a session source id to its provider. Desktop
//! commands and web routes both call these, so the two front doors cannot
//! drift apart (validation, cache invalidation, metadata merging).

use std::path::Path;

use crate::metadata;
use crate::models::message::{DisplayMessage, PaginatedMessages, RangeMessages};
use crate::models::project::ProjectEntry;
use crate::models::session::SessionIndexEntry;
use crate::paths::{resolve_claude_project_dir, validate_session_file, SessionSourceKind};
use crate::provider::claude::{DeleteLevel, DeleteResult};
use crate::provider::{antigravity, claude, codex, gemini, grok, omp};

/// A supported session source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Claude,
    Codex,
    Grok,
    Omp,
    Gemini,
    Antigravity,
}

impl Source {
    pub const ALL: [Source; 6] = [
        Source::Claude,
        Source::Codex,
        Source::Grok,
        Source::Omp,
        Source::Gemini,
        Source::Antigravity,
    ];

    pub fn parse(source: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.as_str() == source)
            .ok_or_else(|| format!("Unknown source: {}", source))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Source::Claude => SessionSourceKind::Claude.as_str(),
            Source::Codex => SessionSourceKind::Codex.as_str(),
            Source::Grok => SessionSourceKind::Grok.as_str(),
            Source::Omp => SessionSourceKind::Omp.as_str(),
            Source::Gemini => gemini::SOURCE,
            Source::Antigravity => antigravity::SOURCE,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Source::Claude => "Claude",
            Source::Codex => "Codex",
            Source::Grok => "Grok",
            Source::Omp => "OMP",
            Source::Gemini => "Gemini",
            Source::Antigravity => "Antigravity",
        }
    }

    /// The kind used by fork / transfer, which only handle writable
    /// sources; `None` for the read-only Gemini CLI and Antigravity.
    pub fn writable_kind(self) -> Option<SessionSourceKind> {
        match self {
            Source::Claude => Some(SessionSourceKind::Claude),
            Source::Codex => Some(SessionSourceKind::Codex),
            Source::Grok => Some(SessionSourceKind::Grok),
            Source::Omp => Some(SessionSourceKind::Omp),
            Source::Gemini | Source::Antigravity => None,
        }
    }
}

/// Where a source keeps its sessions on this machine (shown on the Apps page).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceLocation {
    pub source: &'static str,
    /// Session roots that exist (Antigravity can have several).
    pub paths: Vec<String>,
    /// The default root, shown when none exists yet.
    pub default_path: Option<String>,
}

pub fn source_locations() -> Vec<SourceLocation> {
    Source::ALL
        .into_iter()
        .map(|source| {
            let roots: Vec<std::path::PathBuf> = match source {
                Source::Claude => crate::parser::path_encoder::get_projects_dir().into_iter().collect(),
                Source::Codex => codex::get_sessions_dir().into_iter().collect(),
                Source::Grok => grok::get_sessions_dir().into_iter().collect(),
                Source::Omp => omp::get_sessions_dir().into_iter().collect(),
                Source::Gemini => gemini::get_sessions_dir().into_iter().collect(),
                Source::Antigravity => antigravity::all_sessions_dirs(),
            };
            let display = |path: &std::path::PathBuf| path.to_string_lossy().into_owned();
            SourceLocation {
                source: source.as_str(),
                paths: roots.iter().filter(|root| root.is_dir()).map(display).collect(),
                default_path: roots.first().map(display),
            }
        })
        .collect()
}

// ── Projects ──

pub fn get_projects(source: &str) -> Result<Vec<ProjectEntry>, String> {
    match Source::parse(source)? {
        Source::Claude => claude::get_projects(),
        Source::Codex => codex::get_projects(),
        Source::Grok => grok::get_projects(),
        Source::Omp => omp::get_projects(),
        Source::Gemini => gemini::get_projects(),
        Source::Antigravity => antigravity::get_projects(),
    }
}

/// Pick up changes on disk (cheap; Codex's index is already reconciled on read).
pub fn refresh_projects(source: &str) -> Result<Vec<ProjectEntry>, String> {
    match Source::parse(source)? {
        Source::Claude => claude::refresh_projects_cache(),
        Source::Codex => codex::get_projects(),
        Source::Grok => grok::refresh_projects_cache(),
        Source::Omp => omp::refresh_projects_cache(),
        Source::Gemini => gemini::refresh_projects_cache(),
        Source::Antigravity => antigravity::refresh_projects_cache(),
    }
}

/// Discard caches and rescan everything.
pub fn rebuild_projects(source: &str) -> Result<Vec<ProjectEntry>, String> {
    match Source::parse(source)? {
        Source::Claude => claude::refresh_projects_cache(),
        Source::Codex => codex::rebuild_projects_cache(),
        Source::Grok => grok::rebuild_projects_cache(),
        Source::Omp => omp::rebuild_projects_cache(),
        Source::Gemini => gemini::rebuild_projects_cache(),
        Source::Antigravity => antigravity::rebuild_projects_cache(),
    }
}

/// `level` only applies to Claude (whether to also clean its config).
pub fn delete_project(source: &str, project_id: &str, level: DeleteLevel) -> Result<DeleteResult, String> {
    match Source::parse(source)? {
        Source::Claude => claude::delete_project(project_id, level),
        Source::Codex => codex::delete_project(project_id),
        Source::Grok => grok::delete_project(project_id),
        Source::Omp => omp::delete_project(project_id),
        Source::Gemini => gemini::delete_project(project_id),
        Source::Antigravity => antigravity::delete_project(project_id),
    }
}

pub fn set_project_alias(source: &str, project_id: &str, alias: Option<String>) -> Result<(), String> {
    match Source::parse(source)? {
        Source::Claude => claude::set_project_alias(project_id, alias),
        other => Err(format!(
            "set_project_alias not supported for source: {}",
            other.as_str()
        )),
    }
}

// ── Sessions ──

/// Which listing of a project's sessions to return.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionListing {
    /// The cached list.
    Current,
    /// The list after picking up changes on disk.
    Refreshed,
    /// Only empty or corrupt sessions.
    Invalid,
}

/// A project's sessions with aliases and tags merged in.
pub fn list_sessions(
    source: &str,
    project_id: &str,
    listing: SessionListing,
) -> Result<Vec<SessionIndexEntry>, String> {
    let kind = Source::parse(source)?;
    if kind == Source::Claude {
        resolve_claude_project_dir(project_id)?;
    }
    let mut sessions = match (kind, listing) {
        (Source::Claude, SessionListing::Current) => claude::get_sessions(project_id)?,
        (Source::Claude, SessionListing::Refreshed) => claude::refresh_sessions_cache(project_id)?,
        (Source::Claude, SessionListing::Invalid) => claude::get_invalid_sessions(project_id)?,
        (Source::Codex, SessionListing::Current) => codex::get_sessions(project_id)?,
        (Source::Codex, SessionListing::Refreshed) => codex::refresh_sessions_cache(project_id)?,
        (Source::Codex, SessionListing::Invalid) => codex::get_invalid_sessions(project_id)?,
        (Source::Grok, SessionListing::Current) => grok::get_sessions(project_id)?,
        (Source::Grok, SessionListing::Refreshed) => grok::refresh_sessions_cache(project_id)?,
        (Source::Grok, SessionListing::Invalid) => grok::get_invalid_sessions(project_id)?,
        (Source::Omp, SessionListing::Current) => omp::get_sessions(project_id)?,
        (Source::Omp, SessionListing::Refreshed) => omp::refresh_sessions_cache(project_id)?,
        (Source::Omp, SessionListing::Invalid) => omp::get_invalid_sessions(project_id)?,
        (Source::Gemini, SessionListing::Current) => gemini::get_sessions(project_id)?,
        (Source::Gemini, SessionListing::Refreshed) => gemini::refresh_sessions_cache(project_id)?,
        (Source::Gemini, SessionListing::Invalid) => gemini::get_invalid_sessions(project_id)?,
        (Source::Antigravity, SessionListing::Current) => antigravity::get_sessions(project_id)?,
        (Source::Antigravity, SessionListing::Refreshed) => {
            antigravity::refresh_sessions_cache(project_id)?
        }
        (Source::Antigravity, SessionListing::Invalid) => {
            antigravity::get_invalid_sessions(project_id)?
        }
    };
    metadata::merge_into_sessions(source, project_id, &mut sessions);
    Ok(sessions)
}

/// Check that a validated session file is the requested session of the
/// requested project. Empty or missing ids are not checked.
pub fn validate_session_target(
    source: &str,
    path: &Path,
    project_id: Option<&str>,
    session_id: Option<&str>,
) -> Result<(), String> {
    let kind = Source::parse(source)?;
    let project_id = project_id.filter(|id| !id.is_empty());
    let session_id = session_id.filter(|id| !id.is_empty());
    let label = kind.label();

    // (session id, project id) of the file; Claude derives both from the path.
    let (actual_id, actual_project) = match kind {
        Source::Claude => {
            if let Some(project_id) = project_id {
                let project_dir = resolve_claude_project_dir(project_id)?;
                if path.parent() != Some(project_dir.as_path()) {
                    return Err("Session file does not belong to the requested project".to_string());
                }
            }
            let stem = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .ok_or_else(|| "Invalid session file name".to_string())?;
            (stem.to_string(), project_id.map(str::to_string))
        }
        Source::Codex => {
            let meta = codex::extract_session_meta(path)
                .ok_or_else(|| format!("Failed to read {label} session metadata"))?;
            (meta.id, codex::project_id_for_session(path))
        }
        Source::Grok => {
            let meta = grok::extract_session_meta(path)
                .ok_or_else(|| format!("Failed to read {label} session metadata"))?;
            (meta.id, Some(meta.cwd.unwrap_or_else(|| "<grok-unrooted>".to_string())))
        }
        Source::Omp => {
            let meta = omp::extract_session_meta(path)
                .ok_or_else(|| format!("Failed to read {label} session metadata"))?;
            (meta.id, Some(meta.cwd))
        }
        Source::Gemini => {
            let meta = gemini::extract_session_meta(path)
                .ok_or_else(|| format!("Failed to read {label} session metadata"))?;
            (meta.id, Some(meta.project_id))
        }
        Source::Antigravity => {
            let meta = antigravity::extract_session_meta(path)
                .ok_or_else(|| format!("Failed to read {label} session metadata"))?;
            (meta.id, Some(meta.project_id))
        }
    };

    if let Some(project_id) = project_id {
        if actual_project.as_deref() != Some(project_id) {
            return Err(format!(
                "Session file does not belong to the requested {label} project"
            ));
        }
    }
    if let Some(session_id) = session_id {
        if actual_id != session_id {
            return Err(format!(
                "Session id does not match the requested {label} session file"
            ));
        }
    }
    Ok(())
}

/// Move a session to the recycle bin and drop its metadata. A file that is
/// already gone (archived or deleted by the tool itself) only has its stale
/// metadata purged, so the ghost entry can leave the list.
pub fn delete_session(
    source: &str,
    file_path: &str,
    project_id: Option<&str>,
    session_id: Option<&str>,
) -> Result<(), String> {
    Source::parse(source)?;
    if let Some(session_id) = session_id.filter(|id| !id.is_empty()) {
        metadata::validate_session_id(session_id)?;
    }
    match validate_session_file(source, file_path) {
        Ok(path) => {
            validate_session_target(source, &path, project_id, session_id)?;
            crate::recyclebin::recycle_session(
                source,
                &path,
                project_id.unwrap_or(""),
                project_id.filter(|id| !id.is_empty()).and(session_id),
            )?;
            if source != "antigravity" {
                invalidate_all(source);
                return Ok(());
            }
        }
        Err(_) if !Path::new(file_path).exists() => {}
        Err(error) => return Err(error),
    }
    if let (Some(project_id), Some(session_id)) = (project_id, session_id) {
        let _ = metadata::remove_session_meta(source, project_id, session_id);
    }
    invalidate_all(source);
    Ok(())
}

/// Save a session's alias and tags. Claude keeps the alias in the
/// transcript itself (like `/rename`); other sources store it in metadata.
pub fn update_session_meta(
    source: &str,
    project_id: &str,
    session_id: &str,
    alias: Option<String>,
    tags: Vec<String>,
    file_path: Option<&str>,
) -> Result<(), String> {
    let kind = Source::parse(source)?;
    metadata::validate_session_id(session_id)?;
    let result = if kind == Source::Claude {
        resolve_claude_project_dir(project_id)?;
        if let Some(file_path) = file_path {
            // Only append to a file that really is this Claude session.
            let path = validate_session_file(source, file_path)?;
            validate_session_target(source, &path, Some(project_id), Some(session_id))?;
            crate::parser::jsonl::append_custom_title(&path, session_id, alias.as_deref())?;
        }
        metadata::update_session_meta(source, project_id, session_id, None, tags)
    } else {
        metadata::update_session_meta(source, project_id, session_id, alias, tags)
    };
    invalidate_all(source);
    result
}

/// Rename a session started from the in-app chat.
pub fn rename_chat_session(
    source: &str,
    project_path: &str,
    session_id: &str,
    alias: Option<&str>,
) -> Result<(), String> {
    Source::parse(source)?;
    metadata::rename_chat_session(source, project_path, session_id, alias)?;
    invalidate_all(source);
    Ok(())
}

// ── Messages ──

/// Every message of a validated session file.
pub fn parse_all(source: &str, path: &Path) -> Result<Vec<DisplayMessage>, String> {
    match Source::parse(source)? {
        Source::Claude => claude::parse_all_messages(path),
        Source::Codex => codex::parse_all_messages(path),
        Source::Grok => grok::parse_all_messages(path),
        Source::Omp => omp::parse_all_messages(path),
        Source::Gemini => gemini::parse_all_messages(path),
        Source::Antigravity => antigravity::parse_all_messages(path),
    }
}

pub(crate) fn search_snapshot(
    source: &str,
    path: &Path,
) -> Result<std::sync::Arc<[DisplayMessage]>, String> {
    let kind = Source::parse(source)?;
    crate::state::shared_messages(path, || match kind {
        Source::Claude => crate::parser::jsonl::parse_all_messages_uncached(path),
        Source::Codex => codex::parse_all_messages_uncached(path),
        _ => parse_all(source, path),
    })
}

pub(crate) fn parse_navigation(
    source: &str,
    path: &Path,
) -> Result<Vec<crate::models::message::NavigationMessage>, String> {
    match Source::parse(source)? {
        Source::Claude => crate::parser::jsonl::parse_navigation_messages(path),
        Source::Codex => codex::parse_navigation_messages(path),
        Source::Grok => grok::parse_navigation_messages(path),
        Source::Omp => omp::parse_navigation_messages(path),
        Source::Gemini => gemini::parse_navigation_messages(path),
        Source::Antigravity => antigravity::parse_navigation_messages(path),
    }
}

pub fn parse_page(
    source: &str,
    path: &Path,
    page: usize,
    page_size: usize,
    from_end: bool,
) -> Result<PaginatedMessages, String> {
    match Source::parse(source)? {
        Source::Claude => claude::parse_session_messages(path, page, page_size, from_end),
        Source::Codex => codex::parse_session_messages(path, page, page_size, from_end),
        Source::Grok => grok::parse_session_messages(path, page, page_size, from_end),
        Source::Omp => omp::parse_session_messages(path, page, page_size, from_end),
        Source::Gemini => gemini::parse_session_messages(path, page, page_size, from_end),
        Source::Antigravity => antigravity::parse_session_messages(path, page, page_size, from_end),
    }
}

pub fn parse_range(source: &str, path: &Path, start: usize, end: usize) -> Result<RangeMessages, String> {
    match Source::parse(source)? {
        Source::Claude => claude::parse_messages_range(path, start, end),
        Source::Codex => codex::parse_messages_range(path, start, end),
        Source::Grok => grok::parse_messages_range(path, start, end),
        Source::Omp => omp::parse_messages_range(path, start, end),
        Source::Gemini => gemini::parse_messages_range(path, start, end),
        Source::Antigravity => antigravity::parse_messages_range(path, start, end),
    }
}

// ── Caches and CLI ──

/// Drop a source's in-memory session caches after its files changed.
pub fn invalidate_all(source: &str) {
    match Source::parse(source) {
        Ok(Source::Claude) => claude::invalidate_cache(),
        Ok(Source::Codex) => codex::invalidate_sessions_cache(),
        Ok(Source::Grok) => grok::invalidate_sessions_cache(),
        Ok(Source::Omp) => omp::invalidate_sessions_cache(),
        Ok(Source::Gemini) => gemini::invalidate_sessions_cache(),
        Ok(Source::Antigravity) => antigravity::invalidate_sessions_cache(),
        Err(_) => {}
    }
}

/// The CLI command that resumes a session. Gemini CLI matches the full
/// session UUID inside the project's `chats/` dir and Antigravity's `agy`
/// takes the conversation id; both must run in the session's project dir.
pub fn resume_command(source: &str, session_id: &str) -> Result<String, String> {
    match Source::parse(source)? {
        Source::Claude => Ok(format!("claude --resume {session_id}")),
        Source::Codex => Ok(format!("codex resume {session_id}")),
        Source::Grok => Ok(format!("grok -r {session_id}")),
        Source::Omp => Ok(format!("omp --resume {session_id}")),
        Source::Gemini => Ok(format!("gemini --resume {session_id}")),
        Source::Antigravity => Ok(format!("agy --resume {session_id}")),
    }
}

/// Whether this particular session can be resumed by its CLI. Antigravity's
/// `agy` only knows conversations it created itself (under
/// `antigravity-cli/brain/`); IDE conversations must be reopened in the IDE.
pub fn ensure_resumable(source: &str, file_path: Option<&str>) -> Result<(), String> {
    if Source::parse(source)? != Source::Antigravity {
        return Ok(());
    }
    let is_cli = file_path
        .and_then(|path| validate_session_file(source, path).ok())
        .is_some_and(|path| antigravity::is_cli_transcript(&path));
    if is_cli {
        Ok(())
    } else {
        Err("这是 Antigravity IDE 创建的会话，agy CLI 无法续聊，请在 Antigravity IDE 中打开".to_string())
    }
}

/// The resume command for one session file. Conversations of a cc-switch
/// agy profile only exist in that profile, so `agy` must be pointed at its
/// private `--gemini_dir`.
pub fn resume_command_for_session(
    source: &str,
    session_id: &str,
    file_path: Option<&str>,
) -> Result<String, String> {
    let command = resume_command(source, session_id)?;
    ensure_resumable(source, file_path)?;
    if Source::parse(source)? != Source::Antigravity {
        return Ok(command);
    }
    let gemini_dir = file_path
        .and_then(|path| validate_session_file(source, path).ok())
        .and_then(|path| antigravity::private_gemini_dir(&path));
    let Some(gemini_dir) = gemini_dir else {
        return Ok(command);
    };
    // The command line is passed unquoted to cmd, PowerShell and bash.
    let shell_safe = gemini_dir
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '\\' | ':'));
    if !shell_safe {
        return Err(format!(
            "cc-switch 目录路径含特殊字符，无法在终端中自动续聊，请手动运行：agy \"--gemini_dir={gemini_dir}\" --resume {session_id}"
        ));
    }
    Ok(format!("agy --gemini_dir={gemini_dir} --resume {session_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_ids_round_trip_and_unknown_is_rejected() {
        for source in Source::ALL {
            assert_eq!(Source::parse(source.as_str()).unwrap(), source);
        }
        assert!(Source::parse("other").is_err());
        assert_eq!(Source::Gemini.writable_kind(), None);
        assert_eq!(Source::Grok.writable_kind(), Some(SessionSourceKind::Grok));
    }

    #[test]
    fn resume_commands_follow_each_cli() {
        assert_eq!(resume_command("gemini", "abc").unwrap(), "gemini --resume abc");
        assert_eq!(resume_command("codex", "abc").unwrap(), "codex resume abc");
        assert_eq!(resume_command("antigravity", "abc").unwrap(), "agy --resume abc");
        // Without a valid CLI transcript an Antigravity session is not resumable.
        assert!(ensure_resumable("antigravity", None).is_err());
        assert!(ensure_resumable("claude", None).is_ok());
    }
}
