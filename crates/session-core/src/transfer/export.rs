//! Collect the files of the selected projects and stream them into a zip.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde_json::Value;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::archive::{
    self, ArchivedBookmark, Manifest, ManifestFile, ManifestProject, ManifestSession,
    ManifestSource,
};
use super::{
    copy_with_progress, walk_files, ExportPreview, ExportRequest, ExportSummary, JobHandle,
    OmissionReason, Omissions, SourceSelection, CANCELLED,
};
use crate::models::project::ProjectEntry;
use crate::paths::SessionSourceKind;
use crate::provider::{antigravity, claude, codex, gemini, grok, omp};

struct PlannedFile {
    abs: PathBuf,
    rel: String,
    size: u64,
    mtime: Option<i64>,
}

struct PlannedSession {
    id: String,
    primary: String,
    files: Vec<PlannedFile>,
}

struct PlannedProject {
    id: String,
    name: String,
    path: Option<String>,
    sessions: Vec<PlannedSession>,
    files: Vec<PlannedFile>,
}

struct PlannedSource {
    kind: SessionSourceKind,
    root: PathBuf,
    projects: Vec<PlannedProject>,
}

impl PlannedSource {
    fn empty(kind: SessionSourceKind, root: PathBuf) -> Self {
        Self {
            kind,
            root,
            projects: Vec::new(),
        }
    }

    fn files(&self) -> impl Iterator<Item = &PlannedFile> {
        self.projects.iter().flat_map(|project| {
            project
                .files
                .iter()
                .chain(project.sessions.iter().flat_map(|session| session.files.iter()))
        })
    }
}

/// Plan one file, or say why it cannot be archived.
fn check_file(root: &Path, abs: &Path) -> Result<PlannedFile, OmissionReason> {
    let meta = fs::symlink_metadata(abs).map_err(|error| read_failure(&error))?;
    if !meta.is_file() {
        return Err(OmissionReason::Unsupported);
    }
    let rel = archive::relative_to(root, abs)
        // The importer refuses names it cannot recreate.
        .filter(|rel| archive::split_rel(rel).is_ok())
        .ok_or(OmissionReason::Unsupported)?;
    Ok(PlannedFile {
        abs: abs.to_path_buf(),
        rel,
        size: meta.len(),
        mtime: meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|age| age.as_secs() as i64),
    })
}

fn read_failure(error: &std::io::Error) -> OmissionReason {
    if error.kind() == std::io::ErrorKind::NotFound {
        OmissionReason::Disappeared
    } else {
        OmissionReason::Unreadable
    }
}

/// How a file is named in the omission list: relative to the source root.
fn display_rel(root: &Path, abs: &Path) -> String {
    abs.strip_prefix(root)
        .unwrap_or(abs)
        .to_string_lossy()
        .replace('\\', "/")
}

struct Planner<'a> {
    source: &'static str,
    root: &'a Path,
    omissions: &'a mut Omissions,
}

impl Planner<'_> {
    fn omit(&mut self, reason: OmissionReason, abs: &Path) {
        self.omissions
            .add(self.source, reason, display_rel(self.root, abs));
    }

    fn file(&mut self, abs: &Path) -> Option<PlannedFile> {
        match check_file(self.root, abs) {
            Ok(file) => Some(file),
            Err(reason) => {
                self.omit(reason, abs);
                None
            }
        }
    }

    fn files(&mut self, files: impl IntoIterator<Item = PathBuf>) -> Vec<PlannedFile> {
        files.into_iter().filter_map(|abs| self.file(&abs)).collect()
    }

    /// Every file below `dir`; links and unreadable directories are omitted.
    fn tree(&mut self, dir: &Path) -> Vec<PlannedFile> {
        self.omit_skipped(dir, |_, _| true);
        self.files(walk_files(dir))
    }

    /// Report what `walk_files` leaves out below `dir`, where `relevant`.
    fn omit_skipped(&mut self, dir: &Path, relevant: impl Fn(&Path, OmissionReason) -> bool) {
        for (path, reason) in skipped_entries(dir) {
            if relevant(&path, reason) {
                self.omit(reason, &path);
            }
        }
    }

    /// Report directories below `root` that could not be searched for
    /// sessions. Those inside `sessions` are reported by [`Self::tree`].
    fn omit_unsearched(&mut self, root: &Path, sessions: &[PathBuf]) {
        self.omit_skipped(root, |path, reason| {
            reason != OmissionReason::Unsupported
                && !sessions.iter().any(|session| path.starts_with(session))
        });
    }
}

/// What `walk_files` leaves out below `dir`: links, special files and
/// directories that cannot be read. A missing `dir` leaves out nothing.
fn skipped_entries(dir: &Path) -> Vec<(PathBuf, OmissionReason)> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        let entries = match fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(error) => {
                if current != dir || error.kind() != std::io::ErrorKind::NotFound {
                    found.push((current, read_failure(&error)));
                }
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                found.push((current.clone(), OmissionReason::Unreadable));
                continue;
            };
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(entry.path()),
                Ok(kind) if kind.is_file() => {}
                Ok(_) => found.push((entry.path(), OmissionReason::Unsupported)),
                Err(error) => found.push((entry.path(), read_failure(&error))),
            }
        }
    }
    found
}

fn is_selected(selection: &SourceSelection, project_id: &str) -> bool {
    selection
        .project_ids
        .as_ref()
        .is_none_or(|ids| ids.iter().any(|id| id == project_id))
}

pub(super) fn project_infos(projects: Result<Vec<ProjectEntry>, String>) -> HashMap<String, ProjectEntry> {
    projects
        .unwrap_or_default()
        .into_iter()
        .map(|project| (project.id.clone(), project))
        .collect()
}

fn project_name(info: Option<&ProjectEntry>, path: Option<&str>, id: &str) -> String {
    info.and_then(|project| project.alias.clone())
        .or_else(|| info.map(|project| project.short_name.clone()))
        .filter(|name| !name.is_empty())
        .or_else(|| path.map(crate::parser::path_encoder::short_name_from_path))
        .unwrap_or_else(|| id.to_string())
}

// ── Claude ──

/// The cwd Claude ran in: index `originalPath`, else the first `cwd` row of a
/// transcript, else the provider's decoded display path.
pub(super) fn claude_project_path(dir: &Path, sessions: &[PathBuf], info: Option<&ProjectEntry>) -> Option<String> {
    let from_index = fs::read(dir.join("sessions-index.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|index| index.get("originalPath")?.as_str().map(str::to_owned));
    from_index
        .or_else(|| {
            sessions.iter().find_map(|path| {
                let file = File::open(path).ok()?;
                BufReader::new(file).lines().take(50).find_map(|line| {
                    let row: Value = serde_json::from_str(line.ok()?.trim()).ok()?;
                    row.get("cwd")?.as_str().map(str::to_owned)
                })
            })
        })
        .or_else(|| info.map(|project| project.display_path.clone()))
        .filter(|path| !path.is_empty())
}

fn plan_claude(selection: &SourceSelection, omissions: &mut Omissions) -> Result<PlannedSource, String> {
    let root = archive::source_root(SessionSourceKind::Claude).ok_or("找不到 Claude 项目目录")?;
    let mut planned = PlannedSource::empty(SessionSourceKind::Claude, root.clone());
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(planned),
        Err(error) => return Err(format!("读取 {} 失败：{error}", root.display())),
    };
    let mut planner = Planner {
        source: archive::source_name(SessionSourceKind::Claude),
        root: &root,
        omissions,
    };
    let infos = project_infos(claude::get_projects());
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            planner.omit(OmissionReason::Unreadable, &root);
            continue;
        };
        let path = entry.path();
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|id| is_selected(selection, id)) else {
            continue;
        };
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => dirs.push((id.to_string(), path)),
            // Listed like any project, but links are never followed here.
            Ok(kind) if kind.is_symlink() && path.is_dir() => {
                planner.omit(OmissionReason::Unsupported, &path);
            }
            Ok(_) => {}
            Err(error) => planner.omit(read_failure(&error), &path),
        }
    }
    dirs.sort();

    for (id, dir) in dirs {
        let mut transcripts = Vec::new();
        if let Ok(children) = fs::read_dir(&dir) {
            for child in children.flatten() {
                let path = child.path();
                if child.file_type().is_ok_and(|ty| ty.is_file())
                    && path.extension().is_some_and(|ext| ext == "jsonl")
                {
                    transcripts.push(path);
                }
            }
        }
        transcripts.sort();
        let session_ids: HashSet<String> = transcripts
            .iter()
            .filter_map(|path| path.file_stem()?.to_str().map(str::to_owned))
            .collect();

        let mut sessions = Vec::new();
        for transcript in &transcripts {
            let Some(session_id) = transcript.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(primary) = planner.file(transcript) else {
                continue;
            };
            let mut files = planner.tree(&dir.join(session_id));
            let primary_rel = primary.rel.clone();
            files.push(primary);
            sessions.push(PlannedSession {
                id: session_id.to_string(),
                primary: primary_rel,
                files,
            });
        }

        // Everything else in the project directory: memory, index, metadata.
        let in_session_dir = |path: &Path| {
            path.strip_prefix(&dir).is_ok_and(|rel| {
                rel.components().count() > 1
                    && rel
                        .components()
                        .next()
                        .and_then(|c| c.as_os_str().to_str())
                        .is_some_and(|first| session_ids.contains(first))
            })
        };
        // An unreadable project directory is reported here as well; a session's
        // own directory was handled with the session.
        planner.omit_skipped(&dir, |path, _| {
            let session_dir = path.is_dir()
                && path.parent() == Some(dir.as_path())
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| session_ids.contains(name));
            !session_dir && !in_session_dir(path)
        });
        let project_files = planner.files(
            walk_files(&dir).into_iter().filter(|path| {
                let Ok(rel) = path.strip_prefix(&dir) else {
                    return false;
                };
                let first = rel
                    .components()
                    .next()
                    .and_then(|c| c.as_os_str().to_str())
                    .unwrap_or_default();
                let top_level = rel.components().count() == 1;
                let session_file = top_level && first.ends_with(".jsonl");
                let session_dir = !top_level && session_ids.contains(first);
                !(session_file || session_dir || first.ends_with(".tmp"))
            }),
        );

        if sessions.is_empty() && project_files.is_empty() {
            continue;
        }
        let info = infos.get(&id);
        let path = claude_project_path(&dir, &transcripts, info);
        planned.projects.push(PlannedProject {
            name: project_name(info, path.as_deref(), &id),
            id,
            path,
            sessions,
            files: project_files,
        });
    }
    Ok(planned)
}

// ── Codex / Grok / OMP: one entry per session file, grouped by project ──

struct FoundSession {
    project_id: String,
    is_virtual: bool,
    session: PlannedSession,
}

fn group_sessions(
    kind: SessionSourceKind,
    root: PathBuf,
    selection: &SourceSelection,
    infos: &HashMap<String, ProjectEntry>,
    found: Vec<FoundSession>,
) -> PlannedSource {
    let mut by_project: HashMap<String, (bool, Vec<PlannedSession>)> = HashMap::new();
    for item in found {
        if !is_selected(selection, &item.project_id) {
            continue;
        }
        let entry = by_project
            .entry(item.project_id)
            .or_insert_with(|| (item.is_virtual, Vec::new()));
        entry.1.push(item.session);
    }
    let mut projects: Vec<PlannedProject> = by_project
        .into_iter()
        .map(|(id, (is_virtual, mut sessions))| {
            sessions.sort_by(|a, b| a.primary.cmp(&b.primary));
            let info = infos.get(&id);
            let path = (!is_virtual).then(|| id.clone());
            PlannedProject {
                name: project_name(info, path.as_deref(), &id),
                id,
                path,
                sessions,
                files: Vec::new(),
            }
        })
        .collect();
    projects.sort_by(|a, b| a.id.cmp(&b.id));
    PlannedSource {
        kind,
        root,
        projects,
    }
}

fn plan_codex(selection: &SourceSelection, omissions: &mut Omissions) -> Result<PlannedSource, String> {
    let root = archive::source_root(SessionSourceKind::Codex).ok_or("找不到 Codex 数据目录")?;
    let infos = project_infos(codex::get_projects());

    // Listed sessions keep the provider's bucket (direct chats, unrooted dates).
    let bucket_of: HashMap<PathBuf, (String, bool)> = codex::load_all_sessions()
        .into_iter()
        .map(|(project_id, session)| {
            let is_virtual = infos.get(&project_id).is_some_and(|project| project.is_virtual);
            (PathBuf::from(session.file_path), (project_id, is_virtual))
        })
        .collect();
    Ok(plan_codex_files(root, selection, &infos, &bucket_of, omissions))
}

/// Every rollout below `root`, plain or compressed, active or archived. A
/// thread that exists in several forms is exported once, in the form Codex
/// itself would use.
fn plan_codex_files(
    root: PathBuf,
    selection: &SourceSelection,
    infos: &HashMap<String, ProjectEntry>,
    bucket_of: &HashMap<PathBuf, (String, bool)>,
    omissions: &mut Omissions,
) -> PlannedSource {
    let source = archive::source_name(SessionSourceKind::Codex);
    let files = codex::scan_rollouts(&root);
    report_unlisted_codex_files(&root, &files, omissions);

    // Sub-agent and exec rollouts are not listed; group them by cwd.
    let planned: Vec<Result<FoundSession, (OmissionReason, PathBuf)>> = files
        .into_par_iter()
        .map(|path| plan_rollout(&root, &path, bucket_of).map_err(|reason| (reason, path)))
        .collect();
    let mut found = Vec::with_capacity(planned.len());
    for item in planned {
        match item {
            Ok(session) => found.push(session),
            Err((reason, path)) => {
                let unselected = bucket_of
                    .get(&path)
                    .is_some_and(|(project_id, _)| !is_selected(selection, project_id));
                if !unselected {
                    omissions.add(source, reason, display_rel(&root, &path));
                }
            }
        }
    }
    group_sessions(SessionSourceKind::Codex, root, selection, infos, found)
}

fn plan_rollout(
    root: &Path,
    path: &Path,
    bucket_of: &HashMap<PathBuf, (String, bool)>,
) -> Result<FoundSession, OmissionReason> {
    let primary = check_file(root, path)?;
    // Reading the beginning proves the file can be opened and decoded.
    codex::probe_rollout(path).map_err(|_| {
        if path.exists() {
            OmissionReason::Unreadable
        } else {
            OmissionReason::Disappeared
        }
    })?;
    let meta = codex::extract_session_meta(path);
    let (project_id, is_virtual) = match bucket_of.get(path) {
        Some(bucket) => bucket.clone(),
        None => match meta.as_ref().map(|meta| meta.cwd.clone()) {
            Some(cwd) if !cwd.is_empty() => (cwd, false),
            _ => ("<codex-unrooted>/unknown".to_string(), true),
        },
    };
    let id = meta
        .map(|meta| meta.id)
        .filter(|id| !id.is_empty())
        .or_else(|| {
            let plain = codex::plain_rollout_path(path);
            plain.file_stem().and_then(|stem| stem.to_str()).map(str::to_owned)
        })
        // The importer rejects a whole archive over one invalid id.
        .filter(|id| crate::metadata::validate_session_id(id).is_ok())
        .ok_or(OmissionReason::Unrecognized)?;
    Ok(FoundSession {
        project_id,
        is_virtual,
        session: PlannedSession {
            id,
            primary: primary.rel.clone(),
            files: vec![primary],
        },
    })
}

/// Rollouts below the session directories that are not exported: links,
/// files in unexpected places and unknown formats. The other form of an
/// exported thread is no loss and stays unmentioned.
fn report_unlisted_codex_files(root: &Path, exported: &[PathBuf], omissions: &mut Omissions) {
    let names: HashSet<std::ffi::OsString> = exported
        .iter()
        .filter_map(|path| Some(codex::plain_rollout_path(path).file_name()?.to_os_string()))
        .collect();
    for dir in ["sessions", "archived_sessions"] {
        let dir = root.join(dir);
        let mut candidates: Vec<PathBuf> = Vec::new();
        for (path, reason) in skipped_entries(&dir) {
            if reason == OmissionReason::Unsupported {
                candidates.push(path);
            } else {
                // Unknown content, so it is reported whatever its name is.
                let source = archive::source_name(SessionSourceKind::Codex);
                omissions.add(source, reason, display_rel(root, &path));
            }
        }
        candidates.extend(walk_files(&dir));
        for path in candidates {
            let plain = codex::plain_rollout_path(&path);
            let Some(name) = plain.file_name() else { continue };
            let is_rollout = name.to_str().is_some_and(|name| name.starts_with("rollout-"));
            if is_rollout && !names.contains(name) {
                omissions.add(
                    archive::source_name(SessionSourceKind::Codex),
                    OmissionReason::Unsupported,
                    display_rel(root, &path),
                );
            }
        }
    }
}

fn plan_grok(selection: &SourceSelection, omissions: &mut Omissions) -> Result<PlannedSource, String> {
    let root = archive::source_root(SessionSourceKind::Grok).ok_or("找不到 Grok 会话目录")?;
    let infos = project_infos(grok::get_projects());
    let mut planner = Planner {
        source: archive::source_name(SessionSourceKind::Grok),
        root: &root,
        omissions,
    };
    let mut found = Vec::new();
    let session_dirs = grok::session_dirs();
    planner.omit_unsearched(&root, &session_dirs);
    for dir in session_dirs {
        let history = dir.join("chat_history.jsonl");
        let (Some(meta), Some(primary)) = (
            grok::extract_session_meta(&history),
            archive::relative_to(&root, &history),
        ) else {
            planner.omit(OmissionReason::Unrecognized, &dir);
            continue;
        };
        let cwd = meta.cwd.filter(|cwd| !cwd.is_empty());
        let is_virtual = cwd.is_none();
        let project_id = cwd.unwrap_or_else(|| "<grok-unrooted>".to_string());
        if !is_selected(selection, &project_id) {
            continue;
        }
        found.push(FoundSession {
            project_id,
            is_virtual,
            session: PlannedSession {
                id: meta.id,
                primary,
                files: planner.tree(&dir),
            },
        });
    }
    Ok(group_sessions(
        SessionSourceKind::Grok,
        root,
        selection,
        &infos,
        found,
    ))
}

fn plan_omp(selection: &SourceSelection, omissions: &mut Omissions) -> Result<PlannedSource, String> {
    let root = archive::source_root(SessionSourceKind::Omp).ok_or("找不到 OMP 会话目录")?;
    let infos = project_infos(omp::get_projects());
    let mut planner = Planner {
        source: archive::source_name(SessionSourceKind::Omp),
        root: &root,
        omissions,
    };
    let mut found = Vec::new();
    let session_files = omp::session_files();
    let artifact_dirs: Vec<PathBuf> =
        session_files.iter().map(|path| path.with_extension("")).collect();
    planner.omit_unsearched(&root, &artifact_dirs);
    for path in session_files {
        let Some(meta) = omp::extract_session_meta(&path) else {
            planner.omit(OmissionReason::Unrecognized, &path);
            continue;
        };
        if !is_selected(selection, &meta.cwd) {
            continue;
        }
        let Some(primary) = planner.file(&path) else {
            continue;
        };
        let primary_rel = primary.rel.clone();
        // Sibling `<session>/` directory holds the session's artifacts.
        let mut files = planner.tree(&path.with_extension(""));
        files.push(primary);
        found.push(FoundSession {
            project_id: meta.cwd,
            is_virtual: false,
            session: PlannedSession {
                id: meta.id,
                primary: primary_rel,
                files,
            },
        });
    }
    Ok(group_sessions(
        SessionSourceKind::Omp,
        root,
        selection,
        &infos,
        found,
    ))
}

// ── Gemini CLI / Antigravity: the provider's own project and session lists ──

fn plan_listed(
    kind: SessionSourceKind,
    root: PathBuf,
    selection: &SourceSelection,
    omissions: &mut Omissions,
    projects: Vec<ProjectEntry>,
    sessions_of: impl Fn(&str) -> Result<Vec<crate::models::session::SessionIndexEntry>, String>,
    files_of: impl Fn(&crate::models::session::SessionIndexEntry) -> Vec<PathBuf>,
) -> PlannedSource {
    let source = archive::source_name(kind);
    let mut planned = Vec::new();
    for project in projects {
        if !is_selected(selection, &project.id) {
            continue;
        }
        let listed = match sessions_of(&project.id) {
            Ok(listed) => listed,
            Err(error) => {
                let example = format!("{}: {error}", project.display_path);
                omissions.add(source, OmissionReason::SourceFailed, example);
                continue;
            }
        };
        let mut planner = Planner {
            source,
            root: &root,
            omissions: &mut *omissions,
        };
        let mut sessions: Vec<PlannedSession> = Vec::new();
        for session in &listed {
            let primary_path = Path::new(&session.file_path);
            if kind == SessionSourceKind::Antigravity && antigravity::is_fts_path(primary_path) {
                let candidates = files_of(session);
                if candidates.is_empty() {
                    planner.omit(OmissionReason::Unsupported, primary_path);
                    continue;
                }
                let mut files = planner.files(candidates);
                files.sort_by(|left, right| left.rel.cmp(&right.rel));
                files.dedup_by(|left, right| left.rel == right.rel);
                if files.is_empty() {
                    continue;
                }
                let primary_rel = files
                    .iter()
                    .find(|file| file.rel.contains("/brain/"))
                    .unwrap_or(&files[0])
                    .rel
                    .clone();
                sessions.push(PlannedSession {
                    id: session.session_id.clone(),
                    primary: primary_rel,
                    files,
                });
                continue;
            }
            let Some(primary) = planner.file(primary_path) else {
                continue;
            };
            let others: Vec<PathBuf> = files_of(session)
                .into_iter()
                .filter(|path| path != primary_path)
                .collect();
            let primary_rel = primary.rel.clone();
            let mut files = planner.files(others);
            files.retain(|file| file.rel != primary_rel);
            files.push(primary);
            sessions.push(PlannedSession {
                id: session.session_id.clone(),
                primary: primary_rel,
                files,
            });
        }
        if sessions.is_empty() {
            continue;
        }
        sessions.sort_by(|a, b| a.primary.cmp(&b.primary));
        let path = (!project.is_virtual).then(|| project.display_path.clone());
        planned.push(PlannedProject {
            name: project_name(Some(&project), path.as_deref(), &project.id),
            id: project.id,
            path,
            sessions,
            files: Vec::new(),
        });
    }
    PlannedSource {
        kind,
        root,
        projects: planned,
    }
}

/// `<project>/chats/session-*.jsonl`; the project directory and its
/// `projects.json` entry are recreated on import.
fn plan_gemini(selection: &SourceSelection, omissions: &mut Omissions) -> Result<PlannedSource, String> {
    let root = archive::source_root(SessionSourceKind::Gemini).ok_or("找不到 Gemini CLI 会话目录")?;
    let mut planner = Planner {
        source: archive::source_name(SessionSourceKind::Gemini),
        root: &root,
        omissions: &mut *omissions,
    };
    // Sessions are only in `<project>/chats/`; the other temporary files of
    // the CLI do not matter here.
    match fs::read_dir(&root) {
        Ok(projects) => {
            for project in projects.flatten() {
                let name = project.file_name();
                let selected = name.to_str().is_some_and(|id| is_selected(selection, id));
                let chats = project.path().join("chats");
                if let (true, Err(error)) = (selected, fs::read_dir(&chats)) {
                    let absent = matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    );
                    if !absent {
                        planner.omit(read_failure(&error), &chats);
                    }
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => planner.omit(read_failure(&error), &root),
    }
    Ok(plan_listed(
        SessionSourceKind::Gemini,
        root,
        selection,
        omissions,
        gemini::get_projects()?,
        gemini::get_sessions,
        |session| vec![PathBuf::from(&session.file_path)],
    ))
}

fn antigravity_session_files(session: &crate::models::session::SessionIndexEntry) -> Vec<PathBuf> {
    // brain/<id>/.system_generated/logs/transcript_full.jsonl (or FTS fallback)
    let transcript = Path::new(&session.file_path);
    let Some(brain_dir) = antigravity::conversation_dir_for(transcript) else {
        return Vec::new();
    };
    let mut files = if brain_dir.is_dir() {
        let mut found = walk_files(&brain_dir);
        // Links cannot be archived; planning them reports that.
        found.extend(
            skipped_entries(&brain_dir)
                .into_iter()
                .filter(|(_, reason)| *reason == OmissionReason::Unsupported)
                .map(|(path, _)| path),
        );
        found
    } else {
        Vec::new()
    };
    if let (Some(app_root), Some(id)) = (
        brain_dir.parent().and_then(Path::parent),
        brain_dir.file_name().and_then(|name| name.to_str()),
    ) {
        let annotation = app_root.join("annotations").join(format!("{id}.pbtxt"));
        if annotation.is_file() {
            files.push(annotation);
        }
    }
    files
}

/// The whole `brain/<id>/` directory plus `annotations/<id>.pbtxt` — a
/// backup only (see `archive::ANTIGRAVITY_IMPORT_REASON`).
fn plan_antigravity(selection: &SourceSelection, omissions: &mut Omissions) -> Result<PlannedSource, String> {
    let root = archive::source_root(SessionSourceKind::Antigravity).ok_or("找不到 Antigravity 数据目录")?;
    let mut planner = Planner {
        source: archive::source_name(SessionSourceKind::Antigravity),
        root: &root,
        omissions: &mut *omissions,
    };
    for brain in antigravity::all_sessions_dirs() {
        planner.omit_unsearched(&brain, &[]);
    }
    Ok(plan_listed(
        SessionSourceKind::Antigravity,
        root,
        selection,
        omissions,
        antigravity::get_projects()?,
        antigravity::get_sessions,
        antigravity_session_files,
    ))
}

// ── Writing ──

struct Writer<'a> {
    zip: ZipWriter<BufWriter<File>>,
    job: &'a JobHandle,
    omissions: &'a mut Omissions,
}

impl Writer<'_> {
    fn options(size: u64) -> SimpleFileOptions {
        SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .large_file(size >= u64::from(u32::MAX))
    }

    /// Copy one file; `Ok(None)` when it cannot be read (any more), which is
    /// listed as an omission instead of failing the whole export.
    fn add_file(&mut self, source: &str, file: &PlannedFile) -> Result<Option<ManifestFile>, String> {
        self.job.update(|job| job.current_item = Some(format!("{source}/{}", file.rel)));
        let mut input = match File::open(&file.abs) {
            Ok(input) => ReadErrors { file: input, failed: false },
            Err(error) => {
                self.omissions.add(source, read_failure(&error), file.rel.clone());
                self.job.update(|job| job.processed_files += 1);
                return Ok(None);
            }
        };
        let size = input.file.metadata().map(|meta| meta.len()).unwrap_or(file.size);
        // Another pass over an already compressed rollout gains nothing.
        let options = if codex::is_compressed_rollout(&file.abs) {
            Self::options(size).compression_method(CompressionMethod::Stored)
        } else {
            Self::options(size)
        };
        self.zip
            .start_file(archive::entry_name(source, &file.rel), options)
            .map_err(|e| format!("写入归档失败：{e}"))?;
        let copied = copy_with_progress(&mut input, &mut self.zip, self.job);
        let written = match copied {
            Ok(written) => written,
            Err(_) if self.job.cancelled() => return Err(CANCELLED.to_string()),
            Err(_) if input.failed => {
                self.zip
                    .abort_file()
                    .map_err(|e| format!("写入归档失败：{e}"))?;
                self.omissions
                    .add(source, OmissionReason::Unreadable, file.rel.clone());
                self.job.update(|job| job.processed_files += 1);
                return Ok(None);
            }
            Err(e) => return Err(format!("复制 {} 失败：{e}", file.abs.display())),
        };
        self.job.update(|job| job.processed_files += 1);
        Ok(Some(ManifestFile {
            path: file.rel.clone(),
            size: written,
            mtime: file.mtime,
        }))
    }

    fn add_bytes(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        self.zip
            .start_file(name, Self::options(bytes.len() as u64))
            .and_then(|_| self.zip.write_all(bytes).map_err(Into::into))
            .map_err(|e| format!("写入归档失败：{e}"))
    }
}

/// Remembers whether a failed copy was the source's fault (skip the file) or
/// the archive's (stop the export).
struct ReadErrors {
    file: File,
    failed: bool,
}

impl std::io::Read for ReadErrors {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let result = self.file.read(buf);
        self.failed = matches!(&result, Err(e) if e.kind() != std::io::ErrorKind::Interrupted);
        result
    }
}

fn jsonl_bytes(rows: impl IntoIterator<Item = String>) -> Vec<u8> {
    let mut out = String::new();
    for row in rows {
        out.push_str(&row);
        out.push('\n');
    }
    out.into_bytes()
}

/// Codex-wide side data for the exported sessions.
fn write_codex_extras(writer: &mut Writer, root: &Path, ids: &HashSet<String>) -> Result<(), String> {
    let id_list: Vec<String> = ids.iter().cloned().collect();
    let db = crate::provider_sync::sqlite_state::db_path(root);
    if db.is_file() {
        let rows = crate::provider_sync::sqlite_state::export_thread_rows(&db, &id_list)?;
        if !rows.is_empty() {
            let lines = rows.into_iter().map(|row| Value::Object(row).to_string());
            writer.add_bytes(archive::CODEX_THREADS, &jsonl_bytes(lines))?;
        }
    }

    if let Ok(file) = File::open(root.join("session_index.jsonl")) {
        let lines: Vec<String> = BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter(|line| {
                serde_json::from_str::<Value>(line.trim_start_matches('\u{feff}').trim())
                    .ok()
                    .and_then(|row| row.get("id")?.as_str().map(|id| ids.contains(id)))
                    .unwrap_or(false)
            })
            .collect();
        if !lines.is_empty() {
            writer.add_bytes(archive::CODEX_SESSION_INDEX, &jsonl_bytes(lines))?;
        }
    }

    write_viewer_meta(writer, "codex", archive::CODEX_VIEWER_META, ids)
}

/// Viewer aliases/tags of the exported sessions of a single-file source.
fn write_viewer_meta(writer: &mut Writer, source: &str, entry: &str, ids: &HashSet<String>) -> Result<(), String> {
    let mut meta = crate::metadata::try_load_metadata(source, "")?;
    meta.sessions.retain(|id, _| ids.contains(id));
    if !meta.sessions.is_empty() {
        let bytes = serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?;
        writer.add_bytes(entry, &bytes)?;
    }
    Ok(())
}

fn plan_source(
    kind: SessionSourceKind,
    selection: &SourceSelection,
    omissions: &mut Omissions,
) -> Option<PlannedSource> {
    // A source that is not installed here simply has nothing to export.
    if !archive::source_root(kind).is_some_and(|root| root.exists()) {
        return None;
    }
    let plan = match kind {
        SessionSourceKind::Claude => plan_claude(selection, omissions),
        SessionSourceKind::Codex => plan_codex(selection, omissions),
        SessionSourceKind::Grok => plan_grok(selection, omissions),
        SessionSourceKind::Omp => plan_omp(selection, omissions),
        SessionSourceKind::Gemini => plan_gemini(selection, omissions),
        SessionSourceKind::Antigravity => plan_antigravity(selection, omissions),
    };
    match plan {
        Ok(plan) => Some(plan),
        Err(error) => {
            omissions.add(archive::source_name(kind), OmissionReason::SourceFailed, error);
            None
        }
    }
}

pub(super) fn preview(request: &ExportRequest) -> Result<ExportPreview, String> {
    let mut omissions = Omissions::default();
    let mut plans = Vec::new();
    for selection in &request.sources {
        let kind = archive::transfer_kind(&selection.source)?;
        plans.extend(plan_source(kind, selection, &mut omissions));
    }
    let projects: Vec<&PlannedProject> = plans.iter().flat_map(|plan| &plan.projects).collect();
    Ok(ExportPreview {
        project_count: projects.len(),
        session_count: projects.iter().map(|project| project.sessions.len()).sum(),
        file_count: plans.iter().flat_map(PlannedSource::files).count() as u64,
        total_bytes: plans.iter().flat_map(PlannedSource::files).map(|file| file.size).sum(),
        omissions: omissions.into_list(),
    })
}

pub(super) fn run(job: &JobHandle, request: &ExportRequest, output: &Path) -> Result<(), String> {
    job.set_phase("scanning");
    let mut omissions = Omissions::default();
    let mut plans = Vec::new();
    for selection in &request.sources {
        let kind = archive::transfer_kind(&selection.source)?;
        job.update(|job| job.current_item = Some(selection.source.clone()));
        plans.extend(plan_source(kind, selection, &mut omissions));
        if job.cancelled() {
            return Err(CANCELLED.to_string());
        }
    }

    let total_files = plans.iter().flat_map(PlannedSource::files).count() as u64;
    let total_bytes: u64 = plans.iter().flat_map(PlannedSource::files).map(|file| file.size).sum();
    if total_files == 0 {
        return Err(match omissions.into_list().first().and_then(|omission| omission.examples.first()) {
            Some(example) => format!("所选范围内没有可导出的会话，无法导出的内容例如：{example}"),
            None => "所选范围内没有可导出的会话".to_string(),
        });
    }
    job.update(|job| {
        job.total_files = total_files;
        job.total_bytes = total_bytes;
    });

    let partial = output.with_extension("zip.partial");
    let result = write_archive(job, &plans, &partial, &mut omissions, true);
    let summary = match result {
        Ok(summary) => summary,
        Err(error) => {
            let _ = fs::remove_file(&partial);
            return Err(error);
        }
    };
    // Replaces an existing archive in one step: the save dialog already asked,
    // and the old one stays if this fails.
    if let Err(e) = fs::rename(&partial, output) {
        return Err(format!(
            "保存归档失败：{e}。已导出的内容保留在 {}，把它改名为 .zip 即可使用",
            partial.display()
        ));
    }
    let archive_bytes = fs::metadata(output).map(|meta| meta.len()).unwrap_or(0);
    let file_name = output
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("sessions.zip")
        .to_string();
    job.update(|job| {
        job.export_summary = Some(ExportSummary {
            output_path: output.to_string_lossy().into_owned(),
            file_name,
            archive_bytes,
            omissions: omissions.into_list(),
            ..summary
        });
    });
    Ok(())
}

/// Export every rollout of a test directory, without touching the user's
/// Codex data: no database, names or bookmarks.
#[cfg(test)]
pub(super) fn export_codex_home(home: &Path, output: &Path) -> Result<ExportSummary, String> {
    let mut omissions = Omissions::default();
    let selection = SourceSelection {
        source: "codex".to_string(),
        project_ids: None,
    };
    let plan = plan_codex_files(
        home.to_path_buf(),
        &selection,
        &HashMap::new(),
        &HashMap::new(),
        &mut omissions,
    );
    let job = JobHandle::for_test();
    let summary = write_archive(&job, &[plan], output, &mut omissions, false)?;
    Ok(ExportSummary {
        omissions: omissions.into_list(),
        ..summary
    })
}

fn write_archive(
    job: &JobHandle,
    plans: &[PlannedSource],
    partial: &Path,
    omissions: &mut Omissions,
    side_data: bool,
) -> Result<ExportSummary, String> {
    let file = File::create(partial).map_err(|e| format!("创建归档失败：{e}"))?;
    let mut writer = Writer {
        zip: ZipWriter::new(BufWriter::new(file)),
        job,
        omissions,
    };
    job.set_phase("copying");

    let mut manifest = Manifest {
        format: archive::FORMAT.to_string(),
        version: archive::VERSION,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        created_at: chrono::Utc::now().to_rfc3339(),
        host_os: archive::host_os().to_string(),
        file_count: 0,
        total_bytes: 0,
        sources: Vec::new(),
    };
    let mut project_count = 0;
    let mut session_count = 0;
    // (source, absolute primary path) → archive primary, for bookmarks.
    let mut primaries: HashMap<(String, String), String> = HashMap::new();

    for plan in plans {
        let source = archive::source_name(plan.kind);
        let mut manifest_source = ManifestSource {
            source: source.to_string(),
            projects: Vec::new(),
        };
        let mut session_ids = HashSet::new();
        for project in &plan.projects {
            let mut sessions = Vec::new();
            for session in &project.sessions {
                let mut files = Vec::new();
                for file in &session.files {
                    if let Some(written) = writer.add_file(source, file)? {
                        files.push(written);
                    }
                }
                if !files.iter().any(|file| file.path == session.primary) {
                    continue; // deleted while exporting
                }
                if let Some(primary) = session.files.iter().find(|f| f.rel == session.primary) {
                    primaries.insert(
                        (source.to_string(), primary.abs.to_string_lossy().into_owned()),
                        session.primary.clone(),
                    );
                }
                session_ids.insert(session.id.clone());
                sessions.push(ManifestSession {
                    id: session.id.clone(),
                    primary: session.primary.clone(),
                    files,
                });
            }
            let mut files = Vec::new();
            for file in &project.files {
                if let Some(written) = writer.add_file(source, file)? {
                    files.push(written);
                }
            }
            if sessions.is_empty() && files.is_empty() {
                continue;
            }
            project_count += 1;
            session_count += sessions.len();
            manifest_source.projects.push(ManifestProject {
                id: project.id.clone(),
                name: project.name.clone(),
                path: project.path.clone(),
                sessions,
                files,
            });
        }
        if side_data && plan.kind == SessionSourceKind::Codex && !session_ids.is_empty() {
            job.update(|job| job.current_item = Some("codex state".to_string()));
            write_codex_extras(&mut writer, &plan.root, &session_ids)?;
        }
        // Claude keeps this file in the project directory; Codex is above.
        let viewer_meta = match plan.kind {
            SessionSourceKind::Claude | SessionSourceKind::Codex => None,
            SessionSourceKind::Gemini => Some(archive::GEMINI_VIEWER_META),
            SessionSourceKind::Grok => Some(archive::GROK_VIEWER_META),
            SessionSourceKind::Omp => Some(archive::OMP_VIEWER_META),
            SessionSourceKind::Antigravity => Some(archive::ANTIGRAVITY_VIEWER_META),
        };
        if let Some(entry) = viewer_meta.filter(|_| !session_ids.is_empty()) {
            write_viewer_meta(&mut writer, source, entry, &session_ids)?;
        }
        if !manifest_source.projects.is_empty() {
            manifest.sources.push(manifest_source);
        }
    }
    if session_count == 0 {
        return Err("所选范围内没有可导出的会话".to_string());
    }

    let bookmarks = if side_data {
        crate::bookmarks::load_bookmarks()?.bookmarks
    } else {
        Vec::new()
    };
    let bookmarks: Vec<ArchivedBookmark> = bookmarks
        .into_iter()
        .filter_map(|bookmark| {
            // Codex may have compressed or archived the thread since.
            let current = (bookmark.source == "codex")
                .then(|| codex::resolve_rollout_path(Path::new(&bookmark.file_path)))
                .flatten()
                .unwrap_or_else(|| PathBuf::from(&bookmark.file_path));
            let canonical = fs::canonicalize(&current).ok();
            let primary = [
                Some(current.clone()),
                Some(crate::paths::strip_verbatim(&current)),
                canonical.as_deref().map(crate::paths::strip_verbatim),
                canonical,
            ]
            .into_iter()
            .flatten()
            .find_map(|path| {
                let path = path.to_string_lossy().into_owned();
                primaries.get(&(bookmark.source.clone(), path)).cloned()
            })?;
            Some(ArchivedBookmark {
                source: bookmark.source.clone(),
                primary,
                bookmark,
            })
        })
        .collect();
    if !bookmarks.is_empty() {
        let bytes = serde_json::to_vec_pretty(&bookmarks).map_err(|e| e.to_string())?;
        writer.add_bytes(archive::BOOKMARKS, &bytes)?;
    }

    let all = manifest.sources.iter().flat_map(|source| {
        source.projects.iter().flat_map(|project| {
            project
                .files
                .iter()
                .chain(project.sessions.iter().flat_map(|session| session.files.iter()))
        })
    });
    let (file_count, total_bytes) = all.fold((0u64, 0u64), |(count, bytes), file| (count + 1, bytes + file.size));
    manifest.file_count = file_count;
    manifest.total_bytes = total_bytes;
    manifest.version = archive::version_for(&manifest.sources);

    job.set_phase("finishing");
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    writer.add_bytes(archive::MANIFEST, &manifest_bytes)?;
    let buffered = writer
        .zip
        .finish()
        .map_err(|e| format!("完成归档失败：{e}"))?;
    let file = buffered
        .into_inner()
        .map_err(|e| format!("写入归档失败：{}", e.error()))?;
    file.sync_all().map_err(|e| format!("写入归档失败：{e}"))?;

    Ok(ExportSummary {
        output_path: String::new(),
        file_name: String::new(),
        project_count,
        session_count,
        file_count,
        total_bytes,
        archive_bytes: 0,
        omissions: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::session::SessionIndexEntry;

    #[test]
    fn plan_listed_exports_antigravity_fts_artifacts_and_omits_empty_fts_as_unsupported() {
        let root = std::env::temp_dir().join(format!("asv-export-fts-{}", uuid::Uuid::new_v4()));
        let app_root = root.join("antigravity");
        let brain_dir = app_root.join("brain/conv-with-artifacts");
        let ann_dir = app_root.join("annotations");
        fs::create_dir_all(&brain_dir).unwrap();
        fs::create_dir_all(&ann_dir).unwrap();
        fs::write(brain_dir.join("implementation_plan.md"), "# Plan\n").unwrap();
        fs::write(ann_dir.join("conv-with-artifacts.pbtxt"), "title:\"Test\"\n").unwrap();

        let db_path = app_root.join("conversation_summaries.db");
        let with_artifacts_path = antigravity::fts_session_path(&db_path, "conv-with-artifacts");
        let empty_fts_path = antigravity::fts_session_path(&db_path, "conv-fts-only");

        let project = ProjectEntry {
            source: "antigravity".to_string(),
            id: "/workspace/demo".to_string(),
            display_path: "/workspace/demo".to_string(),
            short_name: "demo".to_string(),
            session_count: 2,
            last_modified: None,
            model_provider: None,
            alias: None,
            path_exists: false,
            is_virtual: false,
            worktree_of: None,
            worktree_name: None,
        };
        let sessions = vec![
            SessionIndexEntry {
                source: "antigravity".to_string(),
                session_id: "conv-with-artifacts".to_string(),
                file_path: with_artifacts_path.to_string_lossy().into_owned(),
                fts_recovered: true,
                ..Default::default()
            },
            SessionIndexEntry {
                source: "antigravity".to_string(),
                session_id: "conv-fts-only".to_string(),
                file_path: empty_fts_path.to_string_lossy().into_owned(),
                fts_recovered: true,
                ..Default::default()
            },
        ];

        let selection = SourceSelection {
            source: "antigravity".to_string(),
            project_ids: None,
        };
        let mut omissions = Omissions::default();
        let planned = plan_listed(
            SessionSourceKind::Antigravity,
            root.clone(),
            &selection,
            &mut omissions,
            vec![project],
            |_| Ok(sessions.clone()),
            antigravity_session_files,
        );

        let _ = fs::remove_dir_all(&root);

        assert_eq!(planned.projects.len(), 1);
        assert_eq!(planned.projects[0].sessions.len(), 1);
        let kept = &planned.projects[0].sessions[0];
        assert_eq!(kept.id, "conv-with-artifacts");
        assert_eq!(
            kept.primary,
            "antigravity/brain/conv-with-artifacts/implementation_plan.md"
        );
        let rels: Vec<&str> = kept.files.iter().map(|f| f.rel.as_str()).collect();
        assert!(rels.contains(&"antigravity/brain/conv-with-artifacts/implementation_plan.md"));
        assert!(rels.contains(&"antigravity/annotations/conv-with-artifacts.pbtxt"));
        assert!(!rels.iter().any(|rel| rel.contains("conversation_summaries.db")));

        let omission_list = omissions.into_list();
        assert_eq!(omission_list.len(), 1);
        assert_eq!(omission_list[0].reason, OmissionReason::Unsupported);
        assert_eq!(omission_list[0].count, 1);
    }
}
