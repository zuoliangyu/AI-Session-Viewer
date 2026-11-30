use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chrono::DateTime;
use chrono_tz::Tz;
use parking_lot::Mutex;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::models::pricing;
use crate::models::stats::{
    DailyTokenEntry, ProjectCostEntry, RequestLogPage, RequestRecord, SessionCostSummary,
    TokenUsageSummary,
};
use crate::parser::path_encoder::{decode_project_path_validated, get_projects_dir};
use crate::provider::codex;
use crate::state::FileSignature;

// ── Public entry point ──────────────────────────────────────────────────────

pub fn get_stats(source: &str, time_zone: Option<&str>) -> Result<TokenUsageSummary, String> {
    let time_zone = parse_time_zone(time_zone)?;
    match source {
        "claude" => get_claude_stats(time_zone),
        "codex" => codex::get_stats(time_zone),
        _ if crate::transcript_stats::is_transcript_source(source) => {
            crate::transcript_stats::get_stats(source, time_zone)
        }
        _ => Err(format!("Unknown source: {}", source)),
    }
}

fn parse_time_zone(time_zone: Option<&str>) -> Result<Tz, String> {
    time_zone
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("UTC")
        .parse::<Tz>()
        .map_err(|_| format!("无效时区: {}", time_zone.unwrap_or("")))
}

pub(crate) fn date_in_time_zone(timestamp: &str, time_zone: Tz) -> Option<String> {
    DateTime::parse_from_rfc3339(timestamp).ok().map(|value| {
        value
            .with_timezone(&time_zone)
            .format("%Y-%m-%d")
            .to_string()
    })
}

/// Filter parameters for the paginated request log.
#[derive(Debug, Default, Clone)]
pub struct RequestLogFilter {
    pub source: String,
    pub project_id: Option<String>,
    pub session_id: Option<String>,
    /// Inclusive YYYY-MM-DD lower bound in `time_zone`.
    pub start_date: Option<String>,
    /// Inclusive YYYY-MM-DD upper bound in `time_zone`.
    pub end_date: Option<String>,
    pub model: Option<String>,
    pub time_zone: Option<String>,
}

pub fn get_request_log(
    filter: RequestLogFilter,
    page: usize,
    page_size: usize,
) -> Result<RequestLogPage, String> {
    let time_zone = parse_time_zone(filter.time_zone.as_deref())?;
    // Codex shares its per-file usage cache with overview and cost summaries.
    // Filtering and time-zone bucketing are applied to the current request.
    if filter.source == "codex" {
        let records = codex::collect_requests()?;
        return Ok(paginate_records(
            records, &filter, page, page_size, time_zone,
        ));
    }
    if crate::transcript_stats::is_transcript_source(&filter.source) {
        let records = crate::transcript_stats::collect_requests(&filter.source)?;
        return Ok(paginate_records(
            records, &filter, page, page_size, time_zone,
        ));
    }
    if filter.source != "claude" {
        return Err(format!("Unknown source: {}", filter.source));
    }

    ensure_claude_cache_fresh()?;
    with_claude_cache(|cache| {
        // First pass: count + accumulate totals over the filtered set, so we
        // can return accurate aggregates without materialising the full list.
        let mut matched_count = 0usize;
        let mut total_cost = 0.0_f64;
        let mut total_input = 0u64;
        let mut total_output = 0u64;
        let mut total_cache_read = 0u64;
        let mut total_cache_creation = 0u64;
        let mut has_unpriced_usage = false;
        // Collect indexes referencing live records to avoid clones until
        // we know which slice the caller wants.
        let mut hits: Vec<(&str, &CompactRecord, &FileStat)> = Vec::new();

        for (file_key, rec, fs) in unique_requests(cache) {
            if let Some(pid) = filter.project_id.as_deref() {
                if fs.project_id != pid {
                    continue;
                }
            }
            if let Some(sid) = filter.session_id.as_deref() {
                if rec.s.as_deref().unwrap_or("") != sid {
                    continue;
                }
            }
            if !date_matches_filter(&rec.t, &filter, time_zone) {
                continue;
            }
            if let Some(model) = filter.model.as_deref() {
                if rec.m != model {
                    continue;
                }
            }
            matched_count += 1;
            total_cost += compact_cost(rec);
            total_input += rec.i;
            total_output += rec.o;
            total_cache_read += rec.cr;
            total_cache_creation += rec.cw;
            has_unpriced_usage |= !pricing::is_priced(&rec.m);
            hits.push((file_key, rec, fs));
        }

        // Sort newest-first by timestamp.
        hits.sort_by(|a, b| b.1.t.cmp(&a.1.t));

        let start = page.saturating_mul(page_size);
        let end = start.saturating_add(page_size).min(hits.len());
        let records: Vec<RequestRecord> = if start >= hits.len() {
            Vec::new()
        } else {
            hits[start..end]
                .iter()
                .map(|(key, rec, fs)| compact_to_record(key, rec, fs, "claude"))
                .collect()
        };

        Ok(RequestLogPage {
            records,
            total: matched_count,
            page,
            page_size,
            has_more: end < matched_count,
            total_cost_usd: total_cost,
            total_input_tokens: total_input,
            total_output_tokens: total_output,
            total_cache_read_tokens: total_cache_read,
            total_cache_creation_tokens: total_cache_creation,
            has_unpriced_usage,
        })
    })
}

/// Codex still returns the full record list — pagination/sort happens here.
fn paginate_records(
    mut records: Vec<RequestRecord>,
    filter: &RequestLogFilter,
    page: usize,
    page_size: usize,
    time_zone: Tz,
) -> RequestLogPage {
    records.retain(|r| {
        if let Some(pid) = filter.project_id.as_deref() {
            if r.project_id != pid {
                return false;
            }
        }
        if let Some(sid) = filter.session_id.as_deref() {
            if r.session_id != sid {
                return false;
            }
        }
        if !date_matches_filter(&r.timestamp, filter, time_zone) {
            return false;
        }
        if let Some(model) = filter.model.as_deref() {
            if r.model != model {
                return false;
            }
        }
        true
    });
    records.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    let total = records.len();
    // `f64` sums start at -0.0; an empty set must read as $0.
    let total_cost: f64 = records.iter().map(|r| r.cost_usd).fold(0.0, |sum, cost| sum + cost);
    let total_input: u64 = records.iter().map(|r| r.input_tokens).sum();
    let total_output: u64 = records.iter().map(|r| r.output_tokens).sum();
    let total_cache_read: u64 = records.iter().map(|r| r.cache_read_tokens).sum();
    let total_cache_creation: u64 = records.iter().map(|r| r.cache_creation_tokens).sum();
    let has_unpriced_usage = records.iter().any(|r| !r.is_priced);

    let start = page.saturating_mul(page_size);
    let end = start.saturating_add(page_size).min(total);
    let records = if start >= total {
        Vec::new()
    } else {
        records[start..end].to_vec()
    };

    RequestLogPage {
        records,
        total,
        page,
        page_size,
        has_more: end < total,
        total_cost_usd: total_cost,
        total_input_tokens: total_input,
        total_output_tokens: total_output,
        total_cache_read_tokens: total_cache_read,
        total_cache_creation_tokens: total_cache_creation,
        has_unpriced_usage,
    }
}

fn date_matches_filter(timestamp: &str, filter: &RequestLogFilter, time_zone: Tz) -> bool {
    if filter.start_date.is_none() && filter.end_date.is_none() {
        return true;
    }
    let Some(date) = date_in_time_zone(timestamp, time_zone) else {
        return false;
    };
    filter
        .start_date
        .as_deref()
        .is_none_or(|start| date.as_str() >= start)
        && filter
            .end_date
            .as_deref()
            .is_none_or(|end| date.as_str() <= end)
}

pub fn get_project_costs(source: &str) -> Result<Vec<ProjectCostEntry>, String> {
    if source == "codex" {
        return codex_project_costs();
    }
    if crate::transcript_stats::is_transcript_source(source) {
        return crate::transcript_stats::project_costs(source);
    }
    if source != "claude" {
        return Err(format!("Unknown source: {}", source));
    }

    ensure_claude_cache_fresh()?;
    with_claude_cache(|cache| {
        let records: Vec<RequestRecord> = unique_requests(cache)
            .into_iter()
            .map(|(key, rec, fs)| compact_to_record(key, rec, fs, "claude"))
            .collect();
        Ok(project_costs_from_records("claude", &records, |id| {
            project_display_name("claude", id)
        }))
    })
}

fn codex_project_costs() -> Result<Vec<ProjectCostEntry>, String> {
    let records = codex::collect_requests()?;
    Ok(project_costs_from_records("codex", &records, |id| {
        project_display_name("codex", id)
    }))
}

pub fn get_session_cost(source: &str, file_path: &str) -> Result<SessionCostSummary, String> {
    if source == "codex" {
        let path = crate::paths::validate_session_file(source, file_path)?;
        let records = codex::collect_requests_for_file(&path)?;
        return Ok(materialise_session_summary(source, file_path, records));
    }
    if crate::transcript_stats::is_transcript_source(source) {
        let path = crate::paths::validate_session_file(source, file_path)?;
        return crate::transcript_stats::session_cost(source, &path, file_path);
    }
    if source != "claude" {
        return Err(format!("Unknown source: {}", source));
    }

    ensure_claude_cache_fresh()?;
    with_claude_cache(|cache| {
        if !cache.files.contains_key(file_path) {
            return Ok(empty_session_summary(source, file_path));
        }
        // A session's subagents write `<dir>/<session>/subagents/*.jsonl`;
        // their requests belong to this session's bill.
        let subagent_dir = Path::new(file_path).with_extension("").join("subagents");
        let records: Vec<RequestRecord> = unique_requests(cache)
            .into_iter()
            .filter(|(key, _, _)| *key == file_path || Path::new(key).starts_with(&subagent_dir))
            .map(|(key, rec, fs)| compact_to_record(key, rec, fs, "claude"))
            .collect();
        Ok(materialise_session_summary(source, file_path, records))
    })
}

pub(crate) fn materialise_session_summary(
    source: &str,
    file_path: &str,
    mut matched: Vec<RequestRecord>,
) -> SessionCostSummary {
    matched.sort_by(|a, b| a.timestamp.cmp(&b.timestamp));
    let session_id = matched
        .first()
        .map(|r| r.session_id.clone())
        .unwrap_or_else(|| {
            Path::new(file_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string()
        });

    let input: u64 = matched.iter().map(|r| r.input_tokens).sum();
    let output: u64 = matched.iter().map(|r| r.output_tokens).sum();
    let cache_read: u64 = matched.iter().map(|r| r.cache_read_tokens).sum();
    let cache_creation: u64 = matched.iter().map(|r| r.cache_creation_tokens).sum();
    let total: u64 = matched.iter().map(|r| r.total_tokens).sum();
    let cost: f64 = matched.iter().map(|r| r.cost_usd).fold(0.0, |sum, cost| sum + cost);
    let count = matched.len() as u64;
    let avg = if count == 0 {
        None
    } else {
        Some(cost / count as f64)
    };

    SessionCostSummary {
        source: source.to_string(),
        session_id,
        file_path: file_path.to_string(),
        request_count: count,
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_creation_tokens: cache_creation,
        total_tokens: total,
        cost_usd: cost,
        avg_cost_usd: avg,
        requests: matched,
    }
}

fn empty_session_summary(source: &str, file_path: &str) -> SessionCostSummary {
    SessionCostSummary {
        source: source.to_string(),
        session_id: String::new(),
        file_path: file_path.to_string(),
        request_count: 0,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_creation_tokens: 0,
        total_tokens: 0,
        cost_usd: 0.0,
        avg_cost_usd: None,
        requests: Vec::new(),
    }
}

/// Project display name resolution. For Claude the project id is the encoded
/// directory name and `decode_project_path_validated` already returns a nice
/// short name. For Codex the project id is the cwd path, so we just take the
/// last segment.
fn project_display_name(source: &str, project_id: &str) -> String {
    match source {
        "claude" => decode_project_path_validated(project_id).display_path,
        _ => crate::provider::common::project_short_name(project_id),
    }
}

// ── Minimal parse structs (only fields needed for stats) ────────────────────

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatsRecord {
    #[serde(rename = "type")]
    record_type: String,
    uuid: Option<String>,
    timestamp: Option<String>,
    session_id: Option<String>,
    message: Option<StatsMessage>,
}

#[derive(Deserialize)]
struct StatsMessage {
    /// API message id. Claude Code streams one message as several JSONL rows
    /// and copies history into resumed/forked files; usage is counted once
    /// per id.
    id: Option<String>,
    role: Option<String>,
    model: Option<String>,
    stop_reason: Option<String>,
    usage: Option<UsageData>,
}

#[derive(Deserialize, Default, Clone, Copy)]
struct UsageData {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    /// All cache writes; `cache_creation` splits them by TTL.
    #[serde(default)]
    cache_creation_input_tokens: u64,
    #[serde(default)]
    cache_creation: Option<CacheCreationBreakdown>,
}

impl UsageData {
    /// Cache writes with the 1-hour TTL (billed at 2× input instead of the
    /// 5-minute 1.25×). Older logs have no breakdown: all writes count as 5m.
    fn cache_creation_1h_tokens(&self) -> u64 {
        self.cache_creation
            .map_or(0, |breakdown| breakdown.ephemeral_1h_input_tokens)
            .min(self.cache_creation_input_tokens)
    }
}

#[derive(Deserialize, Default, Clone, Copy)]
struct CacheCreationBreakdown {
    #[serde(default)]
    ephemeral_1h_input_tokens: u64,
}

// ── Per-file cache ───────────────────────────────────────────────────────────

/// CACHE_VERSION 9: file signatures use the shared `state::FileSignature`
/// (nanosecond modified key + length).
///
/// CACHE_VERSION 8:
///   - Requests are deduplicated by API message id (`k`) inside each file and
///     again across files; `f` marks the row that carried a `stop_reason`.
///   - Subagent transcripts (`<session>/subagents/**.jsonl`) are scanned.
///   - Rows whose usage is all zero (e.g. `<synthetic>`) are skipped.
///   - `d` is measured once per message and kept only within 100 ms – 1 h.
///
/// CACHE_VERSION 7:
///   - `CompactRecord.cw1` records the 1-hour share of cache writes so they
///     are priced at 2× input; v6 caches lack it and rebuild once.
///   - File signatures include nanosecond mtime and length.
///   - `FileStat.requests` uses `CompactRecord` with short field names
///     and no project/file/source redundancy (those are inferred from the
///     enclosing FileStat / cache key).
///   - Derived cost/model/day aggregates are rebuilt from requests so pricing
///     and the selected time zone can change without rescanning JSONL files.
const CACHE_VERSION: u32 = 9;

#[derive(Serialize, Deserialize, Default, Clone)]
struct AsvStatsCache {
    version: u32,
    #[serde(default)]
    files: HashMap<String, FileStat>,
}

/// Stats aggregated for a single JSONL file.
#[derive(Serialize, Deserialize, Clone, Default)]
struct FileStat {
    signature: FileSignature,
    /// Encoded project directory name (the parent dir under
    /// `~/.claude/projects/`). Used by the "项目花费排行" view to group
    /// requests without rescanning.
    #[serde(default)]
    project_id: String,
    input_tokens: u64,
    output_tokens: u64,
    #[serde(default)]
    cache_read_tokens: u64,
    #[serde(default)]
    cache_creation_tokens: u64,
    #[serde(default)]
    session_ids: Vec<String>,
    message_count: u64,
    /// Each assistant message with token usage. Kept in chronological order.
    /// `CompactRecord` drops fields the FileStat already encodes (source /
    /// file_path / project_id) plus uses one-letter aliases, shaving roughly
    /// half the on-disk JSON.
    #[serde(default)]
    requests: Vec<CompactRecord>,
}

#[derive(Serialize, Deserialize, Clone)]
struct CompactRecord {
    /// timestamp (RFC3339)
    t: String,
    /// model name
    m: String,
    /// input_tokens
    i: u64,
    /// output_tokens
    o: u64,
    /// cache_read_tokens
    #[serde(default)]
    cr: u64,
    /// cache_creation_tokens (all TTLs)
    #[serde(default)]
    cw: u64,
    /// the 1-hour-TTL part of `cw`
    #[serde(default, skip_serializing_if = "is_zero")]
    cw1: u64,
    /// duration_ms (user→assistant turnaround)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    d: Option<u64>,
    /// session_id — kept because a JSONL can contain multiple sub-sessions
    /// (e.g. after `--resume`); we can't infer it from the file alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    s: Option<String>,
    /// assistant message uuid (for deep linking)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    u: Option<String>,
    /// API message id, the deduplication key
    #[serde(default, skip_serializing_if = "Option::is_none")]
    k: Option<String>,
    /// whether the kept row carried a `stop_reason` (the final stream chunk)
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    f: bool,
}

impl CompactRecord {
    /// Representative choice between two rows of one message: the final
    /// (stop_reason) row wins; otherwise the one with more output.
    fn supersedes(&self, other: &CompactRecord) -> bool {
        (self.f && !other.f) || (self.f == other.f && self.o > other.o)
    }
}

/// Earliest request timestamp of a file; resumed/forked copies of a message
/// are attributed to the session that started first.
fn file_start(stat: &FileStat) -> &str {
    stat.requests.iter().map(|r| r.t.as_str()).min().unwrap_or("")
}

/// Every billable Claude request exactly once. A message id that appears in
/// several files (resume / fork copy history into the new file) keeps its
/// best row, owned by the earliest-starting file on ties.
fn unique_requests(cache: &AsvStatsCache) -> Vec<(&str, &CompactRecord, &FileStat)> {
    let mut files: Vec<(&String, &FileStat)> = cache.files.iter().collect();
    files.sort_by(|a, b| file_start(a.1).cmp(file_start(b.1)).then_with(|| a.0.cmp(b.0)));

    let mut out: Vec<(&str, &CompactRecord, &FileStat)> = Vec::new();
    let mut by_id: HashMap<&str, usize> = HashMap::new();
    for (key, stat) in files {
        for rec in &stat.requests {
            let Some(id) = rec.k.as_deref() else {
                out.push((key.as_str(), rec, stat));
                continue;
            };
            match by_id.get(id) {
                Some(&index) => {
                    if rec.supersedes(out[index].1) {
                        out[index] = (key.as_str(), rec, stat);
                    }
                }
                None => {
                    by_id.insert(id, out.len());
                    out.push((key.as_str(), rec, stat));
                }
            }
        }
    }
    out
}

fn compact_to_record(
    file_key: &str,
    rec: &CompactRecord,
    fs_entry: &FileStat,
    source: &str,
) -> RequestRecord {
    let total = rec.i + rec.o + rec.cr + rec.cw;
    RequestRecord {
        timestamp: rec.t.clone(),
        source: source.to_string(),
        project_id: fs_entry.project_id.clone(),
        session_id: rec.s.clone().unwrap_or_default(),
        file_path: file_key.to_string(),
        model: rec.m.clone(),
        input_tokens: rec.i,
        output_tokens: rec.o,
        cache_read_tokens: rec.cr,
        cache_creation_tokens: rec.cw,
        total_tokens: total,
        cost_usd: compact_cost(rec),
        is_priced: pricing::is_priced(&rec.m),
        duration_ms: rec.d,
        message_uuid: rec.u.clone(),
    }
}

fn compact_cost(rec: &CompactRecord) -> f64 {
    let cache_write_1h = rec.cw1.min(rec.cw);
    pricing::compute_cost(
        &rec.m,
        &pricing::TokenCounts {
            input: rec.i,
            cache_read: rec.cr,
            cache_write_5m: rec.cw - cache_write_1h,
            cache_write_1h,
            output: rec.o,
        },
    )
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

fn cache_path() -> Option<PathBuf> {
    // Store in the OS config dir for this app, not in ~/.claude.
    crate::app_dir::cache_file("stats-cache.json")
}

fn load_cache_from_disk() -> AsvStatsCache {
    cache_path()
        .and_then(|path| crate::app_dir::read_json_cache::<AsvStatsCache>(&path))
        .filter(|cache| cache.version == CACHE_VERSION)
        .unwrap_or_default()
}

fn write_cache_to_disk(cache: &AsvStatsCache) {
    if let Some(path) = cache_path() {
        let _ = crate::app_dir::write_json_cache(&path, cache);
    }
}

fn file_signature(path: &Path) -> Option<FileSignature> {
    FileSignature::of(path)
}

// ── In-memory cache + singleflight ──────────────────────────────────────────

/// How long after a successful refresh we consider the cache "fresh" and
/// skip the mtime walk + parallel rescan entirely. The Stats page issues
/// `getStats` and `getProjectCosts` back-to-back; this throttle collapses
/// them to a single disk pass.
const REFRESH_THROTTLE: Duration = Duration::from_millis(750);

struct CacheState {
    cache: AsvStatsCache,
    /// `None` until the first successful refresh has populated `cache`.
    last_refresh: Option<Instant>,
    /// Set when we've mutated `cache` in memory but not yet flushed to disk.
    dirty: bool,
    /// First time we discovered no cache file on disk — used to surface the
    /// `is_first_build` hint to the UI on the very first scan.
    is_first_build: bool,
    /// True when no disk cache existed at process startup.
    pristine: bool,
}

fn cache_state() -> &'static Mutex<CacheState> {
    static CELL: OnceLock<Mutex<CacheState>> = OnceLock::new();
    CELL.get_or_init(|| {
        let pristine = cache_path().map(|p| !p.exists()).unwrap_or(true);
        Mutex::new(CacheState {
            cache: load_cache_from_disk(),
            last_refresh: None,
            dirty: false,
            is_first_build: pristine,
            pristine,
        })
    })
}

/// Make sure the in-memory cache reflects the current state of disk JSONL
/// files. Within `REFRESH_THROTTLE` of the last refresh this is a no-op.
///
/// Concurrency: callers serialise on `cache_state()`. The lock is held for
/// the full mtime walk + par_iter scan — this is intentional, because the
/// alternative ("release, scan, reacquire") leads to two callers arriving
/// in parallel each doing the same scan. Holding the lock means the second
/// caller waits, then sees a fresh throttle and exits in microseconds.
fn ensure_claude_cache_fresh() -> Result<(), String> {
    let projects_dir = match get_projects_dir() {
        Some(d) => d,
        None => return Err("Could not find projects dir".to_string()),
    };
    if !projects_dir.exists() {
        // Reset cache to empty rather than confuse the user with stale
        // numbers from a previous projects dir.
        let mut guard = cache_state().lock();
        guard.cache = AsvStatsCache::default();
        guard.cache.version = CACHE_VERSION;
        guard.last_refresh = Some(Instant::now());
        return Ok(());
    }

    let mut guard = cache_state().lock();

    // Throttle fast path. The cache file is up to date and we just confirmed
    // it within REFRESH_THROTTLE — skip the IO entirely.
    if let Some(ts) = guard.last_refresh {
        if ts.elapsed() < REFRESH_THROTTLE {
            return Ok(());
        }
    }

    let all_paths = collect_jsonl_paths(&projects_dir);

    // Build the mtime diff inside the locked region.
    let stale: Vec<&(PathBuf, String)> = all_paths
        .iter()
        .filter(|(p, _)| {
            let key = p.to_string_lossy();
            let signature = file_signature(p);
            match guard.cache.files.get(key.as_ref()) {
                Some(entry) => Some(entry.signature) != signature,
                None => true,
            }
        })
        .collect();

    let mut any_change = false;

    if !stale.is_empty() {
        // par_iter is heavy but doesn't touch `guard.cache`; rayon worker
        // threads operate on the `stale` Vec only.
        let new_stats: Vec<(String, FileStat)> = stale
            .par_iter()
            .filter_map(|(path, project_id)| {
                let stat = scan_file(path, project_id)?;
                Some((path.to_string_lossy().into_owned(), stat))
            })
            .collect();

        for (key, stat) in new_stats {
            guard.cache.files.insert(key, stat);
            any_change = true;
        }
    }

    // Drop entries for files that no longer exist on disk.
    let existing_keys: HashSet<String> = all_paths
        .iter()
        .map(|(p, _)| p.to_string_lossy().into_owned())
        .collect();
    let before = guard.cache.files.len();
    guard.cache.files.retain(|k, _| existing_keys.contains(k));
    if guard.cache.files.len() != before {
        any_change = true;
    }

    if any_change || guard.cache.version != CACHE_VERSION {
        guard.cache.version = CACHE_VERSION;
        guard.dirty = true;
    }
    guard.last_refresh = Some(Instant::now());

    if guard.dirty {
        // Snapshot + spawn a writer so the RPC response doesn't wait on
        // disk. The clone is the cheapest available option here — bincode
        // would avoid it but at the cost of a new dependency.
        let snapshot = guard.cache.clone();
        guard.dirty = false;
        std::thread::spawn(move || {
            write_cache_to_disk(&snapshot);
        });
    }

    Ok(())
}

fn with_claude_cache<T>(f: impl FnOnce(&AsvStatsCache) -> T) -> T {
    let guard = cache_state().lock();
    f(&guard.cache)
}

fn get_claude_stats(time_zone: Tz) -> Result<TokenUsageSummary, String> {
    ensure_claude_cache_fresh()?;
    let mut guard = cache_state().lock();
    let summary = merge_into_summary(&guard.cache, time_zone);
    // `is_first_build` is true exactly once, on the response that finishes
    // the very first scan. Subsequent calls report false.
    let was_first_build = guard.is_first_build && guard.pristine;
    guard.is_first_build = false;
    let mut summary = summary;
    summary.is_first_build = was_first_build;
    Ok(summary)
}

/// Every Claude transcript with usage, paired with its project directory
/// name: `<project>/*.jsonl`, subagents at `<project>/<session>/subagents/
/// *.jsonl`, and workflow agents at `…/subagents/workflows/wf_*/*.jsonl`.
fn collect_jsonl_paths(projects_dir: &Path) -> Vec<(PathBuf, String)> {
    fn push_jsonl(dir: &Path, project_id: &str, paths: &mut Vec<(PathBuf, String)>) {
        let Ok(files) = fs::read_dir(dir) else { return };
        for file in files.flatten() {
            let path = file.path();
            if path.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
                paths.push((path, project_id.to_string()));
            }
        }
    }

    let mut paths = Vec::new();
    let Ok(project_entries) = fs::read_dir(projects_dir) else {
        return paths;
    };
    for project in project_entries.flatten() {
        let project_path = project.path();
        if !project_path.is_dir() {
            continue;
        }
        let project_id = project.file_name().to_string_lossy().into_owned();
        push_jsonl(&project_path, &project_id, &mut paths);

        let Ok(children) = fs::read_dir(&project_path) else { continue };
        for session_dir in children.flatten().map(|entry| entry.path()).filter(|p| p.is_dir()) {
            let subagents = session_dir.join("subagents");
            push_jsonl(&subagents, &project_id, &mut paths);
            let Ok(workflows) = fs::read_dir(subagents.join("workflows")) else { continue };
            for workflow in workflows.flatten() {
                let is_workflow = workflow.file_name().to_string_lossy().starts_with("wf_");
                if is_workflow && workflow.path().is_dir() {
                    push_jsonl(&workflow.path(), &project_id, &mut paths);
                }
            }
        }
    }
    paths
}

/// Shortest/longest plausible request turnaround; anything outside is a
/// clock artefact or an idle gap, not latency.
const MIN_DURATION_MS: u64 = 100;
const MAX_DURATION_MS: u64 = 60 * 60 * 1000;

/// Scan a single JSONL file and return its aggregated stats.
/// Unreadable or concurrently changing files are retried on a later refresh.
fn scan_file(path: &Path, project_id: &str) -> Option<FileStat> {
    let signature = file_signature(path)?;
    let file = fs::File::open(path).ok()?;
    let reader = BufReader::with_capacity(64 * 1024, file);

    let mut stat = FileStat {
        signature,
        project_id: project_id.to_string(),
        ..Default::default()
    };
    let mut session_set: HashSet<String> = HashSet::new();
    // Track the most recent user-side timestamp so we can attribute a
    // `duration_ms` to each assistant request.
    let mut last_user_ts: Option<String> = None;
    // Per kept request: (user timestamp before its first row, latest row).
    let mut timing: Vec<(Option<String>, String)> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => return None,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Double pre-filter: cheap substring tests gate the expensive
        // `serde_json::from_str` call. We only need user rows (for
        // `duration_ms`) and assistant rows that carry a usage block.
        let is_user = trimmed.contains("\"type\":\"user\"");
        let is_assistant_with_usage =
            trimmed.contains("\"type\":\"assistant\"") && trimmed.contains("\"usage\"");
        if !is_user && !is_assistant_with_usage {
            continue;
        }

        let record: StatsRecord = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(_) => continue,
        };

        if let Some(sid) = &record.session_id {
            session_set.insert(sid.clone());
        }

        if record.record_type == "user" {
            if let Some(ts) = record.timestamp.as_ref() {
                last_user_ts = Some(ts.clone());
            }
            continue;
        }

        if record.record_type != "assistant" {
            continue;
        }
        let msg = match &record.message {
            Some(m) => m,
            None => continue,
        };
        if msg.role.as_deref() != Some("assistant") {
            continue;
        }
        let usage = match &msg.usage {
            Some(u) => *u,
            None => continue,
        };
        // Nothing billable (e.g. `<synthetic>` placeholder rows).
        if usage.input_tokens
            + usage.output_tokens
            + usage.cache_read_input_tokens
            + usage.cache_creation_input_tokens
            == 0
        {
            continue;
        }

        let timestamp = record.timestamp.clone().unwrap_or_default();
        let candidate = CompactRecord {
            t: timestamp.clone(),
            m: msg.model.clone().unwrap_or_else(|| "unknown".to_string()),
            i: usage.input_tokens,
            o: usage.output_tokens,
            cr: usage.cache_read_input_tokens,
            cw: usage.cache_creation_input_tokens,
            cw1: usage.cache_creation_1h_tokens(),
            d: None,
            s: record.session_id.clone().filter(|s| !s.is_empty()),
            u: record.uuid.clone(),
            k: msg.id.clone().filter(|id| !id.is_empty()),
            f: msg.stop_reason.as_deref().is_some_and(|reason| !reason.is_empty()),
        };

        match candidate.k.as_ref().and_then(|id| index_by_id.get(id)).copied() {
            Some(index) => {
                // Another row of a message already seen: keep the better
                // usage, but date the request by its first row.
                if timing[index].1 < timestamp {
                    timing[index].1 = timestamp;
                }
                if candidate.supersedes(&stat.requests[index]) {
                    let first_row_time = std::mem::take(&mut stat.requests[index].t);
                    stat.requests[index] = CompactRecord {
                        t: first_row_time,
                        ..candidate
                    };
                }
            }
            None => {
                if let Some(id) = &candidate.k {
                    index_by_id.insert(id.clone(), stat.requests.len());
                }
                timing.push((last_user_ts.clone(), timestamp));
                stat.requests.push(candidate);
            }
        }
    }

    // Never mark an incomplete or mixed scan as current after a writer appended.
    if file_signature(path) != Some(signature) {
        return None;
    }
    for (request, (start, end)) in stat.requests.iter_mut().zip(timing) {
        request.d = compute_duration_ms(start.as_deref(), Some(end.as_str()))
            .filter(|ms| (MIN_DURATION_MS..=MAX_DURATION_MS).contains(ms));
    }
    stat.message_count = stat.requests.len() as u64;
    for request in &stat.requests {
        stat.input_tokens += request.i;
        stat.output_tokens += request.o;
        stat.cache_read_tokens += request.cr;
        stat.cache_creation_tokens += request.cw;
    }
    stat.session_ids = session_set.into_iter().collect();
    Some(stat)
}

/// Parse two RFC3339 timestamps and return the millisecond delta, or None
/// when either is missing/malformed. Used to attribute `duration_ms` to
/// assistant responses.
pub(crate) fn compute_duration_ms(start: Option<&str>, end: Option<&str>) -> Option<u64> {
    use chrono::DateTime;
    let s = DateTime::parse_from_rfc3339(start?).ok()?;
    let e = DateTime::parse_from_rfc3339(end?).ok()?;
    let delta = e.timestamp_millis() - s.timestamp_millis();
    if delta < 0 {
        None
    } else {
        Some(delta as u64)
    }
}

/// Merge all per-file stats in the cache into a single TokenUsageSummary.
fn merge_into_summary(cache: &AsvStatsCache, time_zone: Tz) -> TokenUsageSummary {
    let records: Vec<RequestRecord> = unique_requests(cache)
        .into_iter()
        .map(|(key, rec, fs)| compact_to_record(key, rec, fs, "claude"))
        .collect();
    let mut summary = summarise_records(&records, time_zone, |_| None);
    // A JSONL can hold several sessions (resume); count session ids.
    let session_ids: HashSet<&str> = cache
        .files
        .values()
        .flat_map(|stat| stat.session_ids.iter().map(String::as_str))
        .collect();
    summary.session_count = session_ids.len() as u64;
    summary
}

#[derive(Default)]
struct DailyAccum {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_creation: u64,
    cost: f64,
    messages: u64,
    tokens_by_model: HashMap<String, u64>,
    cost_by_model: HashMap<String, f64>,
    /// Per model: (cache-read prompt tokens, all prompt tokens).
    cache_ratio_by_model: HashMap<String, (u64, u64)>,
    unpriced_models: HashSet<String>,
}

/// The overview of a set of requests, shared by every source: totals, per
/// model, and per day in `time_zone` (requests whose timestamp has no date
/// use `fallback_date`, e.g. a rollout's date directory). `session_count`
/// counts distinct session files; callers with another notion override it.
pub(crate) fn summarise_records(
    records: &[RequestRecord],
    time_zone: Tz,
    fallback_date: impl Fn(&RequestRecord) -> Option<String>,
) -> TokenUsageSummary {
    let mut summary = empty_summary();
    let mut daily: HashMap<String, DailyAccum> = HashMap::new();
    let mut unpriced = HashSet::new();
    let mut sessions = HashSet::new();

    for record in records {
        sessions.insert(record.file_path.as_str());
        summary.total_input_tokens += record.input_tokens;
        summary.total_output_tokens += record.output_tokens;
        summary.total_cache_read_tokens += record.cache_read_tokens;
        summary.total_cache_creation_tokens += record.cache_creation_tokens;
        summary.total_tokens += record.total_tokens;
        summary.total_cost_usd += record.cost_usd;
        summary.message_count += 1;
        *summary
            .tokens_by_model
            .entry(record.model.clone())
            .or_insert(0) += record.total_tokens;
        *summary
            .cost_by_model
            .entry(record.model.clone())
            .or_insert(0.0) += record.cost_usd;
        if !record.is_priced {
            unpriced.insert(record.model.clone());
        }

        let Some(date) =
            date_in_time_zone(&record.timestamp, time_zone).or_else(|| fallback_date(record))
        else {
            continue;
        };
        let day = daily.entry(date).or_default();
        day.messages += 1;
        day.input += record.input_tokens;
        day.output += record.output_tokens;
        day.cache_read += record.cache_read_tokens;
        day.cache_creation += record.cache_creation_tokens;
        day.cost += record.cost_usd;
        *day.tokens_by_model.entry(record.model.clone()).or_insert(0) += record.total_tokens;
        *day.cost_by_model.entry(record.model.clone()).or_insert(0.0) += record.cost_usd;
        let ratio = day.cache_ratio_by_model.entry(record.model.clone()).or_default();
        ratio.0 += record.cache_read_tokens;
        ratio.1 += record.input_tokens + record.cache_read_tokens + record.cache_creation_tokens;
        if !record.is_priced {
            day.unpriced_models.insert(record.model.clone());
        }
    }

    let mut daily_tokens: Vec<DailyTokenEntry> = daily
        .into_iter()
        .map(|(date, day)| {
            let mut unpriced_models: Vec<String> = day.unpriced_models.into_iter().collect();
            unpriced_models.sort();
            DailyTokenEntry {
                date,
                input_tokens: day.input,
                output_tokens: day.output,
                cache_read_tokens: day.cache_read,
                cache_creation_tokens: day.cache_creation,
                total_tokens: day.input + day.output + day.cache_read + day.cache_creation,
                cost_usd: day.cost,
                tokens_by_model: day.tokens_by_model,
                cost_by_model: day.cost_by_model,
                unpriced_models,
                message_count: day.messages,
                cache_hit_ratio_by_model: day
                    .cache_ratio_by_model
                    .into_iter()
                    .filter(|(_, (_, prompt))| *prompt > 0)
                    .map(|(model, (cached, prompt))| (model, cached as f64 / prompt as f64))
                    .collect(),
            }
        })
        .collect();
    daily_tokens.sort_by(|left, right| left.date.cmp(&right.date));

    summary.unpriced_models = unpriced.into_iter().collect();
    summary.unpriced_models.sort();
    summary.daily_tokens = daily_tokens;
    summary.session_count = sessions.len() as u64;
    summary
}

/// Per-project request count, tokens and cost, most expensive first.
pub(crate) fn project_costs_from_records(
    source: &str,
    records: &[RequestRecord],
    display_name: impl Fn(&str) -> String,
) -> Vec<ProjectCostEntry> {
    let mut by_project: HashMap<&str, ProjectCostEntry> = HashMap::new();
    for record in records {
        let entry = by_project
            .entry(record.project_id.as_str())
            .or_insert_with(|| ProjectCostEntry {
                source: source.to_string(),
                project_id: record.project_id.clone(),
                display_name: display_name(&record.project_id),
                request_count: 0,
                total_tokens: 0,
                cache_read_tokens: 0,
                cost_usd: 0.0,
                has_unpriced_usage: false,
            });
        entry.request_count += 1;
        entry.total_tokens += record.total_tokens;
        entry.cache_read_tokens += record.cache_read_tokens;
        entry.cost_usd += record.cost_usd;
        entry.has_unpriced_usage |= !record.is_priced;
    }
    let mut list: Vec<ProjectCostEntry> = by_project.into_values().collect();
    list.sort_by(|left, right| {
        right
            .cost_usd
            .partial_cmp(&left.cost_usd)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    list
}

pub(crate) fn empty_summary() -> TokenUsageSummary {
    TokenUsageSummary {
        total_input_tokens: 0,
        total_output_tokens: 0,
        total_cache_read_tokens: 0,
        total_cache_creation_tokens: 0,
        total_tokens: 0,
        total_cost_usd: 0.0,
        tokens_by_model: HashMap::new(),
        cost_by_model: HashMap::new(),
        unpriced_models: Vec::new(),
        daily_tokens: Vec::new(),
        session_count: 0,
        message_count: 0,
        is_first_build: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestFile(PathBuf);

    impl TestFile {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("asv-stats-{}.jsonl", uuid::Uuid::new_v4())))
        }
    }

    impl Drop for TestFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn same_timestamp_append_invalidates_stats_even_after_serializing() {
        use std::io::Write;

        let file = TestFile::new();
        let record = r#"{"type":"assistant","sessionId":"s","message":{"role":"assistant","model":"claude-sonnet-4","usage":{"input_tokens":10,"output_tokens":2}}}"#;
        fs::write(&file.0, format!("{record}\n")).unwrap();
        let mtime = filetime::FileTime::from_unix_time(1_700_000_000, 100_000_000);
        filetime::set_file_mtime(&file.0, mtime).unwrap();
        let first = scan_file(&file.0, "p").unwrap();
        let saved: FileStat =
            serde_json::from_str(&serde_json::to_string(&first).unwrap()).unwrap();
        assert_eq!(saved.message_count, 1);

        let mut writer = fs::OpenOptions::new().append(true).open(&file.0).unwrap();
        writeln!(writer, "{record}").unwrap();
        drop(writer);
        filetime::set_file_mtime(&file.0, mtime).unwrap();
        let current = file_signature(&file.0).unwrap();
        assert_eq!(saved.signature.modified_key, current.modified_key);
        assert_ne!(saved.signature, current);
        let refreshed = scan_file(&file.0, "p").unwrap();
        assert_eq!(refreshed.message_count, 2);
        assert_eq!(refreshed.input_tokens, 20);
    }

    #[test]
    fn same_length_edit_within_one_second_invalidates_signature() {
        let file = TestFile::new();
        fs::write(&file.0, b"before").unwrap();
        filetime::set_file_mtime(
            &file.0,
            filetime::FileTime::from_unix_time(1_700_000_000, 100_000_000),
        )
        .unwrap();
        let before = file_signature(&file.0).unwrap();
        fs::write(&file.0, b"edited").unwrap();
        filetime::set_file_mtime(
            &file.0,
            filetime::FileTime::from_unix_time(1_700_000_000, 200_000_000),
        )
        .unwrap();
        let after = file_signature(&file.0).unwrap();
        // Same second, same length: only the nanosecond part tells them apart.
        assert_eq!(before.modified_key / 1_000_000_000, after.modified_key / 1_000_000_000);
        assert_eq!(before.len, after.len);
        assert_ne!(before, after);
    }

    #[test]
    fn unreadable_lines_do_not_become_valid_cached_statistics() {
        let file = TestFile::new();
        fs::write(&file.0, [0xff, b'\n']).unwrap();
        assert!(scan_file(&file.0, "p").is_none());
    }

    #[test]
    fn one_hour_cache_writes_are_kept_and_priced_at_double_input() {
        let file = TestFile::new();
        let record = r#"{"type":"assistant","sessionId":"s","message":{"role":"assistant","model":"claude-opus-4-7","usage":{"input_tokens":0,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":3000000,"cache_creation":{"ephemeral_5m_input_tokens":1000000,"ephemeral_1h_input_tokens":2000000}}}}"#;
        let legacy = r#"{"type":"assistant","sessionId":"s","message":{"role":"assistant","model":"claude-opus-4-7","usage":{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":1000000}}}"#;
        fs::write(&file.0, format!("{record}\n{legacy}\n")).unwrap();
        let stat = scan_file(&file.0, "p").unwrap();
        assert_eq!(stat.requests[0].cw, 3_000_000);
        assert_eq!(stat.requests[0].cw1, 2_000_000);
        assert_eq!(stat.requests[1].cw1, 0);

        let saved: FileStat = serde_json::from_str(&serde_json::to_string(&stat).unwrap()).unwrap();
        // 5m writes at 1.25× input and 1h writes at 2× input, whichever
        // catalog supplies the Opus 4.7 price.
        let price = pricing::lookup("claude-opus-4-7").unwrap();
        let expected = price.base.cache_write_5m + 2.0 * price.base.cache_write_1h;
        assert!((compact_cost(&saved.requests[0]) - expected).abs() < 1e-9);
        assert!((compact_cost(&saved.requests[1]) - price.base.cache_write_5m).abs() < 1e-9);
        assert!(price.base.cache_write_1h > price.base.cache_write_5m);
    }

    #[test]
    fn streamed_rows_of_one_message_count_once_and_keep_the_final_usage() {
        let file = TestFile::new();
        let user = r#"{"type":"user","sessionId":"s","timestamp":"2026-11-01T00:00:00.000Z"}"#;
        let partial = r#"{"type":"assistant","sessionId":"s","timestamp":"2026-11-01T00:00:01.000Z","message":{"id":"msg_1","role":"assistant","model":"claude-sonnet-4","stop_reason":null,"usage":{"input_tokens":10,"output_tokens":1,"cache_read_input_tokens":500}}}"#;
        let last = r#"{"type":"assistant","sessionId":"s","timestamp":"2026-11-01T00:00:05.000Z","message":{"id":"msg_1","role":"assistant","model":"claude-sonnet-4","stop_reason":"end_turn","usage":{"input_tokens":10,"output_tokens":40,"cache_read_input_tokens":500}}}"#;
        let synthetic = r#"{"type":"assistant","sessionId":"s","message":{"id":"msg_2","role":"assistant","model":"<synthetic>","usage":{"input_tokens":0,"output_tokens":0}}}"#;
        fs::write(&file.0, format!("{user}\n{partial}\n{last}\n{synthetic}\n")).unwrap();

        let stat = scan_file(&file.0, "p").unwrap();
        assert_eq!(stat.requests.len(), 1);
        let request = &stat.requests[0];
        assert_eq!(request.o, 40);
        assert_eq!(request.cr, 500);
        assert!(request.f);
        assert_eq!(request.t, "2026-11-01T00:00:01.000Z");
        assert_eq!(request.d, Some(5_000));
        assert_eq!(stat.output_tokens, 40);
    }

    #[test]
    fn copied_history_in_a_resumed_file_is_billed_once() {
        let request = |t: &str, id: &str, o: u64| CompactRecord {
            t: t.to_string(),
            m: "claude-sonnet-4".to_string(),
            i: 1,
            o,
            cr: 0,
            cw: 0,
            cw1: 0,
            d: None,
            s: None,
            u: None,
            k: Some(id.to_string()),
            f: true,
        };
        let original = FileStat {
            project_id: "p".to_string(),
            requests: vec![request("2026-11-01T00:00:00Z", "a", 5)],
            ..Default::default()
        };
        let resumed = FileStat {
            project_id: "p".to_string(),
            requests: vec![
                request("2026-11-01T00:00:00Z", "a", 5),
                request("2026-11-02T00:00:00Z", "b", 7),
            ],
            ..Default::default()
        };
        let cache = AsvStatsCache {
            version: CACHE_VERSION,
            files: HashMap::from([
                ("z-resumed.jsonl".to_string(), resumed),
                ("a-original.jsonl".to_string(), original),
            ]),
        };
        let unique = unique_requests(&cache);
        assert_eq!(unique.len(), 2);
        let owner_of_a = unique.iter().find(|(_, rec, _)| rec.k.as_deref() == Some("a")).unwrap().0;
        assert_eq!(owner_of_a, "a-original.jsonl");
        assert_eq!(merge_into_summary(&cache, Tz::UTC).message_count, 2);
    }

    #[test]
    fn groups_utc_timestamps_in_the_selected_time_zone() {
        let shanghai: Tz = "Asia/Shanghai".parse().unwrap();
        let new_york: Tz = "America/New_York".parse().unwrap();

        assert_eq!(
            date_in_time_zone("2026-08-05T16:30:00Z", shanghai).as_deref(),
            Some("2026-08-06")
        );
        assert_eq!(
            date_in_time_zone("2026-03-08T04:30:00Z", new_york).as_deref(),
            Some("2026-03-07")
        );
    }
}
