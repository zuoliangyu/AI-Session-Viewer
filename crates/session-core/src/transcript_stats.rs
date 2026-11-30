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
use crate::state::file_modified_key;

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
    antigravity::get_sessions_dirs().into_iter().flatten().collect()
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

type UsageCache = HashMap<PathBuf, (u64, Arc<Vec<TranscriptUsage>>)>;

fn usage_cache() -> &'static Mutex<UsageCache> {
    static CACHE: OnceLock<Mutex<UsageCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn usage_for(backend: &Backend, path: &Path) -> Arc<Vec<TranscriptUsage>> {
    let Ok(key) = file_modified_key(path) else {
        return Arc::new(Vec::new());
    };
    if let Some((cached_key, usage)) = usage_cache().lock().get(path) {
        if *cached_key == key {
            return usage.clone();
        }
    }
    let usage = Arc::new((backend.parse_usage)(path).unwrap_or_default());
    usage_cache()
        .lock()
        .insert(path.to_path_buf(), (key, usage.clone()));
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
    }
}

fn records_for_sessions(backend: &Backend, sessions: &[SessionRef]) -> Vec<RequestRecord> {
    sessions
        .par_iter()
        .flat_map_iter(|session| {
            session
                .usage_paths
                .iter()
                .flat_map(|path| {
                    usage_for(backend, path)
                        .iter()
                        .map(|usage| to_record(backend.source, session, usage))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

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
    Ok(records_for_sessions(backend, &sessions))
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
