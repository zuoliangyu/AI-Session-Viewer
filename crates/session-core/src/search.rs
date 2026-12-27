//! Global search over every session of one source.
//!
//! The work is split into independent steps:
//!
//! 1. [`list_candidates`] lists the sessions with their names and tags (no
//!    transcript is read) and [`select_candidates`] applies the tag filter
//!    and the newest-first order;
//! 2. [`match_tags`] / [`match_name`] match what the listing already knows;
//! 3. the optional [`crate::search_index`] rules transcripts out without
//!    opening them; for those it does not know, [`RawFilter`] reads the file;
//! 4. [`match_messages`] matches the parsed messages.
//!
//! Step 3 only skips work: results are the same with and without an index.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use lru::LruCache;
use parking_lot::Mutex;
use rayon::prelude::*;
use serde::Serialize;

use crate::metadata::{self, MetadataFile};
use crate::models::message::{DisplayContentBlock, DisplayMessage};
use crate::models::session::SessionIndexEntry;
use crate::provider::common::{project_short_name, truncate_ellipsis};
use crate::provider::{antigravity, claude, codex, gemini, grok, omp};
use crate::search_index::{self, Lookup, Verdict};
use crate::sources::Source;
use crate::state::FileSignature;

/// Content matches reported per session.
const MAX_MATCHES_PER_SESSION: usize = 5;
const CONTEXT_CHARS: usize = 50;
const NAME_CHARS: usize = 100;

/// Error of a search replaced by a newer one of the same client.
pub const SEARCH_CANCELLED: &str = "搜索已被新的搜索取代";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchScope {
    All,
    Session,
    Content,
    Tags,
}

impl SearchScope {
    pub fn from_query(value: &str) -> Self {
        match value {
            "session" => Self::Session,
            "content" => Self::Content,
            "tags" => Self::Tags,
            _ => Self::All,
        }
    }

    fn includes_session(self) -> bool {
        matches!(self, Self::All | Self::Session)
    }

    fn includes_content(self) -> bool {
        matches!(self, Self::All | Self::Content)
    }

    fn includes_tags(self) -> bool {
        matches!(self, Self::All | Self::Tags)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub source: String,
    pub project_id: String,
    pub project_name: String,
    pub session_id: String,
    pub first_prompt: Option<String>,
    /// Codex only: Codex Desktop's thread title (session_index.jsonl).
    /// Preferred over first_prompt for display. `None` for Claude.
    pub thread_name: Option<String>,
    pub alias: Option<String>,
    pub tags: Option<Vec<String>>,
    pub matched_text: String,
    pub role: String,
    pub timestamp: Option<String>,
    pub file_path: String,
    pub total_message_count: u32,
    pub matched_message_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResponse {
    pub results: Vec<SearchResult>,
    /// More sessions matched than `max_results` allowed to return.
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub source: String,
    pub query: String,
    pub max_results: usize,
    pub scope: SearchScope,
    /// Only sessions carrying all of these tags are searched.
    pub tags: Vec<String>,
}

// ── Cancellation ──

/// Lets a client's newer search stop its older one. Clients never share a
/// ticket, so several browsers on one server cannot cancel each other.
#[derive(Clone, Default)]
pub struct SearchTicket {
    latest: Arc<AtomicU64>,
    sequence: u64,
}

impl SearchTicket {
    /// Register search number `sequence` of `client_id`. The number comes
    /// from the client, so a request that arrives late cannot cancel a newer
    /// one that overtook it. Without an id the search is never cancelled.
    pub fn begin(client_id: Option<&str>, sequence: u64) -> Self {
        static CLIENTS: OnceLock<Mutex<LruCache<String, Arc<AtomicU64>>>> = OnceLock::new();
        let Some(client_id) = client_id.filter(|id| !id.is_empty() && id.len() <= 128) else {
            return Self::default();
        };
        let latest = CLIENTS
            .get_or_init(|| Mutex::new(LruCache::new(NonZeroUsize::new(256).unwrap())))
            .lock()
            .get_or_insert(client_id.to_string(), || Arc::new(AtomicU64::new(0)))
            .clone();
        latest.fetch_max(sequence, Ordering::Relaxed);
        Self { latest, sequence }
    }

    fn is_cancelled(&self) -> bool {
        self.latest.load(Ordering::Relaxed) > self.sequence
    }
}

// ── Query ──

/// Split a query into terms: whitespace separates them, a double quote at the
/// start of a term opens an exact phrase (up to the next quote or the end).
/// A quote inside a word is an ordinary character. The search page highlights
/// with the same rules (`src/services/searchQuery.ts`).
fn parse_terms(query: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut rest = query.trim_start();
    while !rest.is_empty() {
        let (term, tail) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len())),
        };
        if !term.trim().is_empty() {
            let term = term.to_lowercase();
            if !terms.contains(&term) {
                terms.push(term);
            }
        }
        rest = tail.trim_start();
    }
    terms
}

/// One lowercase search term.
struct Term {
    text: String,
    /// The term as it reads inside JSON text (tool arguments are shown as
    /// JSON), when that differs: `C:\a` is displayed as `C:\\a` there.
    escaped: Option<String>,
}

impl Term {
    fn new(text: String) -> Self {
        let quoted = serde_json::to_string(&text).unwrap_or_default();
        let escaped = quoted
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .filter(|value| *value != text)
            .map(str::to_string);
        Self { text, escaped }
    }

    /// Where the term starts in `lowered`, and how long it is there.
    fn find(&self, lowered: &str, is_json: bool) -> Option<(usize, usize)> {
        if let Some(at) = lowered.find(&self.text) {
            return Some((at, self.text.len()));
        }
        let escaped = self.escaped.as_deref().filter(|_| is_json)?;
        lowered.find(escaped).map(|at| (at, escaped.len()))
    }
}

struct Query {
    terms: Vec<Term>,
    raw: RawFilter,
}

impl Query {
    fn parse(query: &str) -> Option<Self> {
        let terms = parse_terms(query);
        if terms.is_empty() {
            return None;
        }
        let raw = RawFilter::new(&terms);
        Some(Self {
            terms: terms.into_iter().map(Term::new).collect(),
            raw,
        })
    }

    /// Every term in the spellings [`Term::find`] looks for.
    fn spellings(&self) -> Vec<Vec<String>> {
        self.terms
            .iter()
            .map(|term| std::iter::once(term.text.clone()).chain(term.escaped.clone()).collect())
            .collect()
    }

    fn matches_text(&self, text: &str) -> bool {
        let lowered = text.to_lowercase();
        self.terms.iter().all(|term| lowered.contains(&term.text))
    }
}

// ── Raw prefilter ──

/// A necessary condition on a transcript's raw bytes, checked line by line
/// before the expensive parse. It may let a file through that has no match,
/// but must not reject one that has.
///
/// The same text can be stored in several ways: plain, escaped once (a JSON
/// string), escaped twice (JSON inside a JSON string, e.g. Codex arguments),
/// with non-ASCII written as `\uXXXX`, or re-indented for display. So terms
/// are cut at whitespace, and backslashes are ignored on both sides: `\"`,
/// `\\\"` and `"` all compare as `"`.
struct RawFilter {
    fragments: Vec<String>,
    /// A fragment has non-ASCII letters with case (é, Я), so ASCII
    /// lowercasing of the file is not enough.
    unicode_case: bool,
}

impl RawFilter {
    fn new(terms: &[String]) -> Self {
        let mut fragments: Vec<String> = Vec::new();
        for part in terms
            .iter()
            .flat_map(|term| term.split(|c: char| c.is_whitespace() || c.is_control()))
        {
            // Which lowercase sigma `Σ` becomes depends on what follows it,
            // so both are treated as one.
            let fragment = part.replace('\\', "").replace('ς', "σ");
            if !fragment.is_empty() && !fragments.contains(&fragment) {
                fragments.push(fragment);
            }
        }
        // U+0307 is what `İ` leaves behind when lowercased.
        let unicode_case = fragments
            .iter()
            .flat_map(|fragment| fragment.chars())
            .any(|c| c == '\u{307}' || !c.is_ascii() && !c.to_uppercase().eq(std::iter::once(c)));
        Self {
            fragments,
            unicode_case,
        }
    }

    /// `Ok(false)` rules the transcript out. Stops reading as soon as every
    /// fragment was seen, or when the search was cancelled.
    fn may_match(&self, mut reader: impl BufRead, ticket: &SearchTicket) -> std::io::Result<bool> {
        let mut missing: Vec<&str> = self.fragments.iter().map(String::as_str).collect();
        let mut line = Vec::new();
        let mut plain = Vec::new();
        while !missing.is_empty() {
            line.clear();
            if ticket.is_cancelled() || reader.read_until(b'\n', &mut line)? == 0 {
                return Ok(false);
            }
            strip_backslashes(&line, &mut plain, false);
            self.remove_found(&plain, &mut missing);
            if !missing.is_empty() && line.windows(2).any(|pair| pair == b"\\u") {
                strip_backslashes(&line, &mut plain, true);
                self.remove_found(&plain, &mut missing);
            }
        }
        Ok(true)
    }

    fn remove_found(&self, plain: &[u8], missing: &mut Vec<&str>) {
        let text = String::from_utf8_lossy(plain);
        // The Kelvin sign and `İ` become ASCII letters when lowercased.
        if self.unicode_case || text.contains('\u{212a}') || text.contains('İ') {
            let lowered = text.to_lowercase().replace('ς', "σ");
            missing.retain(|fragment| !lowered.contains(fragment));
        } else {
            missing.retain(|fragment| !text.contains(fragment));
        }
    }
}

/// Copy `line` in ASCII lowercase without its backslashes. With
/// `decode_unicode`, `\uXXXX` (and surrogate pairs) become the characters
/// they stand for, however many backslashes precede them.
fn strip_backslashes(line: &[u8], out: &mut Vec<u8>, decode_unicode: bool) {
    out.clear();
    let mut rest = line;
    while let Some(at) = rest.iter().position(|byte| *byte == b'\\') {
        out.extend_from_slice(&rest[..at]);
        rest = skip_backslashes(&rest[at..]);
        if !decode_unicode {
            continue;
        }
        let Some(first) = unicode_escape(rest) else {
            continue;
        };
        let pair = skip_backslashes(&rest[5..]);
        let low = if pair.len() < rest.len() - 5 {
            unicode_escape(pair)
        } else {
            None
        };
        let units = [first, low.unwrap_or(0)];
        if let Some(Ok(c)) = char::decode_utf16(units).next() {
            if c != '\\' {
                let mut buffer = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
            }
            // A character outside the BMP consumed both halves.
            rest = if c.len_utf16() == 2 { &pair[5..] } else { &rest[5..] };
        }
    }
    out.extend_from_slice(rest);
    out.make_ascii_lowercase();
}

fn skip_backslashes(bytes: &[u8]) -> &[u8] {
    let count = bytes.iter().take_while(|byte| **byte == b'\\').count();
    &bytes[count..]
}

/// The code unit of a leading `uXXXX`.
fn unicode_escape(bytes: &[u8]) -> Option<u16> {
    let digits = bytes.strip_prefix(b"u")?.get(..4)?;
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u16::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

// ── Candidates ──

/// A session as the listing describes it, before its transcript is read.
struct Candidate {
    source: Source,
    project_id: String,
    project_name: String,
    session_id: String,
    first_prompt: Option<String>,
    thread_name: Option<String>,
    alias: Option<String>,
    /// Everything the session can be called: titles, aliases, first prompt.
    names: Vec<String>,
    tags: Vec<String>,
    path: PathBuf,
    message_count: u32,
}

impl Candidate {
    fn new(
        source: Source,
        project_id: String,
        project_name: String,
        entry: SessionIndexEntry,
        metadata: &MetadataFile,
    ) -> Self {
        let meta = metadata.sessions.get(&entry.session_id);
        let meta_alias = meta.and_then(|meta| meta.alias.clone());
        let mut names: Vec<String> = Vec::new();
        for name in [&entry.alias, &meta_alias, &entry.thread_name, &entry.first_prompt]
            .into_iter()
            .flatten()
        {
            let name = name.trim();
            if !name.is_empty() && !names.iter().any(|existing| existing == name) {
                names.push(name.to_string());
            }
        }
        Self {
            source,
            project_id,
            project_name,
            first_prompt: entry
                .first_prompt
                .map(|prompt| truncate_ellipsis(&prompt, NAME_CHARS)),
            thread_name: entry.thread_name,
            alias: entry.alias.or(meta_alias),
            names,
            tags: meta.map(|meta| meta.tags.clone()).unwrap_or_default(),
            path: PathBuf::from(entry.file_path),
            message_count: entry.message_count,
            session_id: entry.session_id,
        }
    }

    fn result(&self, role: &str, matched_text: String, total_message_count: u32) -> SearchResult {
        SearchResult {
            source: self.source.as_str().to_string(),
            project_id: self.project_id.clone(),
            project_name: self.project_name.clone(),
            session_id: self.session_id.clone(),
            first_prompt: self.first_prompt.clone(),
            thread_name: self.thread_name.clone(),
            alias: self.alias.clone(),
            tags: Some(self.tags.clone()).filter(|tags| !tags.is_empty()),
            matched_text,
            role: role.to_string(),
            timestamp: None,
            file_path: self.path.to_string_lossy().into_owned(),
            total_message_count,
            matched_message_id: None,
        }
    }
}

/// Every session of a source, listed once. Names and tags come from the
/// session lists and the metadata files.
fn list_candidates(source: Source) -> Vec<Candidate> {
    if source == Source::Claude {
        return list_claude_candidates();
    }
    let metadata = metadata::load_metadata(source.as_str(), "");
    list_with_projects(source)
        .into_iter()
        .map(|(project_id, project_name, entry)| {
            Candidate::new(source, project_id, project_name, entry, &metadata)
        })
        .collect()
}

/// `(project id, project name, session)`, grouped the way each provider
/// groups its project list.
fn list_with_projects(source: Source) -> Vec<(String, String, SessionIndexEntry)> {
    let by_directory = |sessions: Vec<SessionIndexEntry>, fallback: Option<(&str, &str)>| {
        sessions
            .into_iter()
            .filter_map(|entry| {
                let (id, name) = match (&entry.cwd, fallback) {
                    (Some(cwd), _) => (cwd.clone(), project_short_name(cwd)),
                    (None, Some((id, name))) => (id.to_string(), name.to_string()),
                    (None, None) => return None,
                };
                Some((id, name, entry))
            })
            .collect::<Vec<_>>()
    };
    match source {
        Source::Claude => Vec::new(),
        Source::Codex => codex::load_all_sessions()
            .into_iter()
            .map(|(id, entry)| {
                let name = if let Some(date) = codex::parse_direct_project_id(&id) {
                    format!("Codex 直连对话 · {date}")
                } else if let Some(date) = codex::parse_virtual_project_id(&id) {
                    format!("未归属 · {date}")
                } else {
                    project_short_name(&id)
                };
                (id, name, entry)
            })
            .collect(),
        Source::Grok => by_directory(
            grok::load_all_sessions(),
            Some(("<grok-unrooted>", "<grok-unrooted>")),
        ),
        Source::Omp => by_directory(omp::load_all_sessions(), None),
        Source::Antigravity => by_directory(
            antigravity::load_all_sessions(),
            Some((antigravity::NO_WORKSPACE_PROJECT, "未关联工作区")),
        ),
        // `tmp/<project>/chats/<file>`: the project is a directory name, which
        // is not always resolvable to the real path.
        Source::Gemini => gemini::load_all_sessions()
            .into_iter()
            .filter_map(|entry| {
                let id = Path::new(&entry.file_path)
                    .parent()?
                    .parent()?
                    .file_name()?
                    .to_str()?
                    .to_string();
                let name = entry.cwd.as_deref().map_or_else(|| id.clone(), project_short_name);
                Some((id, name, entry))
            })
            .collect(),
    }
}

/// Claude keeps one session list and one metadata file per project. The files
/// on disk decide what is searched, so a session the cached list doesn't know
/// yet is still found by its content.
fn list_claude_candidates() -> Vec<Candidate> {
    let mut projects: BTreeMap<String, (String, Vec<PathBuf>)> = BTreeMap::new();
    for (project_id, project_name, path) in claude::collect_all_jsonl_files() {
        projects
            .entry(project_id)
            .or_insert_with(|| (project_name, Vec::new()))
            .1
            .push(path);
    }
    let mut candidates = Vec::new();
    for (project_id, (project_name, paths)) in projects {
        let metadata = metadata::load_metadata("claude", &project_id);
        let mut listed: HashMap<String, SessionIndexEntry> = claude::get_sessions(&project_id)
            .unwrap_or_default()
            .into_iter()
            .map(|entry| (entry.session_id.clone(), entry))
            .collect();
        for path in paths {
            let Some(session_id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let candidate = match listed.remove(session_id) {
                Some(entry) => Candidate::new(
                    Source::Claude,
                    project_id.clone(),
                    project_name.clone(),
                    entry,
                    &metadata,
                ),
                None => {
                    let meta = metadata.sessions.get(session_id);
                    Candidate {
                        source: Source::Claude,
                        project_id: project_id.clone(),
                        project_name: project_name.clone(),
                        session_id: session_id.to_string(),
                        first_prompt: None,
                        thread_name: None,
                        alias: meta.and_then(|meta| meta.alias.clone()),
                        names: meta.and_then(|meta| meta.alias.clone()).into_iter().collect(),
                        tags: meta.map(|meta| meta.tags.clone()).unwrap_or_default(),
                        message_count: 0,
                        path,
                    }
                }
            };
            candidates.push(candidate);
        }
    }
    candidates
}

/// The transcripts a search of `source` covers, for the index.
pub(crate) fn session_files(source: Source) -> Vec<PathBuf> {
    if source == Source::Claude {
        return claude::collect_all_jsonl_files()
            .into_iter()
            .map(|(_, _, path)| path)
            .collect();
    }
    list_with_projects(source)
        .into_iter()
        .map(|(_, _, entry)| PathBuf::from(entry.file_path))
        .collect()
}

/// Apply the tag filter, drop files that are gone, and order newest first
/// (ties by path), so a limited search always keeps the same, latest ones.
fn select_candidates(candidates: Vec<Candidate>, tags: &[String]) -> Vec<Candidate> {
    let mut dated: Vec<(u64, Candidate)> = candidates
        .into_par_iter()
        .filter(|candidate| tags.iter().all(|tag| candidate.tags.contains(tag)))
        .filter_map(|candidate| {
            let modified = crate::state::file_modified_key(&candidate.path).ok()?;
            Some((modified, candidate))
        })
        .collect();
    dated.sort_by(|(left_time, left), (right_time, right)| {
        right_time
            .cmp(left_time)
            .then_with(|| left.path.cmp(&right.path))
    });
    dated.into_iter().map(|(_, candidate)| candidate).collect()
}

// ── Matching ──

/// Every term is found in some tag; returns the first tag that matched.
fn match_tags<'a>(tags: &'a [String], query: &Query) -> Option<&'a str> {
    let lowered: Vec<String> = tags.iter().map(|tag| tag.to_lowercase()).collect();
    let mut first = None;
    for term in &query.terms {
        let at = lowered.iter().position(|tag| tag.contains(&term.text))?;
        first = Some(first.map_or(at, |first: usize| first.min(at)));
    }
    first.map(|at| tags[at].as_str())
}

/// The first session name that contains every term.
fn match_name<'a>(names: &'a [String], query: &Query) -> Option<&'a str> {
    names
        .iter()
        .find(|name| query.matches_text(name))
        .map(String::as_str)
}

/// Text of a block, and whether that text is JSON. The index covers exactly
/// this text.
pub(crate) fn block_text(block: &DisplayContentBlock) -> Option<(&str, bool)> {
    match block {
        DisplayContentBlock::Text { text } | DisplayContentBlock::Reasoning { text } => {
            Some((text.as_str(), false))
        }
        DisplayContentBlock::Thinking { thinking } => Some((thinking.as_str(), false)),
        DisplayContentBlock::ToolUse { input, .. } => Some((input.as_str(), true)),
        DisplayContentBlock::FunctionCall { arguments, .. } => Some((arguments.as_str(), true)),
        DisplayContentBlock::ToolResult { content, .. } => Some((content.as_str(), false)),
        DisplayContentBlock::FunctionCallOutput { output, .. } => Some((output.as_str(), false)),
        DisplayContentBlock::Image { .. } => None,
    }
}

/// A message matches when its blocks together contain every term. The excerpt
/// comes from the block with the most terms.
fn match_message(message: &DisplayMessage, terms: &[Term]) -> Option<String> {
    let mut found = vec![false; terms.len()];
    let mut best: Option<(usize, String)> = None;
    for block in &message.content {
        let Some((text, is_json)) = block_text(block) else {
            continue;
        };
        let lowered = text.to_lowercase();
        let mut count = 0;
        let mut first: Option<(usize, usize)> = None;
        for (index, term) in terms.iter().enumerate() {
            if let Some(hit) = term.find(&lowered, is_json) {
                found[index] = true;
                count += 1;
                if first.is_none_or(|(at, _)| hit.0 < at) {
                    first = Some(hit);
                }
            }
        }
        if let Some((at, len)) = first {
            if best.as_ref().is_none_or(|(most, _)| count > *most) {
                best = Some((count, excerpt(text, &lowered, at, len)));
            }
        }
    }
    if found.iter().all(|found| *found) {
        best.map(|(_, excerpt)| excerpt)
    } else {
        None
    }
}

/// The matching messages of one session, one result per message.
fn match_messages(
    candidate: &Candidate,
    messages: &[DisplayMessage],
    query: &Query,
) -> Vec<SearchResult> {
    messages
        .iter()
        .filter_map(|message| {
            let matched = match_message(message, &query.terms)?;
            Some(SearchResult {
                timestamp: message.timestamp.clone(),
                matched_message_id: message.uuid.clone(),
                ..candidate.result(&message.role, matched, messages.len() as u32)
            })
        })
        .take(MAX_MATCHES_PER_SESSION)
        .collect()
}

/// The match at `at..at + len` of `lowered` (the lowercase of `text`) with
/// some context, cut from the original text.
fn excerpt(text: &str, lowered: &str, at: usize, len: usize) -> String {
    let start = original_offset(text, lowered, at);
    let end = original_offset(text, lowered, at + len).max(start);
    let from = text[..start]
        .char_indices()
        .rev()
        .take(CONTEXT_CHARS)
        .last()
        .map_or(start, |(index, _)| index);
    let to = text[end..]
        .char_indices()
        .nth(CONTEXT_CHARS)
        .map_or(text.len(), |(index, _)| end + index);
    text[from..to].to_string()
}

/// Map a byte offset in the lowercase text back to the original. Lowercasing
/// can change a character's length (`İ`), so the offsets may differ.
fn original_offset(text: &str, lowered: &str, offset: usize) -> usize {
    let same_layout = text.len() == lowered.len() && text.is_char_boundary(offset);
    if text.is_ascii() || same_layout {
        return offset.min(text.len());
    }
    let mut position = 0;
    for (index, c) in text.char_indices() {
        if position >= offset {
            return index;
        }
        position += c.to_lowercase().map(char::len_utf8).sum::<usize>();
    }
    text.len()
}

// ── Search ──

pub(crate) fn open_transcript(source: Source, path: &Path) -> Result<Box<dyn BufRead>, String> {
    if source == Source::Codex {
        return codex::open_rollout(path);
    }
    if source == Source::Antigravity && !antigravity::is_fts_path(path) {
        return antigravity::open_transcript_for_search(path);
    }
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    Ok(Box::new(BufReader::new(file)))
}

/// Parse without filling the message cache, so scanning many hits can't evict
/// the session the user is viewing.
fn parse_transcript(source: Source, path: &Path) -> Result<Vec<DisplayMessage>, String> {
    match source {
        Source::Claude => crate::parser::jsonl::parse_all_messages_for_search(path),
        Source::Codex => codex::parse_all_messages_for_search(path),
        _ => crate::sources::parse_all(source.as_str(), path),
    }
}

/// Whether the transcript has to be parsed: decided by the index if it can,
/// else by reading the file.
fn may_match(
    candidate: &Candidate,
    query: &Query,
    index: Option<&Lookup>,
    ticket: &SearchTicket,
) -> bool {
    let verdict = index.map_or(Verdict::Scan, |index| {
        let signature = FileSignature::of(&candidate.path);
        index.verdict(candidate.source, &candidate.path, signature)
    });
    match verdict {
        Verdict::Skip => false,
        Verdict::Parse => true,
        // A file damaged halfway can still have readable messages before that.
        Verdict::Scan => {
            if candidate.source == Source::Antigravity && antigravity::is_fts_path(&candidate.path)
            {
                true
            } else {
                open_transcript(candidate.source, &candidate.path)
                    .is_ok_and(|reader| query.raw.may_match(reader, ticket).unwrap_or(true))
            }
        }
    }
}

/// All results of one session: tag, name, then content matches. The
/// transcript is only opened when the scope includes content.
fn search_candidate(
    candidate: &Candidate,
    query: &Query,
    scope: SearchScope,
    index: Option<&Lookup>,
    ticket: &SearchTicket,
) -> Vec<SearchResult> {
    if ticket.is_cancelled() {
        return Vec::new();
    }
    let mut results = Vec::new();
    if scope.includes_tags() {
        if let Some(tag) = match_tags(&candidate.tags, query) {
            results.push(candidate.result("tag", tag.to_string(), candidate.message_count));
        }
    }
    if scope.includes_session() {
        if let Some(name) = match_name(&candidate.names, query) {
            let name = truncate_ellipsis(name, NAME_CHARS);
            results.push(candidate.result("session", name, candidate.message_count));
        }
    }
    if scope.includes_content()
        && may_match(candidate, query, index, ticket)
        && !ticket.is_cancelled()
    {
        if let Ok(messages) = parse_transcript(candidate.source, &candidate.path) {
            let found = match_messages(candidate, &messages, query);
            // Only with a content match: which other files get parsed depends
            // on the index, and the results must not.
            if !found.is_empty() {
                for result in &mut results {
                    result.total_message_count = messages.len() as u32;
                }
            }
            results.extend(found);
        }
    }
    results
}

/// Results put back into candidate order while later candidates may finish
/// before earlier ones.
#[derive(Default)]
struct InOrder {
    results: Vec<SearchResult>,
    /// Candidates whose results are in `results`: all before this one.
    settled: usize,
    /// Finished candidates that wait for an earlier one.
    waiting: BTreeMap<usize, Vec<SearchResult>>,
}

impl InOrder {
    fn add(&mut self, index: usize, found: Vec<SearchResult>) {
        self.waiting.insert(index, found);
        while let Some(found) = self.waiting.remove(&self.settled) {
            self.results.extend(found);
            self.settled += 1;
        }
    }
}

/// Search candidates in order until more than `max_results` were found. Every
/// thread takes the next candidate as soon as it is free, so one huge
/// transcript never holds up the others. Only results without a gap before
/// them count, so the outcome does not depend on thread timing.
///
/// The threads are not rayon's: a search can take seconds, and the session
/// lists need that pool meanwhile.
fn collect_results(
    candidates: &[Candidate],
    max_results: usize,
    ticket: &SearchTicket,
    search: impl Fn(&Candidate) -> Vec<SearchResult> + Sync,
) -> Result<SearchResponse, String> {
    let next = AtomicUsize::new(0);
    let enough = AtomicBool::new(false);
    let collected = Mutex::new(InOrder::default());
    let work = || {
        while !enough.load(Ordering::Relaxed) && !ticket.is_cancelled() {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(candidate) = candidates.get(index) else {
                return;
            };
            let found = search(candidate);
            let mut collected = collected.lock();
            collected.add(index, found);
            if collected.results.len() > max_results {
                enough.store(true, Ordering::Relaxed);
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..rayon::current_num_threads().min(candidates.len()) {
            scope.spawn(work);
        }
    });
    if ticket.is_cancelled() {
        return Err(SEARCH_CANCELLED.to_string());
    }
    let mut results = collected.into_inner().results;
    let truncated = results.len() > max_results;
    results.truncate(max_results);
    Ok(SearchResponse { results, truncated })
}

pub fn global_search(
    request: &SearchRequest,
    ticket: &SearchTicket,
) -> Result<SearchResponse, String> {
    let source = Source::parse(&request.source)?;
    let Some(query) = Query::parse(&request.query) else {
        return Ok(SearchResponse::default());
    };
    if request.max_results == 0 {
        return Ok(SearchResponse::default());
    }
    if ticket.is_cancelled() {
        return Err(SEARCH_CANCELLED.to_string());
    }
    let _guard = search_index::search_started();
    let candidates = select_candidates(list_candidates(source), &request.tags);
    let index = request
        .scope
        .includes_content()
        .then(|| search_index::lookup(&query.spellings()))
        .flatten();
    collect_results(&candidates, request.max_results, ticket, |candidate| {
        search_candidate(candidate, &query, request.scope, index.as_ref(), ticket)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("asv-search-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// A Claude session with one user message per text, `age` seconds old.
        fn session(&self, name: &str, texts: &[&str], tags: &[&str], age: i64) -> Candidate {
            let path = self.0.join(format!("{name}.jsonl"));
            let rows: Vec<String> = texts
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    serde_json::json!({
                        "type": "user",
                        "uuid": format!("{name}-{index}"),
                        "message": {"role": "user", "content": text}
                    })
                    .to_string()
                })
                .collect();
            std::fs::write(&path, rows.join("\n")).unwrap();
            let time = filetime::FileTime::from_unix_time(1_700_000_000 - age, 0);
            filetime::set_file_mtime(&path, time).unwrap();
            Candidate {
                source: Source::Claude,
                project_id: "project".into(),
                project_name: "project".into(),
                session_id: name.into(),
                first_prompt: None,
                thread_name: None,
                alias: None,
                names: vec![format!("会话 {name}")],
                tags: tags.iter().map(|tag| tag.to_string()).collect(),
                path,
                message_count: texts.len() as u32,
            }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn message(content: Vec<DisplayContentBlock>) -> DisplayMessage {
        DisplayMessage {
            uuid: None,
            parent_uuid: None,
            role: "assistant".into(),
            timestamp: None,
            model: None,
            content,
        }
    }

    fn text(text: &str) -> DisplayContentBlock {
        DisplayContentBlock::Text { text: text.into() }
    }

    fn matched(query: &str, message: &DisplayMessage) -> Option<String> {
        match_message(message, &Query::parse(query).unwrap().terms)
    }

    fn may_match(query: &str, raw: &str) -> bool {
        Query::parse(query)
            .unwrap()
            .raw
            .may_match(raw.as_bytes(), &SearchTicket::default())
            .unwrap()
    }

    #[test]
    fn queries_split_into_words_and_quoted_phrases() {
        assert_eq!(parse_terms("  Foo\tbar  foo "), ["foo", "bar"]);
        assert_eq!(parse_terms("\"Hello World\" x"), ["hello world", "x"]);
        assert_eq!(parse_terms("\"never closed"), ["never closed"]);
        assert_eq!(parse_terms("name=\"a b\""), ["name=\"a", "b\""]);
        assert_eq!(parse_terms("查找　全角空格"), ["查找", "全角空格"]);
        assert!(parse_terms(" \"\" \"  \" ").is_empty());
        assert!(Query::parse("   ").is_none());
    }

    #[test]
    fn all_terms_must_occur_in_one_message() {
        let both = message(vec![text("first Alpha"), text("then beta gamma")]);
        assert_eq!(matched("alpha beta", &both).as_deref(), Some("first Alpha"));
        assert_eq!(
            matched("alpha beta gamma", &both).as_deref(),
            Some("then beta gamma")
        );
        assert!(matched("\"beta gamma\"", &both).is_some());
        assert!(matched("\"gamma beta\"", &both).is_none());
        assert!(matched("alpha missing", &both).is_none());
    }

    #[test]
    fn tool_arguments_match_unescaped_paths_and_quotes() {
        let call = message(vec![DisplayContentBlock::ToolUse {
            id: "1".into(),
            name: "Bash".into(),
            input: serde_json::to_string_pretty(
                &serde_json::json!({"command": "type C:\\new\\a.txt \"x\""}),
            )
            .unwrap(),
        }]);
        assert!(matched("C:\\new\\a.txt", &call).is_some());
        assert!(matched("a.txt \"x\"", &call).is_some());
        // Plain output is compared as it is shown.
        assert!(matched("C:\\new", &message(vec![text("C:\\\\new")])).is_none());
    }

    #[test]
    fn raw_filter_accepts_every_way_a_text_can_be_stored() {
        let shown = "路径 C:\\new\\build \"引号\"\n下一行 Émile 😀 end";
        let once = serde_json::json!({ "text": shown }).to_string();
        let twice = serde_json::json!({ "arguments": once }).to_string();
        // The same documents with every non-ASCII character as \uXXXX.
        let ascii = |json: &str| {
            json.chars()
                .map(|c| {
                    if c.is_ascii() {
                        return c.to_string();
                    }
                    let mut units = [0u16; 2];
                    c.encode_utf16(&mut units)
                        .iter()
                        .map(|unit| format!("\\u{unit:04X}"))
                        .collect()
                })
                .collect::<String>()
        };
        let once_ascii = ascii(&once);
        let twice_ascii = serde_json::json!({ "arguments": once_ascii }).to_string();
        for raw in [&once, &twice, &once_ascii, &twice_ascii] {
            for query in [
                "C:\\new\\build",
                "new\\build",
                "new",
                "build",
                "\"引号\"",
                "引号\"",
                "\"build \"",
                "下一行",
                "émile",
                "😀",
                "END",
                "路径 下一行",
            ] {
                assert!(may_match(query, raw), "{query} in {raw}");
            }
            assert!(!may_match("absent", raw));
            assert!(!may_match("路径 absent", raw));
        }
        // Escapes that are part of the text itself.
        assert!(may_match("\\u4e2d", "{\"text\":\"\\\\u4e2d\"}"));
        assert!(may_match("4e2d", "{\"text\":\"\\\\u4e2d\"}"));
        assert!(may_match("a\\b", "{\"text\":\"a\\u005cb\"}"));
        // Tool input is re-indented for display.
        assert!(may_match("command\": ls\"", "{\"command\":\"ls\"}"));
    }

    #[test]
    fn malformed_unicode_escapes_are_left_alone() {
        let mut out = Vec::new();
        for line in ["\\u12", "\\ud83d", "\\ud83d\\u0041", "\\uzzzz", "a\\", "\\\\"] {
            strip_backslashes(line.as_bytes(), &mut out, true);
            assert!(std::str::from_utf8(&out).is_ok(), "{line}");
        }
        strip_backslashes(b"\\ud83d\\ude00!\\u0041", &mut out, true);
        assert_eq!(out, "😀!a".as_bytes());
    }

    #[test]
    fn excerpts_keep_the_original_text_around_the_match() {
        let long = format!("{}İ目标{}", "前".repeat(80), "后".repeat(80));
        let found = matched("目标", &message(vec![text(&long)])).unwrap();
        assert_eq!(
            found,
            format!("{}İ目标{}", "前".repeat(49), "后".repeat(50))
        );
        assert_eq!(matched("short", &message(vec![text("Short")])).unwrap(), "Short");
    }

    #[test]
    fn newest_sessions_win_and_repeated_searches_agree() {
        let dir = TempDir::new();
        let sessions = || {
            (0..150)
                .map(|index| dir.session(&format!("s{index:03}"), &["needle"], &[], index))
                .rev()
                .collect::<Vec<_>>()
        };
        let query = Query::parse("needle").unwrap();
        let ticket = SearchTicket::default();
        let run = |max_results| {
            let candidates = select_candidates(sessions(), &[]);
            collect_results(&candidates, max_results, &ticket, |candidate| {
                search_candidate(candidate, &query, SearchScope::All, None, &ticket)
            })
            .unwrap()
        };
        let ids = |response: &SearchResponse| -> Vec<String> {
            response.results.iter().map(|result| result.session_id.clone()).collect()
        };
        let first = run(10);
        assert!(first.truncated);
        let newest: Vec<String> = (0..10).map(|index| format!("s{index:03}")).collect();
        assert_eq!(ids(&first), newest);
        assert_eq!(ids(&run(10)), newest);
        // Exactly the limit is not a truncated result.
        let all = run(150);
        assert_eq!(all.results.len(), 150);
        assert!(!all.truncated);
    }

    #[test]
    fn slow_sessions_change_neither_the_order_nor_the_limit() {
        let dir = TempDir::new();
        let candidates: Vec<Candidate> = (0..400)
            .map(|index| dir.session(&format!("s{index:03}"), &["needle"], &[], index))
            .collect();
        let searched = AtomicUsize::new(0);
        let run = |max_results| {
            searched.store(0, Ordering::Relaxed);
            collect_results(&candidates, max_results, &SearchTicket::default(), |candidate| {
                let index = searched.fetch_add(1, Ordering::Relaxed);
                // The newest sessions finish last.
                std::thread::sleep(std::time::Duration::from_millis(if index < 3 { 20 } else { 1 }));
                vec![candidate.result("user", String::new(), 1)]
            })
            .unwrap()
        };
        let limited = run(10);
        assert!(limited.truncated);
        let ids: Vec<&str> = limited.results.iter().map(|r| r.session_id.as_str()).collect();
        let newest: Vec<String> = (0..10).map(|index| format!("s{index:03}")).collect();
        assert_eq!(ids, newest);

        let all = run(400);
        assert!(!all.truncated);
        assert_eq!(searched.load(Ordering::Relaxed), 400);
        assert!(all.results.iter().map(|r| &r.session_id).eq(candidates.iter().map(|c| &c.session_id)));

        assert!(collect_results(&[], 10, &SearchTicket::default(), |_| Vec::new())
            .unwrap()
            .results
            .is_empty());
    }

    #[test]
    fn a_search_stops_once_enough_was_found() {
        let dir = TempDir::new();
        let candidates: Vec<Candidate> = (0..400)
            .map(|index| dir.session(&format!("s{index:03}"), &["needle"], &[], index))
            .collect();
        let searched = AtomicUsize::new(0);
        let response = collect_results(&candidates, 5, &SearchTicket::default(), |candidate| {
            searched.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(5));
            vec![candidate.result("user", String::new(), 1)]
        })
        .unwrap();
        assert!(response.truncated);
        assert!(searched.load(Ordering::Relaxed) < candidates.len());
    }

    #[test]
    fn tag_filter_applies_before_the_result_limit() {
        let dir = TempDir::new();
        let candidates = vec![
            dir.session("new", &["needle"], &["a"], 0),
            dir.session("old", &["needle"], &["a", "b"], 100),
        ];
        let selected = select_candidates(candidates, &["a".into(), "b".into()]);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].session_id, "old");
    }

    #[test]
    fn name_and_tag_scopes_do_not_read_the_transcript() {
        let dir = TempDir::new();
        let candidate = dir.session("one", &["needle"], &["Work Item", "later"], 0);
        std::fs::remove_file(&candidate.path).unwrap();
        let ticket = SearchTicket::default();
        let search = |query: &str, scope| {
            search_candidate(&candidate, &Query::parse(query).unwrap(), scope, None, &ticket)
        };
        assert_eq!(search("会话 one", SearchScope::Session).len(), 1);
        assert_eq!(search("needle", SearchScope::Session).len(), 0);
        let tags = search("later work", SearchScope::Tags);
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].matched_text, "Work Item");
        assert_eq!(search("one", SearchScope::Tags).len(), 0);
    }

    #[test]
    fn a_session_reports_a_bounded_number_of_messages() {
        let dir = TempDir::new();
        let candidate = dir.session("many", &["needle"; 20], &[], 0);
        let query = Query::parse("needle").unwrap();
        let ticket = SearchTicket::default();
        let results = search_candidate(&candidate, &query, SearchScope::Content, None, &ticket);
        assert_eq!(results.len(), MAX_MATCHES_PER_SESSION);
        assert_eq!(results[0].matched_message_id.as_deref(), Some("many-0"));
        assert_eq!(results[0].total_message_count, 20);
    }

    #[test]
    fn letters_that_lowercase_to_ascii_or_by_context_are_not_missed() {
        assert!(may_match("kelvin", "{\"text\":\"300 \u{212a}elvin\"}"));
        assert!(may_match("stanbul", "{\"text\":\"İstanbul\"}"));
        assert!(may_match("ΟΔΟΣ", "{\"text\":\"ΟΔΟΣ\\nx\"}"));
        assert!(may_match("ΣΑ", "{\"text\":\"ΟΣΑ\"}"));
    }

    /// Small deterministic generator (an LCG), so failures repeat.
    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % limit
        }

        fn text(&mut self, parts: usize) -> String {
            const PARTS: [&str; 36] = [
                "会话", "索引", "搜索", "压缩", "一", "テスト", "검색", "Error", "TypeError",
                "useState", "snake_case", "ID", "a", "\u{212a}", "İstanbul", "straße", "ΟΔΟΣ",
                "😀", "→", "C:\\new\\build", "\"quoted\"", "\\n", "\n", "\t", " ", " ", ", ",
                "=", "(", ")", "é", "É", "u0041", "10.5", "\u{3000}", "e\u{301}",
            ];
            (0..parts).map(|_| PARTS[self.below(PARTS.len())]).collect()
        }

        fn slice(&mut self, text: &str) -> String {
            let characters: Vec<char> = text.chars().collect();
            let start = self.below(characters.len());
            let length = 1 + self.below(9);
            characters[start..].iter().take(length).collect()
        }
    }

    /// Claude rows with plain text, tool input and tool output.
    fn random_session(random: &mut Random) -> (String, Vec<String>) {
        let mut rows = String::new();
        let mut texts = Vec::new();
        for _ in 0..1 + random.below(4) {
            let parts = 1 + random.below(20);
            let text = random.text(parts);
            let content = match random.below(3) {
                0 => serde_json::json!(text),
                1 => serde_json::json!([{"type": "tool_use", "id": "t", "name": "Bash", "input": {"command": text}}]),
                _ => serde_json::json!([
                    {"type": "tool_result", "tool_use_id": "t", "content": text},
                    {"type": "text", "text": "说明 Note"}
                ]),
            };
            let row = serde_json::json!({
                "type": "user", "uuid": "u", "message": {"role": "user", "content": content}
            });
            rows.push_str(&format!("{row}\n"));
            texts.push(text);
        }
        (rows, texts)
    }

    #[test]
    fn indexed_searches_return_exactly_what_a_full_parse_returns() {
        let dir = TempDir::new();
        let mut test = search_index::tests::TestIndex::new();
        // Small enough that some sessions are only partially indexed.
        test.set_session_limit(220);
        let mut random = Random(20_260_101);
        let mut texts = Vec::new();
        let mut candidates = Vec::new();
        for number in 0..60 {
            let candidate = dir.session(&format!("s{number:03}"), &[], &["标签"], number);
            let (rows, session_texts) = random_session(&mut random);
            std::fs::write(&candidate.path, rows).unwrap();
            texts.extend(session_texts);
            candidates.push(candidate);
        }
        let paths: Vec<&Path> = candidates
            .iter()
            .map(|candidate| candidate.path.as_path())
            .collect();
        test.sync(Source::Claude, &paths);
        // Some change afterwards, one is new to the index.
        for candidate in candidates.iter().step_by(9) {
            let (rows, session_texts) = random_session(&mut random);
            std::fs::write(&candidate.path, rows).unwrap();
            texts.extend(session_texts);
        }
        candidates.push(dir.session("new", &["会话 索引 Error"], &[], 500));
        let parsed: Vec<Vec<DisplayMessage>> = candidates
            .iter()
            .map(|candidate| parse_transcript(candidate.source, &candidate.path).unwrap())
            .collect();

        let ticket = SearchTicket::default();
        let mut skipped = 0;
        let mut matched = 0;
        for round in 0..400 {
            let source_text = texts[random.below(texts.len())].clone();
            let mut query_text = random.slice(&source_text);
            match random.below(5) {
                0 => query_text = query_text.to_uppercase(),
                1 => query_text = format!("\"{}\"", query_text.replace('"', "")),
                2 => query_text = format!("{query_text} {}", random.slice(&source_text)),
                3 => query_text.push_str(&random.text(1)),
                _ => {}
            }
            let Some(query) = Query::parse(&query_text) else {
                continue;
            };
            let spellings = query.spellings();
            let lookup = test.index.lookup(&spellings).unwrap();
            for (candidate, messages) in candidates.iter().zip(&parsed) {
                let run = |index: Option<&Lookup>| {
                    let results =
                        search_candidate(candidate, &query, SearchScope::All, index, &ticket);
                    serde_json::to_value(results).unwrap()
                };
                let indexed = run(lookup.as_ref());
                assert_eq!(indexed, run(None), "round {round}: {query_text:?}");
                let expected = match_messages(candidate, messages, &query).len();
                let content = indexed.as_array().unwrap().iter();
                let found = content.filter(|result| result["role"] != "session").count();
                assert_eq!(found, expected, "round {round}: {query_text:?}");
                matched += expected;
                let verdict = lookup.as_ref().map(|lookup| {
                    lookup.verdict(Source::Claude, &candidate.path, FileSignature::of(&candidate.path))
                });
                skipped += usize::from(verdict == Some(Verdict::Skip));
            }
        }
        assert!(matched > 200 && skipped > 1_000, "{matched} matched, {skipped} skipped");
    }

    #[test]
    fn a_newer_search_only_cancels_the_same_client() {
        let client = uuid::Uuid::new_v4().to_string();
        let other = uuid::Uuid::new_v4().to_string();
        let first = SearchTicket::begin(Some(&client), 1);
        let unrelated = SearchTicket::begin(Some(&other), 1);
        let anonymous = SearchTicket::begin(None, 0);
        assert!(!first.is_cancelled());
        let third = SearchTicket::begin(Some(&client), 3);
        assert!(first.is_cancelled());
        assert!(!third.is_cancelled());
        assert!(!unrelated.is_cancelled());
        assert!(!anonymous.is_cancelled());
        // Search 2 arrives after search 3: it is the outdated one.
        assert!(SearchTicket::begin(Some(&client), 2).is_cancelled());
        assert!(!third.is_cancelled());

        let request = SearchRequest {
            source: "claude".into(),
            query: "anything".into(),
            max_results: 5,
            scope: SearchScope::All,
            tags: Vec::new(),
        };
        assert_eq!(global_search(&request, &first).unwrap_err(), SEARCH_CANCELLED);
    }
}
