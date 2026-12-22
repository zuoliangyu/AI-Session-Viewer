//! Token usage stats for sources without their own stats index (Gemini CLI,
//! Antigravity, Grok, Oh My Pi), following cc-switch's accounting rules.
//!
//! Each provider turns its own usage fields into billing streams
//! ([`TranscriptUsage`]) and describes itself through a [`Backend`]; this
//! module caches usage per file (by mtime), prices it with the current price
//! table on every read, and aggregates the same views Claude/Codex offer:
//! overview, request log, project ranking and per-session cost.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use chrono_tz::Tz;
use parking_lot::Mutex;
use rayon::prelude::*;

use crate::models::pricing::{self, TokenCounts};
use crate::models::project::ProjectEntry;
use crate::models::stats::{
    ProjectCostEntry, RequestRecord, SessionCostSummary, TokenUsageSummary,
};
use crate::provider::{antigravity, gemini, grok, omp};
use crate::state::FileSignature;
use crate::usage_ledger::{
    self, DeletedFile, DeletedView, FileUsage, LedgerRequest, LiveFile, UsageLedger,
};

/// Parser version of these sources' usage ledger entries. Raise it whenever a
/// `transcript_usage` counts differently, so existing files are recorded again.
const PARSER_VERSION: u32 = 1;

/// One model request, already split into billing streams.
#[derive(Debug, Clone, Default)]
pub(crate) struct TranscriptUsage {
    /// Matches the `DisplayMessage.uuid` of the reply, for deep links.
    pub message_uuid: Option<String>,
    /// RFC 3339; empty when the transcript has no timestamp.
    pub timestamp: String,
    pub model: String,
    pub tokens: TokenCounts,
    /// Cost the tool itself reported (Grok `costUsdTicks`, OMP `cost`).
    pub reported_cost_usd: Option<f64>,
    /// The reported cost is only a lower bound (Grok `costIsPartial`).
    pub reported_cost_partial: bool,
    pub duration_ms: Option<u64>,
    /// Identifies the request across files, for sources whose forks copy
    /// history (OMP). Repeats are billed to the first session listed.
    pub dedup_key: Option<String>,
}

/// One session's usage files and where its requests are attributed.
pub(crate) struct SessionRef {
    pub project_id: String,
    pub session_id: String,
    /// The session file the UI knows (bills and deep links point here).
    pub file_path: String,
    /// Files carrying the session's usage: the transcript itself, a sidecar
    /// such as Grok's `updates.jsonl`, or sub-agent transcripts.
    pub usage_paths: Vec<PathBuf>,
}

/// How a source exposes its usage.
pub(crate) struct Backend {
    pub source: &'static str,
    /// Every session. Sources that set `dedup_key` list the oldest first.
    pub sessions: fn() -> Vec<SessionRef>,
    /// The session (with its usage files) behind one validated session file.
    pub session_for_file: fn(&Path) -> Option<SessionRef>,
    pub parse_usage: fn(&Path) -> Result<Vec<TranscriptUsage>, String>,
    /// Directories holding this source's usage files (for cache pruning).
    pub roots: fn() -> Vec<PathBuf>,
    pub projects: fn() -> Result<Vec<ProjectEntry>, String>,
}

fn gemini_roots() -> Vec<PathBuf> {
    gemini::get_sessions_dir().into_iter().collect()
}

fn antigravity_roots() -> Vec<PathBuf> {
    antigravity::all_sessions_dirs()
}

fn omp_roots() -> Vec<PathBuf> {
    omp::get_sessions_dir().into_iter().collect()
}

static BACKENDS: [Backend; 4] = [
    Backend {
        source: gemini::SOURCE,
        sessions: gemini::usage_sessions,
        session_for_file: gemini::usage_session_for_file,
        parse_usage: gemini::transcript_usage,
        roots: gemini_roots,
        projects: gemini::get_projects,
    },
    Backend {
        source: antigravity::SOURCE,
        sessions: antigravity::usage_sessions,
        session_for_file: antigravity::usage_session_for_file,
        parse_usage: antigravity::transcript_usage,
        roots: antigravity_roots,
        projects: antigravity::get_projects,
    },
    Backend {
        source: "grok",
        sessions: grok::usage_sessions,
        session_for_file: grok::usage_session_for_file,
        parse_usage: grok::transcript_usage,
        roots: grok::usage_roots,
        projects: grok::get_projects,
    },
    Backend {
        source: "omp",
        sessions: omp::usage_sessions,
        session_for_file: omp::usage_session_for_file,
        parse_usage: omp::transcript_usage,
        roots: omp_roots,
        projects: omp::get_projects,
    },
];

fn backend(source: &str) -> Result<&'static Backend, String> {
    BACKENDS
        .iter()
        .find(|backend| backend.source == source)
        .ok_or_else(|| format!("Unknown source: {source}"))
}

pub(crate) fn is_transcript_source(source: &str) -> bool {
    backend(source).is_ok()
}

/// The parsed usage of one file.
#[derive(Clone, Default)]
struct ParsedUsage {
    requests: Arc<Vec<TranscriptUsage>>,
    /// The content that was parsed; `None` when the file could not be read
    /// completely, so that the ledger keeps its earlier record.
    signature: Option<FileSignature>,
}

type UsageCache = HashMap<PathBuf, (FileSignature, ParsedUsage)>;

fn usage_cache() -> &'static Mutex<UsageCache> {
    static CACHE: OnceLock<Mutex<UsageCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn usage_for(backend: &Backend, path: &Path) -> ParsedUsage {
    let Some(before) = FileSignature::of(path) else {
        return ParsedUsage::default();
    };
    if let Some((cached, usage)) = usage_cache().lock().get(path) {
        if *cached == before {
            return usage.clone();
        }
    }
    let parsed = (backend.parse_usage)(path);
    let mut usage = ParsedUsage {
        signature: parsed.is_ok().then_some(before),
        requests: Arc::new(parsed.unwrap_or_default()),
    };
    // A transcript written to while it was parsed is read again next time.
    if FileSignature::of(path) == Some(before) {
        usage_cache()
            .lock()
            .insert(path.to_path_buf(), (before, usage.clone()));
    } else {
        usage.signature = None;
    }
    usage
}

/// cc-switch's cost rule: a complete self-reported cost wins; otherwise the
/// local price; a partial (lower-bound) report is used only when the model
/// has no local price.
fn request_cost(usage: &TranscriptUsage) -> (f64, bool) {
    let priced = pricing::is_priced(&usage.model);
    match usage.reported_cost_usd {
        Some(reported) if !usage.reported_cost_partial => (reported, true),
        _ if priced => (pricing::compute_cost(&usage.model, &usage.tokens), true),
        Some(lower_bound) => (lower_bound, false),
        None => (0.0, false),
    }
}

fn to_record(source: &str, session: &SessionRef, usage: &TranscriptUsage) -> RequestRecord {
    let tokens = &usage.tokens;
    let (cost_usd, is_priced) = request_cost(usage);
    RequestRecord {
        timestamp: usage.timestamp.clone(),
        source: source.to_string(),
        project_id: session.project_id.clone(),
        session_id: session.session_id.clone(),
        file_path: session.file_path.clone(),
        model: usage.model.clone(),
        input_tokens: tokens.input,
        output_tokens: tokens.output,
        cache_read_tokens: tokens.cache_read,
        cache_creation_tokens: tokens.cache_write_5m + tokens.cache_write_1h,
        total_tokens: tokens.prompt_tokens() + tokens.output,
        cost_usd,
        is_priced,
        duration_ms: usage.duration_ms,
        message_uuid: usage.message_uuid.clone(),
        source_deleted: false,
    }
}

/// The usage of every session's files, in the order of `usage_paths`.
fn parse_sessions(backend: &Backend, sessions: &[SessionRef]) -> Vec<Vec<ParsedUsage>> {
    sessions
        .par_iter()
        .map(|session| {
            session
                .usage_paths
                .iter()
                .map(|path| usage_for(backend, path))
                .collect()
        })
        .collect()
}

/// Bill in session order so that a request copied into several files goes to
/// the first session that has it; deleted files only add what no existing file
/// has.
fn bill(
    source: &str,
    sessions: &[SessionRef],
    parsed: &[Vec<ParsedUsage>],
    deleted: &[DeletedSession],
) -> Vec<RequestRecord> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut records = Vec::new();
    for (session, files) in sessions.iter().zip(parsed) {
        for usage in files.iter().flat_map(|file| file.requests.iter()) {
            if usage.dedup_key.as_deref().is_some_and(|key| !seen.insert(key)) {
                continue;
            }
            records.push(to_record(source, session, usage));
        }
    }
    for file in deleted {
        for usage in &file.requests {
            if usage.dedup_key.as_deref().is_some_and(|key| !seen.insert(key)) {
                continue;
            }
            records.push(RequestRecord {
                source_deleted: true,
                ..to_record(source, &file.session, usage)
            });
        }
    }
    records
}

/// Requests of existing files only.
fn records_for_sessions(backend: &Backend, sessions: &[SessionRef]) -> Vec<RequestRecord> {
    bill(backend.source, sessions, &parse_sessions(backend, sessions), &[])
}

// ── Usage ledger ────────────────────────────────────────────────────────────

/// One deleted usage file and the session it belonged to.
struct DeletedSession {
    session: SessionRef,
    requests: Vec<TranscriptUsage>,
}

type DeletedViews = HashMap<&'static str, DeletedView<Vec<DeletedSession>>>;

fn deleted_views() -> &'static Mutex<DeletedViews> {
    static VIEWS: OnceLock<Mutex<DeletedViews>> = OnceLock::new();
    VIEWS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// How the ledger recognises a usage file wherever it lives: the session id,
/// which every tool keeps when a session is moved, archived or imported.
/// Gemini can write several files for one id, so the file name (which does not
/// change when an old `.json` becomes a `.jsonl`) is added; an OMP sub-agent is
/// known by its session and file name.
fn identity_of(source: &str, session: &SessionRef, index: usize) -> String {
    let path = &session.usage_paths[index];
    let name = |part: Option<&std::ffi::OsStr>| {
        part.map(|text| text.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if source == gemini::SOURCE {
        format!("{}/{}", session.session_id, name(path.file_stem()))
    } else if index == 0 {
        session.session_id.clone()
    } else {
        format!("{}/{}", session.session_id, name(path.file_name()))
    }
}

fn live_files(source: &str, sessions: &[SessionRef], parsed: &[Vec<ParsedUsage>]) -> Vec<LiveFile> {
    let mut live = Vec::new();
    for (session, files) in sessions.iter().zip(parsed) {
        for (index, usage) in files.iter().enumerate() {
            live.push(LiveFile {
                path: session.usage_paths[index].to_string_lossy().into_owned(),
                identity: identity_of(source, session, index),
                project_id: session.project_id.clone(),
                session_id: session.session_id.clone(),
                session_path: session.file_path.clone(),
                signature: usage.signature,
            });
        }
    }
    live
}

fn usage_by_path<'a>(
    sessions: &'a [SessionRef],
    parsed: &'a [Vec<ParsedUsage>],
) -> HashMap<std::borrow::Cow<'a, str>, &'a ParsedUsage> {
    sessions
        .iter()
        .zip(parsed)
        .flat_map(|(session, files)| session.usage_paths.iter().zip(files))
        .map(|(path, usage)| (path.to_string_lossy(), usage))
        .collect()
}

fn to_ledger(usage: &ParsedUsage) -> FileUsage {
    let requests = usage
        .requests
        .iter()
        .map(|usage| LedgerRequest {
            request_id: usage.dedup_key.clone(),
            message_uuid: usage.message_uuid.clone(),
            timestamp: usage.timestamp.clone(),
            model: usage.model.clone(),
            tokens: usage.tokens,
            reported_cost_usd: usage.reported_cost_usd,
            reported_cost_partial: usage.reported_cost_partial,
            duration_ms: usage.duration_ms,
            ..LedgerRequest::default()
        })
        .collect();
    FileUsage {
        requests,
        ..FileUsage::default()
    }
}

fn from_ledger(files: Vec<DeletedFile>) -> Vec<DeletedSession> {
    let mut deleted: Vec<DeletedSession> = files
        .into_iter()
        .map(|file| DeletedSession {
            session: SessionRef {
                project_id: file.project_id,
                session_id: file.session_id,
                file_path: file.session_path,
                usage_paths: vec![PathBuf::from(file.path)],
            },
            requests: file
                .usage
                .requests
                .into_iter()
                .map(|request| TranscriptUsage {
                    message_uuid: request.message_uuid,
                    timestamp: request.timestamp,
                    model: request.model,
                    tokens: request.tokens,
                    reported_cost_usd: request.reported_cost_usd,
                    reported_cost_partial: request.reported_cost_partial,
                    duration_ms: request.duration_ms,
                    dedup_key: request.request_id,
                })
                .collect(),
        })
        .collect();
    // Oldest first, like the sessions: a copied request goes to the original.
    deleted.sort_by_cached_key(|file| {
        let started = file.requests.iter().map(|usage| usage.timestamp.clone()).min();
        (started, file.session.file_path.clone())
    });
    deleted
}

/// Record the parsed files and pick up the usage of deleted ones.
fn reconcile(
    ledger: &UsageLedger,
    source: &str,
    sessions: &[SessionRef],
    parsed: &[Vec<ParsedUsage>],
    view: &mut DeletedView<Vec<DeletedSession>>,
) -> Arc<Vec<DeletedSession>> {
    let live = live_files(source, sessions, parsed);
    let usage = usage_by_path(sessions, parsed);
    let result = ledger.reconcile(source, PARSER_VERSION, &live, view.known(), &|file| {
        usage.get(file.path.as_str()).map(|usage| to_ledger(usage))
    });
    view.apply(result, from_ledger);
    view.files.clone()
}

pub(crate) fn usage_roots(source: &str) -> Vec<PathBuf> {
    backend(source).map(|backend| (backend.roots)()).unwrap_or_default()
}

/// Record the sessions stored at `paths`: session files, or Grok's session
/// directories. Other directories (OMP artifacts) belong to a session file.
pub(crate) fn record_paths(
    ledger: &UsageLedger,
    source: &str,
    paths: &[PathBuf],
) -> Result<(), String> {
    record_sessions(ledger, backend(source)?, paths)
}

fn record_sessions(ledger: &UsageLedger, backend: &Backend, paths: &[PathBuf]) -> Result<(), String> {
    let sessions: Vec<SessionRef> = paths
        .iter()
        .filter_map(|path| {
            if path.is_dir() {
                (backend.session_for_file)(&path.join(grok::CHAT_HISTORY_FILE))
            } else {
                (backend.session_for_file)(path)
            }
        })
        .collect();
    let parsed = parse_sessions(backend, &sessions);
    let usage = usage_by_path(&sessions, &parsed);
    let live = live_files(backend.source, &sessions, &parsed);
    ledger.record(backend.source, PARSER_VERSION, &live, &|file| {
        usage.get(file.path.as_str()).map(|usage| to_ledger(usage))
    })
}

// ── Queries ─────────────────────────────────────────────────────────────────

/// Every request of a source, with current prices.
pub(crate) fn collect_requests(source: &str) -> Result<Vec<RequestRecord>, String> {
    let backend = backend(source)?;
    let sessions = (backend.sessions)();
    let live: HashSet<&Path> = sessions
        .iter()
        .flat_map(|session| session.usage_paths.iter().map(PathBuf::as_path))
        .collect();
    let roots = (backend.roots)();
    // Drop this source's deleted files; keep the other sources' entries.
    usage_cache().lock().retain(|path, _| {
        live.contains(path.as_path()) || !roots.iter().any(|root| path.starts_with(root))
    });
    let parsed = parse_sessions(backend, &sessions);
    let deleted = match usage_ledger::shared() {
        Some(ledger) => {
            let mut views = deleted_views().lock();
            let view = views.entry(backend.source).or_default();
            reconcile(ledger, backend.source, &sessions, &parsed, view)
        }
        None => Arc::default(),
    };
    Ok(bill(backend.source, &sessions, &parsed, &deleted))
}

/// Requests of one already-validated session file.
pub(crate) fn collect_requests_for_file(
    source: &str,
    path: &Path,
    file_path: &str,
) -> Result<Vec<RequestRecord>, String> {
    let backend = backend(source)?;
    let mut session =
        (backend.session_for_file)(path).ok_or_else(|| "Failed to read session metadata".to_string())?;
    // Only a source with copied history needs its other sessions: a request
    // billed to an older session must not appear on this bill as well.
    let has_copies = session
        .usage_paths
        .iter()
        .any(|path| {
            let usage = usage_for(backend, path);
            usage.requests.iter().any(|usage| usage.dedup_key.is_some())
        });
    if has_copies {
        let id = session.session_id.clone();
        let sessions = (backend.sessions)();
        if sessions.iter().any(|other| other.session_id == id) {
            let mut records = records_for_sessions(backend, &sessions);
            records.retain(|record| record.session_id == id);
            for record in &mut records {
                record.file_path = file_path.to_string();
            }
            return Ok(records);
        }
    }
    session.file_path = file_path.to_string();
    Ok(records_for_sessions(backend, std::slice::from_ref(&session)))
}

pub(crate) fn session_cost(
    source: &str,
    path: &Path,
    file_path: &str,
) -> Result<SessionCostSummary, String> {
    let records = collect_requests_for_file(source, path, file_path)?;
    Ok(crate::stats::materialise_session_summary(source, file_path, records))
}

pub(crate) fn get_stats(source: &str, time_zone: Tz) -> Result<TokenUsageSummary, String> {
    Ok(crate::stats::summarise_records(
        &collect_requests(source)?,
        time_zone,
        |_| None,
    ))
}

pub(crate) fn project_costs(source: &str) -> Result<Vec<ProjectCostEntry>, String> {
    let records = collect_requests(source)?;
    let names: HashMap<String, String> = (backend(source)?.projects)()
        .unwrap_or_default()
        .into_iter()
        .map(|project| (project.id, project.short_name))
        .collect();
    Ok(crate::stats::project_costs_from_records(source, &records, |id| {
        names.get(id).cloned().unwrap_or_else(|| id.to_string())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(file: &str, timestamp: &str, model: &str, input: u64, cache_read: u64, output: u64) -> RequestRecord {
        let usage = TranscriptUsage {
            timestamp: timestamp.to_string(),
            model: model.to_string(),
            tokens: TokenCounts {
                input,
                cache_read,
                output,
                ..TokenCounts::default()
            },
            ..TranscriptUsage::default()
        };
        let session = SessionRef {
            project_id: "p".to_string(),
            session_id: file.to_string(),
            file_path: file.to_string(),
            usage_paths: vec![PathBuf::from(file)],
        };
        to_record("gemini", &session, &usage)
    }

    #[test]
    fn self_reported_cost_wins_unless_partial() {
        let usage = |model: &str, reported: Option<f64>, partial: bool| TranscriptUsage {
            model: model.to_string(),
            tokens: TokenCounts { input: 1_000_000, ..TokenCounts::default() },
            reported_cost_usd: reported,
            reported_cost_partial: partial,
            ..TranscriptUsage::default()
        };
        assert_eq!(request_cost(&usage("no-such-model", Some(0.25), false)), (0.25, true));
        assert_eq!(request_cost(&usage("no-such-model", Some(0.25), true)), (0.25, false));
        assert_eq!(request_cost(&usage("no-such-model", None, false)), (0.0, false));
        let local = pricing::compute_cost("gpt-4o", &usage("gpt-4o", None, false).tokens);
        assert_eq!(request_cost(&usage("gpt-4o", Some(0.0001), true)), (local, true));
    }

    #[test]
    fn requests_copied_by_a_fork_are_billed_once_to_the_first_session() {
        fn parse(path: &Path) -> Result<Vec<TranscriptUsage>, String> {
            Ok(std::fs::read_to_string(path)
                .map_err(|error| error.to_string())?
                .lines()
                .map(|key| TranscriptUsage {
                    model: key.to_string(),
                    dedup_key: (key != "anonymous").then(|| key.to_string()),
                    ..TranscriptUsage::default()
                })
                .collect())
        }
        let backend = Backend {
            source: "omp",
            sessions: Vec::new,
            session_for_file: |_| None,
            parse_usage: parse,
            roots: Vec::new,
            projects: || Ok(Vec::new()),
        };
        let dir = std::env::temp_dir().join(format!("asv-usage-dedup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let session = |name: &str, content: &str| {
            let path = dir.join(name);
            std::fs::write(&path, content).unwrap();
            SessionRef {
                project_id: "p".to_string(),
                session_id: name.to_string(),
                file_path: path.to_string_lossy().into_owned(),
                usage_paths: vec![path],
            }
        };
        let sessions = [session("parent", "a\nb\nanonymous"), session("fork", "a\nb\nanonymous\nc")];
        let billed: Vec<(String, String)> = records_for_sessions(&backend, &sessions)
            .into_iter()
            .map(|record| (record.session_id, record.model))
            .collect();
        let expected: Vec<(String, String)> = [
            ("parent", "a"),
            ("parent", "b"),
            ("parent", "anonymous"),
            ("fork", "anonymous"),
            ("fork", "c"),
        ]
        .into_iter()
        .map(|(session, model)| (session.to_string(), model.to_string()))
        .collect();
        assert_eq!(billed, expected);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn deleted_sessions_keep_their_usage_and_copies_are_billed_once() {
        fn session_for_file(path: &Path) -> Option<SessionRef> {
            let id = path.file_stem()?.to_str()?.to_string();
            path.is_file().then(|| SessionRef {
                project_id: "p".to_string(),
                session_id: id,
                file_path: path.to_string_lossy().into_owned(),
                usage_paths: vec![path.to_path_buf()],
            })
        }
        /// One request per line: `<key> <minute>`; `!` makes the file unreadable.
        fn parse(path: &Path) -> Result<Vec<TranscriptUsage>, String> {
            let content = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
            if content.starts_with('!') {
                return Err("damaged".to_string());
            }
            Ok(content
                .lines()
                .map(|line| TranscriptUsage {
                    message_uuid: Some(line.to_string()),
                    timestamp: format!("2026-11-01T00:0{}:00Z", &line[line.len() - 1..]),
                    model: "no-such-model".to_string(),
                    tokens: TokenCounts { input: 1, cache_read: 2, cache_write_5m: 3, cache_write_1h: 0, output: 4 },
                    reported_cost_usd: Some(0.25),
                    dedup_key: Some(line.to_string()),
                    ..TranscriptUsage::default()
                })
                .collect())
        }
        let backend = Backend {
            source: "omp",
            sessions: Vec::new,
            session_for_file,
            parse_usage: parse,
            roots: Vec::new,
            projects: || Ok(Vec::new()),
        };
        let dir = crate::usage_ledger::tests::LedgerDir::new();
        let parent = dir.root.join("parent.jsonl");
        let fork = dir.root.join("fork.jsonl");
        std::fs::write(&parent, "a 1\nb 2").unwrap();
        std::fs::write(&fork, "a 1\nc 3").unwrap();

        let mut view = DeletedView::default();
        let mut totals = || {
            let sessions: Vec<SessionRef> =
                [&parent, &fork].into_iter().filter_map(|path| session_for_file(path)).collect();
            let parsed = parse_sessions(&backend, &sessions);
            let deleted = reconcile(&dir.ledger, "omp", &sessions, &parsed, &mut view);
            let records = bill("omp", &sessions, &parsed, &deleted);
            let gone = records.iter().filter(|record| record.source_deleted).count();
            let cost: f64 = records.iter().map(|record| record.cost_usd).sum();
            (records.len(), gone, cost)
        };
        assert_eq!(totals(), (3, 0, 0.75));

        // Damaged while it still exists: not deleted, but what was recorded
        // is not overwritten either.
        std::fs::write(&fork, "!").unwrap();
        assert_eq!(totals(), (2, 0, 0.5));
        std::fs::remove_file(&fork).unwrap();
        assert_eq!(totals(), (3, 1, 0.75));

        // The original goes too. "a" is in both records and counts once.
        std::fs::remove_file(&parent).unwrap();
        assert_eq!(totals(), (3, 3, 0.75));

        // Restored, then deleted again without the statistics looking at it.
        std::fs::write(&fork, "a 1\nc 3\nd 4").unwrap();
        assert_eq!(totals(), (4, 1, 1.0));
        std::fs::write(&fork, "a 1\nc 3\nd 4\ne 5").unwrap();
        record_sessions(&dir.ledger, &backend, std::slice::from_ref(&fork)).unwrap();
        std::fs::remove_file(&fork).unwrap();
        assert_eq!(totals(), (5, 5, 1.25));
        usage_cache().lock().retain(|path, _| !path.starts_with(&dir.root));
    }

    #[test]
    fn summarises_records_by_day_model_and_session() {
        let records = vec![
            record("a", "2026-11-29T09:44:14.803Z", "m1", 100, 50, 10),
            record("a", "2026-11-29T10:00:00.000Z", "m1", 10, 0, 5),
            record("b", "2026-11-30T01:00:00.000Z", "m2", 1, 1, 1),
        ];
        let summary = crate::stats::summarise_records(&records, Tz::UTC, |_| None);
        assert_eq!(summary.session_count, 2);
        assert_eq!(summary.message_count, 3);
        assert_eq!(summary.total_input_tokens, 111);
        assert_eq!(summary.total_cache_read_tokens, 51);
        assert_eq!(summary.total_tokens, 178);
        assert_eq!(summary.tokens_by_model["m1"], 175);
        assert_eq!(summary.daily_tokens.len(), 2);
        let ratio = summary.daily_tokens[0].cache_hit_ratio_by_model["m1"];
        assert!((ratio - 50.0 / 160.0).abs() < 1e-9);
    }
}
