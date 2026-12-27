//! Optional full-text index that tells the global search which transcripts
//! need not be read.
//!
//! The index never produces a result by itself: it only rules sessions out,
//! and every match is still confirmed on the parsed messages by
//! [`crate::search`]. It may let too many sessions through but must never
//! hide one, so whatever it does not know for certain is scanned as before:
//! sessions that are not indexed yet or changed since, sessions with more
//! text than [`MAX_SESSION_TEXT`] ("partial"), and queries without a usable
//! fragment (a single letter, punctuation only).
//!
//! Text is split by the app, not by an FTS5 tokenizer. Runs of letters and
//! digits become overlapping 4-character fragments, runs of CJK characters
//! and symbols become pairs; the shorter fragments at the end of a run are
//! stored too, so `会`, `ab` or `会话` can be looked up as well. Fragments are
//! collected per ~32 KB of text and stored without positions or the text
//! (`content=''`, `detail=none`), about a tenth to a quarter of its size.
//!
//! The index is off by default: it is a second, if fragmentary, copy of
//! private conversations, takes up to hundreds of MB and minutes of work to
//! build. It lives in `<app dir>/search-index/` and can be deleted any time.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::{Condvar, Mutex};
use rusqlite::{params, Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::models::message::DisplayMessage;
use crate::persistence::{self, StateLock};
use crate::provider::codex;
use crate::search::{block_text, open_transcript, session_files};
use crate::sources::Source;
use crate::state::FileSignature;

/// Bump when the fragments or the schema change, and also when a provider
/// starts to show text it did not show before: unchanged files are not read
/// again otherwise, and that text would be missing from the index.
/// 2: replies to Codex's questions are shown as text instead of JSON.
const INDEX_FORMAT: u32 = 2;

/// Text per index row. Smaller rows are more precise but take more space.
const CHUNK_BYTES: usize = 32 * 1024;
/// Neighbouring pieces of a long text share this many characters, so every
/// phrase up to this length is complete in one of them.
const OVERLAP_CHARS: usize = 256;
/// Fragments looked up per term; more would not narrow the result further.
const MAX_QUERY_GRAMS: usize = 64;
/// Text indexed per session. Larger sessions are only partially indexed.
const MAX_SESSION_TEXT: u64 = 16 * 1024 * 1024;
/// An index row is `session id << CHUNK_BITS | chunk number`.
const CHUNK_BITS: u32 = 20;
/// A session appended to in many small steps is indexed anew at this point.
const MAX_FRAGMENTED_CHUNKS: i64 = 4096;

/// A session written to this recently is left to the scan until it rests.
const QUIET_PERIOD: Duration = Duration::from_secs(30);
/// Deleted sessions are wiped from the file at most this often, except after
/// a permanent deletion, which is handled right away.
const PURGE_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// The same for text that rewritten sessions no longer contain. Some sources
/// rewrite their files all the time, and a wipe rewrites the whole index.
const REPLACED_PURGE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const MERGE_PAGES: i64 = 500;

const STARTUP_DELAY: Duration = Duration::from_secs(15);
const AFTER_CHANGE: Duration = Duration::from_secs(35);
const IDLE_INTERVAL: Duration = Duration::from_secs(10 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60);

// ── Fragments ──

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Separator,
    /// Letters, digits and `_`.
    Word,
    /// CJK characters, arrows, emoji: each one carries meaning by itself.
    Symbol,
}

impl Kind {
    fn of(c: char) -> Self {
        let symbol = matches!(
            u32::from(c),
            0x3005..=0x3007
                | 0x3040..=0x30FF
                | 0x3400..=0x9FFF
                | 0xAC00..=0xD7AF
                | 0xF900..=0xFAFF
                | 0x20000..=0x3FFFF
                | 0x2190..=0x2BFF
                | 0x1F000..=0x1FAFF
        );
        if symbol {
            Self::Symbol
        } else if c == '_' || c.is_alphanumeric() {
            Self::Word
        } else {
            Self::Separator
        }
    }

    /// Characters per fragment.
    fn size(self) -> usize {
        if self == Self::Symbol {
            2
        } else {
            4
        }
    }
}

/// Visit the longest runs of one kind: `(kind, run, followed by something)`.
fn for_each_run<'a>(text: &'a str, mut visit: impl FnMut(Kind, &'a str, bool)) {
    let mut start = 0;
    let mut kind = Kind::Separator;
    for (at, c) in text.char_indices() {
        let next = Kind::of(c);
        if next != kind {
            if kind != Kind::Separator {
                visit(kind, &text[start..at], true);
            }
            start = at;
            kind = next;
        }
    }
    if kind != Kind::Separator {
        visit(kind, &text[start..], false);
    }
}

/// The fragment starting at every character of `run`; the last ones are
/// shorter than `size`.
fn grams(run: &str, size: usize) -> impl Iterator<Item = &str> {
    run.char_indices().map(move |(at, _)| {
        let rest = &run[at..];
        let end = rest.char_indices().nth(size).map_or(rest.len(), |(end, _)| end);
        &rest[..end]
    })
}

/// The distinct fragments of a (lowercase) text, separated by spaces.
/// Single letters are left out: nearly every text has all of them.
fn index_tokens(text: &str) -> String {
    let mut seen: HashSet<&str> = HashSet::with_capacity(8 * 1024);
    let mut tokens = String::new();
    for_each_run(text, |kind, run, _| {
        for gram in grams(run, kind.size()) {
            if kind == Kind::Word && gram.chars().nth(1).is_none() {
                continue;
            }
            if seen.insert(gram) {
                if !tokens.is_empty() {
                    tokens.push(' ');
                }
                tokens.push_str(gram);
            }
        }
    });
    tokens
}

/// The FTS5 expression every text containing `term` satisfies; `None` when
/// the term has no fragment to look up.
fn match_expression(term: &str) -> Option<String> {
    // Longer phrases may be cut between two rows, their beginning is not.
    let head = term
        .char_indices()
        .nth(OVERLAP_CHARS)
        .map_or(term, |(end, _)| &term[..end]);
    let mut parts: Vec<String> = Vec::new();
    for_each_run(head, |kind, run, closed| {
        let length = run.chars().count();
        if length >= kind.size() {
            for gram in grams(run, kind.size()).take(length - kind.size() + 1) {
                parts.push(format!("\"{gram}\""));
            }
        } else if kind == Kind::Symbol || length > 1 {
            // The word may go on in the text unless the term itself ends it.
            let suffix = if closed { "" } else { " *" };
            parts.push(format!("\"{run}\"{suffix}"));
        }
    });
    let mut seen = HashSet::new();
    parts.retain(|part| seen.insert(part.clone()));
    parts.truncate(MAX_QUERY_GRAMS);
    (!parts.is_empty()).then(|| parts.join(" AND "))
}

/// Collects the text of one session into index rows.
struct ChunkBuilder {
    buffer: String,
    chunks: Vec<String>,
    /// Text of the session so far, including what was indexed earlier.
    text_bytes: u64,
    limit: u64,
}

impl ChunkBuilder {
    fn new(text_bytes: u64, limit: u64) -> Self {
        Self {
            buffer: String::new(),
            chunks: Vec::new(),
            text_bytes,
            limit,
        }
    }

    /// `false` when the session's text limit is reached.
    fn add_message(&mut self, message: &DisplayMessage) -> bool {
        for block in &message.content {
            let Some((text, _)) = block_text(block) else {
                continue;
            };
            // Lowercased as a whole, exactly like the search does it.
            let lowered = text.to_lowercase();
            let total = self.text_bytes + lowered.len() as u64;
            if total > self.limit {
                return false;
            }
            self.text_bytes = total;
            self.add_text(&lowered);
        }
        true
    }

    fn add_text(&mut self, text: &str) {
        let mut rest = text;
        loop {
            let mut end = rest.len().min(CHUNK_BYTES);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            let piece = &rest[..end];
            if !self.buffer.is_empty() && self.buffer.len() + piece.len() > CHUNK_BYTES {
                self.flush();
            }
            self.buffer.push_str(piece);
            self.buffer.push('\n');
            if end == rest.len() {
                return;
            }
            let overlap = piece
                .char_indices()
                .rev()
                .nth(OVERLAP_CHARS - 1)
                .map_or(0, |(at, _)| at);
            rest = &rest[overlap..];
        }
    }

    fn flush(&mut self) {
        let tokens = index_tokens(&self.buffer);
        if !tokens.is_empty() {
            self.chunks.push(tokens);
        }
        self.buffer.clear();
    }

    fn finish(mut self) -> (Vec<String>, u64) {
        self.flush();
        (self.chunks, self.text_bytes)
    }
}

// ── Reading sessions ──

#[derive(Debug)]
pub(crate) enum SyncError {
    /// Another process is working on the index.
    Busy,
    /// The settings changed or the caller asked to stop.
    Stopped,
    Database(rusqlite::Error),
    Failed(String),
}

impl From<rusqlite::Error> for SyncError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => write!(f, "另一个进程正在更新搜索索引"),
            Self::Stopped => write!(f, "搜索索引更新已停止"),
            Self::Database(error) => write!(f, "{error}"),
            Self::Failed(error) => write!(f, "{error}"),
        }
    }
}

/// What reading a session yields for the index.
struct Extract {
    /// The rows continue those already stored.
    append: bool,
    chunks: Vec<String>,
    text_bytes: u64,
    partial: bool,
    /// Length and SHA-256 of the complete lines read, for sources whose
    /// lines can be indexed one by one.
    prefix: Option<(u64, Vec<u8>)>,
}

fn extract(
    source: Source,
    path: &Path,
    previous: Option<&Row>,
    limit: u64,
    stop: &dyn Fn() -> bool,
) -> Result<Extract, SyncError> {
    if matches!(source, Source::Claude | Source::Codex) {
        return extract_lines(source, path, previous, limit, stop);
    }
    // These combine several rows into a message, so they are parsed whole.
    let mut builder = ChunkBuilder::new(0, limit);
    let complete = match crate::sources::parse_all(source.as_str(), path) {
        Ok(messages) => messages.iter().all(|message| builder.add_message(message)),
        Err(_) => false,
    };
    let (chunks, text_bytes) = builder.finish();
    Ok(Extract {
        append: false,
        chunks,
        text_bytes,
        partial: !complete,
        prefix: None,
    })
}

/// Index a transcript line by line. When the part read last time is
/// unchanged only the lines after it are parsed. A compressed copy has the
/// same lines, so replacing `x.jsonl` by `x.jsonl.zst` adds nothing.
fn extract_lines(
    source: Source,
    path: &Path,
    previous: Option<&Row>,
    limit: u64,
    stop: &dyn Fn() -> bool,
) -> Result<Extract, SyncError> {
    let open = || open_transcript(source, path).map_err(SyncError::Failed);
    let mut reader = open()?;
    let mut hasher = Sha256::new();
    let mut length = 0u64;
    let mut known_text = 0u64;
    let mut append = false;
    if let Some((row, hash)) = previous.and_then(|row| Some((row, row.prefix_hash.as_ref()?))) {
        let unchanged = hash_prefix(&mut *reader, row.prefix_len, &mut hasher, stop)?
            && hasher.clone().finalize().to_vec() == *hash;
        if unchanged {
            append = true;
            length = row.prefix_len;
            known_text = row.text_bytes;
        } else {
            reader = open()?;
            hasher = Sha256::new();
        }
    }

    let mut builder = ChunkBuilder::new(known_text, limit);
    let mut partial = false;
    let mut line = Vec::new();
    loop {
        if stop() {
            return Err(SyncError::Stopped);
        }
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            // Damaged from here on: the scan decides what it can still read.
            Err(_) => {
                partial = true;
                break;
            }
        }
        // An unfinished last line is indexed, but read again next time.
        if line.last() == Some(&b'\n') {
            hasher.update(&line);
            length += line.len() as u64;
        }
        if let Some(message) = display_message(source, &line) {
            if !builder.add_message(&message) {
                partial = true;
                break;
            }
        }
    }
    let (chunks, text_bytes) = builder.finish();
    Ok(Extract {
        append,
        chunks,
        text_bytes,
        partial,
        prefix: (!partial).then(|| (length, hasher.finalize().to_vec())),
    })
}

/// Hash the first `length` bytes; `false` when there are fewer.
fn hash_prefix(
    reader: &mut dyn BufRead,
    length: u64,
    hasher: &mut Sha256,
    stop: &dyn Fn() -> bool,
) -> Result<bool, SyncError> {
    let mut left = length;
    while left > 0 {
        if stop() {
            return Err(SyncError::Stopped);
        }
        let used = match reader.fill_buf() {
            Ok([]) | Err(_) => return Ok(false),
            Ok(bytes) => {
                let used = bytes.len().min(usize::try_from(left).unwrap_or(usize::MAX));
                hasher.update(&bytes[..used]);
                used
            }
        };
        reader.consume(used);
        left -= used as u64;
    }
    Ok(true)
}

/// The message a transcript line is shown as. Codex messages a rollback
/// removes later are included, which only makes the index less strict.
fn display_message(source: Source, line: &[u8]) -> Option<DisplayMessage> {
    let line = std::str::from_utf8(line).ok()?;
    if source == Source::Claude {
        return crate::parser::jsonl::display_message_from_line(line);
    }
    let line = line.trim_start_matches('\u{feff}').trim();
    if !line.contains("response_item") {
        return None;
    }
    let row: serde_json::Value = serde_json::from_str(line).ok()?;
    codex::display_message_from_row(&row, 0)
}

// ── Storage ──

/// A session file as the search lists it.
pub(crate) struct SessionFile {
    pub source: Source,
    pub path: PathBuf,
}

/// Codex moves and compresses its files but never renames a thread; the
/// other sources keep a session in one place.
fn session_key(source: Source, path: &Path) -> String {
    let codex_name = (source == Source::Codex)
        .then(|| codex::plain_rollout_path(path))
        .and_then(|plain| Some(plain.file_name()?.to_string_lossy().into_owned()));
    let name = codex_name.unwrap_or_else(|| path.to_string_lossy().into_owned());
    format!("{}:{name}", source.as_str())
}

struct Row {
    id: i64,
    path: String,
    signature: FileSignature,
    partial: bool,
    chunks: i64,
    text_bytes: u64,
    prefix_len: u64,
    prefix_hash: Option<Vec<u8>>,
}

fn load_rows(conn: &Connection) -> rusqlite::Result<HashMap<String, Row>> {
    let mut statement = conn.prepare(
        "SELECT key, id, path, modified, len, partial, chunks, text_bytes, prefix_len, prefix_hash
         FROM sessions",
    )?;
    let rows = statement.query_map([], |row| {
        let unsigned = |index: usize| row.get::<_, i64>(index).map(|value| value as u64);
        Ok((
            row.get::<_, String>(0)?,
            Row {
                id: row.get(1)?,
                path: row.get(2)?,
                signature: FileSignature {
                    modified_key: unsigned(3)?,
                    len: unsigned(4)?,
                },
                partial: row.get(5)?,
                chunks: row.get(6)?,
                text_bytes: unsigned(7)?,
                prefix_len: unsigned(8)?,
                prefix_hash: row.get(9)?,
            },
        ))
    })?;
    rows.collect()
}

fn get_meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| row.get(0))
        .optional()
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [key, value],
    )
    .map(|_| ())
}

fn delete_chunks(conn: &Connection, session: i64) -> rusqlite::Result<()> {
    let first = session << CHUNK_BITS;
    let last = first | ((1 << CHUNK_BITS) - 1);
    conn.execute("DELETE FROM grams WHERE rowid BETWEEN ?1 AND ?2", [first, last])
        .map(|_| ())
}

/// Run a statement to its end, ignoring the rows it returns.
fn drain(conn: &Connection, sql: &str) -> rusqlite::Result<()> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while rows.next()?.is_some() {}
    Ok(())
}

/// Empty the write-ahead log into the database. `false` while a reader still
/// needs it.
fn checkpoint(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get::<_, i64>(0))
        .map(|busy| busy == 0)
}

fn is_damaged(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

fn is_locked(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

fn unix_now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

/// The directory and the index file are readable by the user only; SQLite
/// gives its side files the mode of the main file.
fn create_private(dir: &Path, file: Option<&Path>) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    if let Some(file) = file {
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(file)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        if let Some(file) = file {
            fs::set_permissions(file, fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
pub(crate) struct SyncReport {
    /// Some sessions were still being written, or the wipe is still due.
    pub unfinished: bool,
    /// Sessions read and stored in this run (checked by the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    pub stored: usize,
}

pub(crate) struct Index {
    dir: PathBuf,
    /// The rebuild counter of the settings; an index of another one is void.
    revision: u64,
    session_limit: u64,
    quiet_period: Duration,
    purge_interval: Duration,
    /// Rest between sessions, so the build takes part of one core only.
    throttle: bool,
}

impl Index {
    fn new(dir: PathBuf, revision: u64) -> Self {
        Self {
            dir,
            revision,
            session_limit: MAX_SESSION_TEXT,
            quiet_period: QUIET_PERIOD,
            purge_interval: PURGE_INTERVAL,
            throttle: true,
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("index.sqlite")
    }

    fn files(&self) -> [PathBuf; 3] {
        // The log goes first: applied to a new database it would damage it.
        ["index.sqlite-wal", "index.sqlite-shm", "index.sqlite"].map(|name| self.dir.join(name))
    }

    /// Besides the format, the index depends on Rust's tables for lowercase
    /// and letters.
    fn format(&self) -> String {
        format!("{INDEX_FORMAT}/{:?}/{}", char::UNICODE_VERSION, self.revision)
    }

    /// Held by whoever changes the index, across processes; released by the
    /// system if that process dies.
    fn lease(&self, timeout: Duration) -> Result<StateLock, SyncError> {
        create_private(&self.dir, None).map_err(|error| SyncError::Failed(error.to_string()))?;
        StateLock::acquire_at(&self.dir.join("build-lock.sqlite"), timeout)
            .map_err(|_| SyncError::Busy)
    }

    /// Delete the index. A search may have it open for a moment.
    fn remove_files(&self) -> std::io::Result<()> {
        for path in self.files() {
            let mut attempts = 0;
            loop {
                match fs::remove_file(&path) {
                    Ok(()) => break,
                    Err(error) if error.kind() == ErrorKind::NotFound => break,
                    Err(error) if attempts >= 30 => return Err(error),
                    Err(_) => {
                        attempts += 1;
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }
        Ok(())
    }

    /// Only with the lease held. An index that is damaged or of another
    /// format is replaced by an empty one.
    fn open_writer(&self) -> Result<Connection, SyncError> {
        match self.try_open_writer() {
            Ok(Some(conn)) => return Ok(conn),
            Err(SyncError::Database(error)) if !is_damaged(&error) => return Err(error.into()),
            Err(SyncError::Database(_)) | Ok(None) => {}
            Err(error) => return Err(error),
        }
        self.remove_files()
            .map_err(|error| SyncError::Failed(format!("无法替换旧索引：{error}")))?;
        self.try_open_writer()?
            .ok_or_else(|| SyncError::Failed("无法创建搜索索引".to_string()))
    }

    /// `None`: the file has another format.
    fn try_open_writer(&self) -> Result<Option<Connection>, SyncError> {
        let path = self.file();
        create_private(&self.dir, Some(&path))
            .map_err(|error| SyncError::Failed(error.to_string()))?;
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_secs(5))?;
        // `auto_vacuum` only takes effect on a new file. With `secure_delete`
        // freed pages are overwritten.
        conn.execute_batch(
            "PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA secure_delete = ON;
             PRAGMA journal_size_limit = 16777216;",
        )?;
        let tables: i64 =
            conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |row| row.get(0))?;
        if tables > 0 {
            return match get_meta(&conn, "format") {
                Ok(format) if format.as_deref() == Some(self.format().as_str()) => Ok(Some(conn)),
                Err(error) if is_locked(&error) => Err(error.into()),
                Ok(_) | Err(_) => Ok(None),
            };
        }
        conn.execute_batch(
            "BEGIN IMMEDIATE;
             CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
             CREATE TABLE sessions(
                 id INTEGER PRIMARY KEY,
                 key TEXT NOT NULL UNIQUE,
                 path TEXT NOT NULL,
                 modified INTEGER NOT NULL,
                 len INTEGER NOT NULL,
                 partial INTEGER NOT NULL,
                 chunks INTEGER NOT NULL,
                 text_bytes INTEGER NOT NULL,
                 prefix_len INTEGER NOT NULL,
                 prefix_hash BLOB
             );
             CREATE VIRTUAL TABLE grams USING fts5(
                 tokens, content='', contentless_delete=1, detail=none,
                 tokenize=\"ascii tokenchars '_'\"
             );",
        )?;
        set_meta(&conn, "format", &self.format())?;
        conn.execute_batch("COMMIT")?;
        Ok(Some(conn))
    }

    /// `None` when there is no index of the current format.
    fn open_reader(&self) -> rusqlite::Result<Option<Connection>> {
        let path = self.file();
        if !path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(Duration::from_millis(500))?;
        let current = get_meta(&conn, "format")?.as_deref() == Some(self.format().as_str());
        Ok(current.then_some(conn))
    }

    // ── Updating ──

    /// Bring the index in line with `files`, the newest sessions first. Each
    /// session is one transaction, so an interrupted run loses nothing.
    pub(crate) fn sync(
        &self,
        files: &[SessionFile],
        purge_now: bool,
        stop: &dyn Fn() -> bool,
    ) -> Result<SyncReport, SyncError> {
        let _lease = self.lease(Duration::ZERO)?;
        let mut conn = self.open_writer()?;
        let result = self.sync_with(&mut conn, files, purge_now, stop);
        if result.is_ok() {
            let _ = checkpoint(&conn);
        }
        drop(conn);
        if matches!(&result, Err(SyncError::Database(error)) if is_damaged(error)) {
            let _ = self.remove_files();
        }
        result
    }

    fn sync_with(
        &self,
        conn: &mut Connection,
        files: &[SessionFile],
        purge_now: bool,
        stop: &dyn Fn() -> bool,
    ) -> Result<SyncReport, SyncError> {
        let mut report = SyncReport::default();
        let rows = load_rows(conn)?;
        let mut current: HashMap<String, (&SessionFile, FileSignature)> = HashMap::new();
        for file in files {
            if let Some(signature) = FileSignature::of(&file.path) {
                current.insert(session_key(file.source, &file.path), (file, signature));
            }
        }

        // A file that exists but is not listed may belong to another process
        // with other session directories, so only missing ones are dropped.
        let gone: Vec<i64> = rows
            .iter()
            .filter(|(key, row)| {
                !current.contains_key(*key)
                    && matches!(fs::metadata(&row.path), Err(error) if error.kind() == ErrorKind::NotFound)
            })
            .map(|(_, row)| row.id)
            .collect();
        if !gone.is_empty() {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for id in gone {
                delete_chunks(&tx, id)?;
                tx.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
            }
            set_meta(&tx, "purge", "1")?;
            tx.commit()?;
        }
        let deleted = get_meta(conn, "purge")?.as_deref() == Some("1");
        let replaced = get_meta(conn, "replaced")?.as_deref() == Some("1");
        if deleted || replaced {
            let last = get_meta(conn, "purged_at")?
                .and_then(|value| value.parse().ok())
                .map_or(Duration::ZERO, Duration::from_secs);
            let interval = if deleted {
                self.purge_interval
            } else {
                REPLACED_PURGE_INTERVAL
            };
            if purge_now || unix_now().saturating_sub(last) >= interval {
                report.unfinished |= !self.purge(conn, stop)?;
            }
        }

        let mut pending: Vec<(&String, &SessionFile, FileSignature)> = current
            .iter()
            .filter(|(key, (file, signature))| {
                rows.get(*key).is_none_or(|row| {
                    row.signature != *signature || row.path != file.path.to_string_lossy()
                })
            })
            .map(|(key, (file, signature))| (key, *file, *signature))
            .collect();
        pending.sort_by(|left, right| {
            let newest_first = right.2.modified_key.cmp(&left.2.modified_key);
            newest_first.then_with(|| left.0.cmp(right.0))
        });
        let mut indexed = current.len() - pending.len();
        set_meta(conn, "total", &current.len().to_string())?;
        set_meta(conn, "indexed", &indexed.to_string())?;

        let now = unix_now().as_nanos() as u64;
        let quiet = self.quiet_period.as_nanos() as u64;
        let before = pending.len();
        pending.retain(|(_, _, signature)| {
            // A time in the future says nothing about recent writes.
            signature.modified_key > now || now - signature.modified_key >= quiet
        });
        report.unfinished |= pending.len() < before;
        let _building = (!pending.is_empty()).then(BuildingGuard::new);
        for (key, file, signature) in pending {
            while SEARCHES.load(Ordering::Relaxed) > 0 && !stop() {
                std::thread::sleep(Duration::from_millis(50));
            }
            if stop() {
                return Err(SyncError::Stopped);
            }
            let started = Instant::now();
            match self.index_session(conn, key, file, signature, rows.get(key), stop) {
                Ok(true) => {
                    indexed += 1;
                    report.stored += 1;
                    set_meta(conn, "indexed", &indexed.to_string())?;
                }
                // Changed meanwhile; the scan covers it until the next round.
                Ok(false) => report.unfinished = true,
                // Unreadable: tried again when files change, or later.
                Err(SyncError::Failed(_)) => {}
                Err(error) => return Err(error),
            }
            if self.throttle {
                std::thread::sleep((started.elapsed() / 2).min(Duration::from_secs(2)));
            }
        }
        Ok(report)
    }

    /// `false` when the file changed while it was read.
    fn index_session(
        &self,
        conn: &mut Connection,
        key: &str,
        file: &SessionFile,
        signature: FileSignature,
        previous: Option<&Row>,
        stop: &dyn Fn() -> bool,
    ) -> Result<bool, SyncError> {
        let path = file.path.to_string_lossy();
        if let Some(row) = previous {
            // Over the limit already and still growing: the scan reads it
            // anyway, so there is nothing to gain from reading it here.
            let still_over = row.partial
                && row.text_bytes > self.session_limit / 2
                && row.path == path
                && signature.len >= row.signature.len;
            if still_over {
                conn.execute(
                    "UPDATE sessions SET modified = ?1, len = ?2 WHERE id = ?3",
                    params![signature.modified_key as i64, signature.len as i64, row.id],
                )?;
                return Ok(true);
            }
        }
        let extendable = previous.filter(|row| !row.partial && row.chunks < MAX_FRAGMENTED_CHUNKS);
        let extract = extract(file.source, &file.path, extendable, self.session_limit, stop)?;
        if FileSignature::of(&file.path) != Some(signature) {
            return Ok(false);
        }

        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let first_chunk = match previous {
            Some(row) if extract.append => row.chunks,
            Some(row) => {
                delete_chunks(&tx, row.id)?;
                set_meta(&tx, "replaced", "1")?;
                0
            }
            None => 0,
        };
        let (prefix_len, prefix_hash) = extract.prefix.unzip();
        let id: i64 = tx.query_row(
            "INSERT INTO sessions(key, path, modified, len, partial, chunks, text_bytes, prefix_len, prefix_hash)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(key) DO UPDATE SET
                 path = excluded.path, modified = excluded.modified, len = excluded.len,
                 partial = excluded.partial, chunks = excluded.chunks,
                 text_bytes = excluded.text_bytes, prefix_len = excluded.prefix_len,
                 prefix_hash = excluded.prefix_hash
             RETURNING id",
            params![
                key,
                &*path,
                signature.modified_key as i64,
                signature.len as i64,
                extract.partial,
                first_chunk + extract.chunks.len() as i64,
                extract.text_bytes as i64,
                prefix_len.unwrap_or(0) as i64,
                prefix_hash,
            ],
            |row| row.get(0),
        )?;
        {
            let mut insert = tx.prepare_cached("INSERT INTO grams(rowid, tokens) VALUES(?1, ?2)")?;
            for (chunk, tokens) in (first_chunk..).zip(&extract.chunks) {
                insert.execute(params![(id << CHUNK_BITS) | chunk, tokens])?;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// Remove every trace of deleted sessions from the file. FTS5 only marks
    /// rows as deleted; merging everything into one segment drops their
    /// fragments, and the pages freed by that are overwritten and released.
    /// `false` when a reader still holds on to the log.
    fn purge(&self, conn: &Connection, stop: &dyn Fn() -> bool) -> Result<bool, SyncError> {
        // Negative starts a merge of all segments, positive continues it;
        // it is complete when a step no longer changes anything.
        let mut pages = -MERGE_PAGES;
        loop {
            if stop() {
                return Err(SyncError::Stopped);
            }
            let before = conn.total_changes();
            conn.execute("INSERT INTO grams(grams, rank) VALUES('merge', ?1)", [pages])?;
            if pages > 0 && conn.total_changes() - before < 2 {
                break;
            }
            pages = MERGE_PAGES;
        }
        let mut free = i64::MAX;
        loop {
            let now: i64 = conn.query_row("PRAGMA freelist_count", [], |row| row.get(0))?;
            if now == 0 || now >= free {
                break;
            }
            if stop() {
                return Err(SyncError::Stopped);
            }
            free = now;
            drain(conn, "PRAGMA incremental_vacuum(2000)")?;
        }
        let purged = checkpoint(conn)?;
        if purged {
            set_meta(conn, "purge", "0")?;
            set_meta(conn, "replaced", "0")?;
            set_meta(conn, "purged_at", &unix_now().as_secs().to_string())?;
        }
        Ok(purged)
    }

    // ── Searching ──

    /// Which sessions contain every term. A term is given in all the
    /// spellings it can be found by. `None` when the index cannot narrow the
    /// search.
    pub(crate) fn lookup(&self, terms: &[Vec<String>]) -> rusqlite::Result<Option<Lookup>> {
        let expressions: Vec<Option<Vec<String>>> = terms
            .iter()
            .map(|spellings| spellings.iter().map(|text| match_expression(text)).collect())
            .collect();
        if expressions.iter().all(Option::is_none) {
            return Ok(None);
        }
        let Some(conn) = self.open_reader()? else {
            return Ok(None);
        };
        // One snapshot for the session list and all terms.
        let tx = conn.unchecked_transaction()?;
        let rows = load_rows(&tx)?;
        let mut hits: Option<HashSet<i64>> = None;
        for spellings in expressions.iter().flatten() {
            // Terms may be in different blocks of a message, so they are
            // looked up one by one and combined per session.
            let mut found: HashSet<i64> = HashSet::new();
            for expression in spellings.iter().collect::<HashSet<_>>() {
                let mut statement = tx.prepare_cached(
                    "SELECT DISTINCT rowid >> ?1 FROM grams WHERE grams MATCH ?2",
                )?;
                let sessions =
                    statement.query_map(params![CHUNK_BITS, expression], |row| row.get::<_, i64>(0))?;
                for session in sessions {
                    found.insert(session?);
                }
            }
            hits = Some(match hits {
                Some(hits) => hits.intersection(&found).copied().collect(),
                None => found,
            });
        }
        Ok(Some(Lookup {
            rows,
            hits: hits.unwrap_or_default(),
            all_terms: expressions.iter().all(Option::is_some),
        }))
    }
}

/// What the index knows about a session for one query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// No message can match; the transcript need not be opened.
    Skip,
    /// Very likely a match: parse the messages right away.
    Parse,
    /// Unknown: read the transcript as without an index.
    Scan,
}

pub(crate) struct Lookup {
    rows: HashMap<String, Row>,
    hits: HashSet<i64>,
    /// Every term was looked up, not just some of them.
    all_terms: bool,
}

impl Lookup {
    /// `signature` is the state of the file the search is about to read.
    pub(crate) fn verdict(
        &self,
        source: Source,
        path: &Path,
        signature: Option<FileSignature>,
    ) -> Verdict {
        let Some(row) = self.rows.get(&session_key(source, path)) else {
            return Verdict::Scan;
        };
        if signature != Some(row.signature) || row.path != path.to_string_lossy() {
            return Verdict::Scan;
        }
        match (self.hits.contains(&row.id), row.partial) {
            (true, _) if self.all_terms => Verdict::Parse,
            (false, false) => Verdict::Skip,
            _ => Verdict::Scan,
        }
    }
}

/// Look the terms of a search up. `None` (index off, missing, damaged,
/// locked, or of no use for this query) means every session is scanned.
pub(crate) fn lookup(terms: &[Vec<String>]) -> Option<Lookup> {
    let dir = index_dir()?;
    let settings = read_settings(&dir);
    if !settings.active() {
        return None;
    }
    match Index::new(dir, settings.revision).lookup(terms) {
        Ok(lookup) => lookup,
        Err(error) => {
            eprintln!("[search-index] scanning instead: {error}");
            if is_damaged(&error) {
                // The builder opens the file, finds the same and replaces it.
                signal(|signal| signal.now = true);
            }
            None
        }
    }
}

// ── Settings and status ──

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Settings {
    enabled: bool,
    /// Cleared by the user: nothing is built until a rebuild.
    paused: bool,
    /// Counts the changes of these settings, so a running build notices one
    /// made by another process and an older index is not used again.
    revision: u64,
}

impl Settings {
    fn active(self) -> bool {
        self.enabled && !self.paused
    }
}

/// `None` in unit tests: they must not touch the user's index.
fn index_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    crate::app_dir::get_app_dir().map(|dir| dir.join("search-index"))
}

fn settings_path(dir: &Path) -> PathBuf {
    dir.join("settings.json")
}

fn read_settings(dir: &Path) -> Settings {
    stored_settings(dir).unwrap_or_default()
}

/// The settings, off when never set; an error when they cannot be read.
fn stored_settings(dir: &Path) -> Result<Settings, String> {
    persistence::read_json(&settings_path(dir))
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchIndexStatus {
    pub enabled: bool,
    /// The index was cleared and is not built again until a rebuild.
    pub paused: bool,
    pub building: bool,
    pub indexed_sessions: u64,
    pub total_sessions: u64,
    /// Indexed sessions with more text than the index holds; searches still
    /// read these files.
    pub partial_sessions: u64,
    pub size_bytes: u64,
    pub last_error: Option<String>,
}

pub fn status() -> SearchIndexStatus {
    let Some(dir) = index_dir() else {
        return SearchIndexStatus::default();
    };
    let settings = read_settings(&dir);
    let index = Index::new(dir, settings.revision);
    let size_bytes = index
        .files()
        .iter()
        .filter_map(|path| fs::metadata(path).ok())
        .map(|metadata| metadata.len())
        .sum();
    let counts = index.open_reader().ok().flatten().and_then(|conn| index_counts(&conn).ok());
    let started = counts.is_some_and(|(_, total, _)| total.is_some());
    let (indexed, total, partial) = counts.unwrap_or_default();
    SearchIndexStatus {
        enabled: settings.enabled,
        paused: settings.paused,
        building: settings.active()
            && (!started
                || BUILDING.load(Ordering::Relaxed)
                || BUILDING_ELSEWHERE.load(Ordering::Relaxed)),
        indexed_sessions: indexed,
        total_sessions: total.unwrap_or(0),
        partial_sessions: partial,
        size_bytes,
        last_error: LAST_ERROR.lock().clone(),
    }
}

/// `(indexed, total, partial)` sessions; the total is unknown until the
/// first run has listed them.
fn index_counts(conn: &Connection) -> rusqlite::Result<(u64, Option<u64>, u64)> {
    let number = |key: &str| -> rusqlite::Result<Option<u64>> {
        Ok(get_meta(conn, key)?.and_then(|value| value.parse().ok()))
    };
    let partial: i64 =
        conn.query_row("SELECT COUNT(*) FROM sessions WHERE partial <> 0", [], |row| row.get(0))?;
    Ok((number("indexed")?.unwrap_or(0), number("total")?, partial as u64))
}

/// Change the stored settings, starting from `current`.
fn change_settings(
    current: impl FnOnce(&Path) -> Result<Settings, String>,
    change: impl FnOnce(&mut Settings),
) -> Result<(PathBuf, Settings), String> {
    let dir = index_dir().ok_or("无法确定本地数据目录")?;
    let path = settings_path(&dir);
    let lock = StateLock::acquire()?;
    let mut settings = current(&dir)?;
    change(&mut settings);
    settings.revision += 1;
    lock.write_json(&path, &settings)?;
    drop(lock);
    *LAST_ERROR.lock() = None;
    signal(|signal| signal.now = true);
    Ok((dir, settings))
}

/// Delete the index files after the settings no longer allow one. The
/// builder (of any process) sees the change and lets go of them soon; if a
/// file stays in use, the builder deletes it later.
fn discard(dir: PathBuf, settings: Settings) {
    let index = Index::new(dir, settings.revision);
    let removed = index
        .lease(Duration::from_secs(10))
        .map_err(|error| error.to_string())
        .and_then(|_lease| index.remove_files().map_err(|error| error.to_string()));
    if let Err(error) = removed {
        *LAST_ERROR.lock() = Some(format!("索引文件正在使用，稍后会自动删除：{error}"));
    }
}

/// Turning the index off deletes it. Damaged settings are replaced, so this
/// also gets the index working again.
pub fn set_enabled(enabled: bool) -> Result<SearchIndexStatus, String> {
    let (dir, settings) = change_settings(|dir| Ok(read_settings(dir)), |settings| {
        settings.enabled = enabled;
        settings.paused = false;
    })?;
    if !enabled {
        discard(dir, settings);
    }
    Ok(status())
}

/// Start over with an empty index.
pub fn rebuild() -> Result<SearchIndexStatus, String> {
    let dir = index_dir().ok_or("无法确定本地数据目录")?;
    if !stored_settings(&dir)?.enabled {
        return Err("请先开启搜索索引".to_string());
    }
    change_settings(stored_settings, |settings| settings.paused = false)?;
    Ok(status())
}

/// Delete the index but leave the option on; searches scan the files until
/// the user rebuilds it.
pub fn clear() -> Result<SearchIndexStatus, String> {
    let (dir, settings) =
        change_settings(stored_settings, |settings| settings.paused = settings.enabled)?;
    discard(dir, settings);
    Ok(status())
}

// ── Background builder ──

static BUILDING: AtomicBool = AtomicBool::new(false);
/// Another process held the lease when this one last tried.
static BUILDING_ELSEWHERE: AtomicBool = AtomicBool::new(false);
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);
/// Searches running in this process; the builder waits for them.
static SEARCHES: AtomicUsize = AtomicUsize::new(0);

struct BuildingGuard;

impl BuildingGuard {
    fn new() -> Self {
        BUILDING.store(true, Ordering::Relaxed);
        Self
    }
}

impl Drop for BuildingGuard {
    fn drop(&mut self) {
        BUILDING.store(false, Ordering::Relaxed);
    }
}

pub(crate) struct SearchGuard;

/// Keep the builder out of the way while the returned guard lives.
pub(crate) fn search_started() -> SearchGuard {
    SEARCHES.fetch_add(1, Ordering::Relaxed);
    SearchGuard
}

impl Drop for SearchGuard {
    fn drop(&mut self) {
        SEARCHES.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Signal {
    /// Session files changed; look at them once they have settled.
    changed: bool,
    now: bool,
    purge: bool,
}

static SIGNAL: Mutex<Signal> = Mutex::new(Signal {
    changed: false,
    now: false,
    purge: false,
});
static SIGNALLED: Condvar = Condvar::new();

fn signal(change: impl FnOnce(&mut Signal)) {
    change(&mut SIGNAL.lock());
    SIGNALLED.notify_all();
}

/// Session files changed on disk (from the file watchers).
pub(crate) fn sessions_changed() {
    signal(|signal| signal.changed = true);
}

/// Sessions were deleted for good: wipe them from the index soon. If the app
/// exits before that, the next start does it.
pub(crate) fn purge_soon() {
    signal(|signal| {
        signal.now = true;
        signal.purge = true;
    });
}

/// Wait up to `timeout`, less when signalled. Returns whether deleted
/// sessions must be wiped now.
fn wait_for_work(timeout: Duration) -> bool {
    let mut deadline = Instant::now() + timeout;
    let mut signal = SIGNAL.lock();
    while !signal.now {
        if std::mem::take(&mut signal.changed) {
            deadline = deadline.min(Instant::now() + AFTER_CHANGE);
        }
        if SIGNALLED.wait_until(&mut signal, deadline).timed_out() {
            break;
        }
    }
    let purge = signal.purge;
    *signal = Signal::default();
    purge
}

/// Start the builder of this process. It idles while the index is off. Call
/// once at startup.
pub fn start() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    let Some(dir) = index_dir() else { return };
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("search-index".to_string())
        .spawn(move || {
            // Let the first lists load undisturbed.
            let mut wait = STARTUP_DELAY;
            loop {
                let purge = wait_for_work(wait);
                wait = run_once(&dir, purge);
            }
        });
    if let Err(error) = spawned {
        eprintln!("[search-index] not started: {error}");
    }
}

/// One round of the builder; returns when to look again.
fn run_once(dir: &Path, purge: bool) -> Duration {
    // Unreadable settings are not "turned off": that would delete the index.
    let Ok(settings) = stored_settings(dir) else {
        if purge {
            SIGNAL.lock().purge = true;
        }
        return RETRY_INTERVAL;
    };
    let index = Index::new(dir.to_path_buf(), settings.revision);
    if !settings.active() {
        BUILDING_ELSEWHERE.store(false, Ordering::Relaxed);
        if index.files().iter().any(|path| path.exists()) {
            let removed = index
                .lease(Duration::ZERO)
                .is_ok_and(|_lease| index.remove_files().is_ok());
            if !removed {
                return RETRY_INTERVAL;
            }
            *LAST_ERROR.lock() = None;
        }
        return IDLE_INTERVAL;
    }

    // Any change of the settings, by any process, ends this round. So does a
    // permanent deletion: the next round wipes it before it goes on building.
    let next_check = Cell::new(Instant::now());
    let stopped = Cell::new(false);
    let stop = || {
        if !stopped.get() && Instant::now() >= next_check.get() {
            let purge_requested = SIGNAL.lock().purge;
            stopped.set(purge_requested || read_settings(dir).revision != settings.revision);
            next_check.set(Instant::now() + Duration::from_millis(300));
        }
        stopped.get()
    };
    let files: Vec<SessionFile> = Source::ALL
        .into_iter()
        .flat_map(|source| {
            session_files(source)
                .into_iter()
                .map(move |path| SessionFile { source, path })
        })
        .collect();
    let result = index.sync(&files, purge, &stop);
    BUILDING_ELSEWHERE.store(matches!(result, Err(SyncError::Busy)), Ordering::Relaxed);
    let (error, wait) = match result {
        Ok(report) if report.unfinished => (None, AFTER_CHANGE),
        Ok(_) => (None, IDLE_INTERVAL),
        Err(SyncError::Stopped) => (None, Duration::ZERO),
        Err(SyncError::Busy) => {
            // The other process does not know about this deletion.
            if purge {
                SIGNAL.lock().purge = true;
            }
            (None, AFTER_CHANGE)
        }
        Err(error) => {
            eprintln!("[search-index] {error}");
            (Some(error.to_string()), RETRY_INTERVAL)
        }
    };
    *LAST_ERROR.lock() = error;
    wait
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) struct TestIndex {
        pub index: Index,
        pub root: PathBuf,
    }

    impl TestIndex {
        pub(crate) fn new() -> Self {
            let root = std::env::temp_dir().join(format!("asv-index-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&root).unwrap();
            let index = Index {
                quiet_period: Duration::ZERO,
                purge_interval: Duration::ZERO,
                throttle: false,
                ..Index::new(root.join("search-index"), 1)
            };
            Self { index, root }
        }

        pub(crate) fn set_session_limit(&mut self, limit: u64) {
            self.index.session_limit = limit;
        }

        pub(crate) fn sync(&self, source: Source, paths: &[&Path]) -> SyncReport {
            let files: Vec<SessionFile> = paths
                .iter()
                .map(|path| SessionFile { source, path: path.to_path_buf() })
                .collect();
            self.index.sync(&files, false, &|| false).unwrap()
        }

        pub(crate) fn lookup(&self, terms: &[&str]) -> Option<Lookup> {
            let terms: Vec<Vec<String>> = terms.iter().map(|term| vec![term.to_string()]).collect();
            self.index.lookup(&terms).unwrap()
        }

        fn verdict(&self, source: Source, path: &Path, term: &str) -> Verdict {
            match self.lookup(&[term]) {
                Some(lookup) => lookup.verdict(source, path, FileSignature::of(path)),
                None => Verdict::Scan,
            }
        }

        fn claude(&self, path: &Path, term: &str) -> Verdict {
            self.verdict(Source::Claude, path, term)
        }

        fn write(&self, name: &str, texts: &[&str]) -> PathBuf {
            let path = self.root.join(name);
            fs::write(&path, claude_lines(texts)).unwrap();
            path
        }

        /// The index file with its log, as it lies on disk.
        fn bytes(&self) -> Vec<u8> {
            self.index
                .files()
                .iter()
                .filter_map(|path| fs::read(path).ok())
                .flatten()
                .collect()
        }

        fn chunks(&self) -> i64 {
            let conn = self.index.open_reader().unwrap().unwrap();
            conn.query_row("SELECT SUM(chunks) FROM sessions", [], |row| row.get(0)).unwrap()
        }
    }

    impl Drop for TestIndex {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn claude_lines(texts: &[&str]) -> String {
        texts
            .iter()
            .map(|text| {
                let row = json!({"type":"user","uuid":"u","message":{"role":"user","content":text}});
                format!("{row}\n")
            })
            .collect()
    }

    fn append(path: &Path, content: &str) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(content.as_bytes()).unwrap();
    }

    fn contains(bytes: &[u8], text: &str) -> bool {
        bytes.windows(text.len()).any(|window| window == text.as_bytes())
    }

    #[test]
    fn short_and_chinese_terms_have_fragments() {
        let part = |term: &str| match_expression(term).unwrap_or_default();
        assert_eq!(part("会话"), "\"会话\"");
        assert_eq!(part("压缩会话"), "\"压缩\" AND \"缩会\" AND \"会话\"");
        assert_eq!(part("会"), "\"会\" *");
        assert_eq!(part("id"), "\"id\" *");
        assert_eq!(part("id="), "\"id\"");
        assert_eq!(part("search"), "\"sear\" AND \"earc\" AND \"arch\"");
        assert_eq!(part("a会 b"), "\"会\"");
        for unusable in ["a", "=", "->", "\"", "a.b"] {
            assert!(match_expression(unusable).is_none(), "{unusable}");
        }
        assert_eq!(index_tokens("abcde 会"), "abcd bcde cde de 会");
    }

    #[test]
    fn every_phrase_of_a_long_text_is_found() {
        let test = TestIndex::new();
        let long: String = (0..12_000).map(|n| format!("w{n} 第{n}行 ")).collect();
        let path = test.write("long.jsonl", &[&long]);
        test.sync(Source::Claude, &[&path]);
        assert!(test.chunks() > 3);
        let characters: Vec<char> = long.chars().collect();
        for start in (0..characters.len() - 400).step_by(997) {
            for length in [3, 40, 256, 400] {
                let phrase: String = characters[start..start + length].iter().collect();
                assert_eq!(test.claude(&path, &phrase), Verdict::Parse, "{phrase}");
            }
        }
        assert_eq!(test.claude(&path, "第1行 absent"), Verdict::Skip);
    }

    #[test]
    fn unindexed_changed_and_unclear_cases_are_scanned() {
        let test = TestIndex::new();
        let known = test.write("known.jsonl", &["alpha 会话"]);
        let unknown = test.write("unknown.jsonl", &["alpha"]);
        assert_eq!(test.claude(&known, "alpha"), Verdict::Scan, "no index yet");
        test.sync(Source::Claude, &[&known]);
        assert_eq!(test.claude(&known, "alpha"), Verdict::Parse);
        assert_eq!(test.claude(&known, "索引"), Verdict::Skip);
        assert_eq!(test.claude(&unknown, "索引"), Verdict::Scan);
        assert_eq!(test.claude(&known, "="), Verdict::Scan);
        // One of two terms can be looked up: it may rule out, not confirm.
        let some = test.lookup(&["alpha", "="]).unwrap();
        let signature = FileSignature::of(&known);
        assert_eq!(some.verdict(Source::Claude, &known, signature), Verdict::Scan);
        let none = test.lookup(&["absent", "="]).unwrap();
        assert_eq!(none.verdict(Source::Claude, &known, signature), Verdict::Skip);
        append(&known, &claude_lines(&["索引"]));
        assert_eq!(test.claude(&known, "索引"), Verdict::Scan);
    }

    #[test]
    fn appended_lines_are_added_without_reading_the_rest_again() {
        let test = TestIndex::new();
        let path = test.write("a.jsonl", &["first alpha"]);
        test.sync(Source::Claude, &[&path]);
        assert_eq!(test.chunks(), 1);
        // The last line is written in two steps.
        let line = claude_lines(&["second bravo"]);
        let (head, tail) = line.split_at(line.len() - 5);
        append(&path, head);
        test.sync(Source::Claude, &[&path]);
        assert_eq!(test.claude(&path, "bravo"), Verdict::Skip);
        append(&path, tail);
        assert_eq!(test.claude(&path, "bravo"), Verdict::Scan);
        assert_eq!(test.sync(Source::Claude, &[&path]).stored, 1);
        assert_eq!(test.chunks(), 2, "the first line was not indexed again");
        assert_eq!(test.claude(&path, "bravo"), Verdict::Parse);
        assert_eq!(test.claude(&path, "alpha"), Verdict::Parse);
        assert_eq!(test.sync(Source::Claude, &[&path]).stored, 0);
    }

    #[test]
    fn truncated_and_rewritten_files_are_indexed_anew() {
        let test = TestIndex::new();
        let path = test.write("a.jsonl", &["alpha", "bravo", "charlie"]);
        test.sync(Source::Claude, &[&path]);
        test.write("a.jsonl", &["alpha"]);
        test.sync(Source::Claude, &[&path]);
        assert_eq!(test.claude(&path, "alpha"), Verdict::Parse);
        assert_eq!(test.claude(&path, "charlie"), Verdict::Skip);
        // Longer than before, but the beginning is different.
        test.write("a.jsonl", &["delta", "echo", "foxtrot"]);
        test.sync(Source::Claude, &[&path]);
        assert_eq!(test.claude(&path, "alpha"), Verdict::Skip);
        assert_eq!(test.claude(&path, "delta"), Verdict::Parse);
        // Same length, other content.
        let before = FileSignature::of(&path).unwrap();
        test.write("a.jsonl", &["delta", "gulf", "foxtrot"]);
        filetime::set_file_mtime(&path, filetime::FileTime::from_unix_time(1_700_000_000, 0)).unwrap();
        assert_eq!(before.len, FileSignature::of(&path).unwrap().len);
        test.sync(Source::Claude, &[&path]);
        assert_eq!(test.claude(&path, "gulf"), Verdict::Parse);
        assert_eq!(test.claude(&path, "echo"), Verdict::Skip);
    }

    #[test]
    fn deleted_sessions_leave_nothing_behind_and_come_back_when_restored() {
        let test = TestIndex::new();
        let secret = test.write("secret.jsonl", &["绝密 zqxjzqxj"]);
        let other = test.write("other.jsonl", &["ordinary"]);
        test.sync(Source::Claude, &[&secret, &other]);
        assert!(contains(&test.bytes(), "绝密") && contains(&test.bytes(), "zqxj"));

        let recycled = test.root.join("recycled");
        fs::rename(&secret, &recycled).unwrap();
        assert!(!test.sync(Source::Claude, &[&other]).unfinished);
        assert!(!contains(&test.bytes(), "绝密") && !contains(&test.bytes(), "zqxj"));
        assert!(!contains(&test.bytes(), "secret.jsonl"));
        assert_eq!(test.claude(&other, "ordinary"), Verdict::Parse);

        fs::rename(&recycled, &secret).unwrap();
        assert_eq!(test.claude(&secret, "绝密"), Verdict::Scan);
        test.sync(Source::Claude, &[&secret, &other]);
        assert_eq!(test.claude(&secret, "绝密"), Verdict::Parse);
    }

    #[test]
    fn files_of_another_process_are_kept() {
        let test = TestIndex::new();
        let mine = test.write("mine.jsonl", &["alpha"]);
        let theirs = test.write("theirs.jsonl", &["bravo"]);
        test.sync(Source::Claude, &[&theirs]);
        test.sync(Source::Claude, &[&mine]);
        assert_eq!(test.claude(&theirs, "bravo"), Verdict::Parse);
    }

    #[test]
    fn a_large_session_is_partial_and_always_scanned() {
        let mut test = TestIndex::new();
        test.index.session_limit = 100;
        let path = test.write("big.jsonl", &["alpha", &"x".repeat(95), "omega"]);
        test.sync(Source::Claude, &[&path]);
        assert_eq!(test.claude(&path, "alpha"), Verdict::Parse);
        assert_eq!(test.claude(&path, "omega"), Verdict::Scan);
        assert_eq!(test.claude(&path, "absent"), Verdict::Scan);
        let conn = test.index.open_reader().unwrap().unwrap();
        assert_eq!(index_counts(&conn).unwrap(), (1, Some(1), 1));
        drop(conn);
        // Small enough again: indexed completely.
        test.write("big.jsonl", &["alpha"]);
        test.sync(Source::Claude, &[&path]);
        assert_eq!(test.claude(&path, "omega"), Verdict::Skip);
    }

    /// A zstd frame holding `payload` (256..64 KB) in one uncompressed block.
    fn zstd_frame(payload: &[u8]) -> Vec<u8> {
        assert!((256..65_000).contains(&payload.len()));
        let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x60];
        frame.extend_from_slice(&((payload.len() - 256) as u16).to_le_bytes());
        frame.extend_from_slice(&(((payload.len() as u32) << 3) | 1).to_le_bytes()[..3]);
        frame.extend_from_slice(payload);
        frame
    }

    #[test]
    fn compressing_or_archiving_a_codex_session_keeps_its_rows() {
        let test = TestIndex::new();
        let row = |kind: &str, field: &str, text: &str| {
            json!({"type":"response_item","payload":{"type":kind,"call_id":"c",field:text}}).to_string()
        };
        let message = json!({"type":"response_item","payload":{"type":"message","role":"user",
            "content":[{"type":"input_text","text":"检查压缩会话"}]}});
        let lines = format!(
            "{message}\n{}\n{}\n{}\n",
            row("function_call_output", "output", &format!("tool says needle {}", "-".repeat(300))),
            row("function_call", "arguments", "{\"cmd\":\"cat C:\\\\logs\\\\today.txt\"}"),
            json!({"type":"event_msg","payload":{"type":"agent_message","message":"not shown"}}),
        );
        let name = "rollout-2026-01-02T03-04-05-0123.jsonl";
        let plain = test.root.join(name);
        fs::write(&plain, &lines).unwrap();
        test.sync(Source::Codex, &[&plain]);
        let verdict = |path: &Path, term: &str| test.verdict(Source::Codex, path, term);
        assert_eq!(verdict(&plain, "压缩"), Verdict::Parse);
        assert_eq!(verdict(&plain, "needle"), Verdict::Parse);
        assert_eq!(verdict(&plain, "today.txt"), Verdict::Parse);
        assert_eq!(verdict(&plain, "shown"), Verdict::Skip);

        let compressed = test.root.join(format!("{name}.zst"));
        fs::write(&compressed, zstd_frame(lines.as_bytes())).unwrap();
        fs::remove_file(&plain).unwrap();
        assert_eq!(verdict(&compressed, "needle"), Verdict::Scan);
        test.sync(Source::Codex, &[&compressed]);
        assert_eq!(test.chunks(), 1, "no text was added");
        assert_eq!(verdict(&compressed, "needle"), Verdict::Parse);
        assert_eq!(verdict(&compressed, "absent"), Verdict::Skip);

        let archive = test.root.join("archived_sessions");
        fs::create_dir(&archive).unwrap();
        let archived = archive.join(format!("{name}.zst"));
        fs::rename(&compressed, &archived).unwrap();
        assert_eq!(verdict(&archived, "needle"), Verdict::Scan);
        test.sync(Source::Codex, &[&archived]);
        assert_eq!(test.chunks(), 1);
        assert_eq!(verdict(&archived, "needle"), Verdict::Parse);
    }

    #[test]
    fn a_damaged_archive_is_never_ruled_out() {
        let test = TestIndex::new();
        let path = test.root.join("rollout-2026-01-02T03-04-05-9.jsonl.zst");
        let mut frame = zstd_frame("{\"type\":\"event_msg\"}\n".repeat(40).as_bytes());
        frame.truncate(frame.len() / 2);
        fs::write(&path, frame).unwrap();
        test.sync(Source::Codex, &[&path]);
        assert_eq!(test.verdict(Source::Codex, &path, "anything"), Verdict::Scan);
    }

    #[test]
    fn other_formats_and_damaged_files_are_rebuilt() {
        let mut test = TestIndex::new();
        let path = test.write("a.jsonl", &["alpha"]);
        test.sync(Source::Claude, &[&path]);

        // A rebuild request or a new version.
        test.index.revision += 1;
        assert_eq!(test.claude(&path, "absent"), Verdict::Scan);
        assert_eq!(test.sync(Source::Claude, &[&path]).stored, 1);
        assert_eq!(test.claude(&path, "absent"), Verdict::Skip);

        // Not a database at all.
        test.index.remove_files().unwrap();
        fs::write(test.index.file(), "garbage ".repeat(2_000)).unwrap();
        assert!(test.index.lookup(&[vec!["alpha".to_string()]]).is_err());
        assert_eq!(test.sync(Source::Claude, &[&path]).stored, 1);
        assert_eq!(test.claude(&path, "alpha"), Verdict::Parse);

        // Some other database.
        test.index.remove_files().unwrap();
        let conn = Connection::open(test.index.file()).unwrap();
        conn.execute_batch("CREATE TABLE other(x)").unwrap();
        drop(conn);
        assert_eq!(test.sync(Source::Claude, &[&path]).stored, 1);
        assert_eq!(test.claude(&path, "alpha"), Verdict::Parse);
    }

    #[test]
    fn readers_work_beside_a_writer_and_a_second_writer_steps_back() {
        let test = TestIndex::new();
        let path = test.write("a.jsonl", &["alpha"]);
        test.sync(Source::Claude, &[&path]);
        let lease = test.index.lease(Duration::ZERO).unwrap();
        let writer = test.index.open_writer().unwrap();
        writer.execute_batch("BEGIN IMMEDIATE; DELETE FROM sessions").unwrap();
        // Uncommitted changes of another process are invisible, not an error.
        assert_eq!(test.claude(&path, "alpha"), Verdict::Parse);
        assert_eq!(test.claude(&path, "absent"), Verdict::Skip);
        let files = [SessionFile { source: Source::Claude, path: path.clone() }];
        let second = test.index.sync(&files, false, &|| false);
        assert!(matches!(second, Err(SyncError::Busy)));
        writer.execute_batch("ROLLBACK").unwrap();
        drop(writer);
        drop(lease);
        assert_eq!(test.sync(Source::Claude, &[&path]).stored, 0);
    }

    #[test]
    fn a_stopped_build_continues_with_the_newest_first() {
        let test = TestIndex::new();
        let paths: Vec<PathBuf> = (0..5)
            .map(|n| {
                let path = test.write(&format!("{n}.jsonl"), &["alpha"]);
                let time = filetime::FileTime::from_unix_time(1_700_000_000 + n, 0);
                filetime::set_file_mtime(&path, time).unwrap();
                path
            })
            .collect();
        let files: Vec<SessionFile> = paths
            .iter()
            .map(|path| SessionFile { source: Source::Claude, path: path.clone() })
            .collect();
        // Stops once two sessions are stored.
        let stop = || -> bool {
            let conn = test.index.open_reader().unwrap().unwrap();
            conn.query_row("SELECT COUNT(*) >= 2 FROM sessions", [], |row| row.get::<_, bool>(0))
                .unwrap()
        };
        assert!(matches!(test.index.sync(&files, false, &stop), Err(SyncError::Stopped)));
        let indexed: Vec<bool> = paths
            .iter()
            .map(|path| test.claude(path, "alpha") == Verdict::Parse)
            .collect();
        assert_eq!(indexed, [false, false, false, true, true]);
        assert_eq!(test.index.sync(&files, false, &|| false).unwrap().stored, 3);
    }

    #[test]
    fn a_session_being_written_waits_until_it_rests() {
        let mut test = TestIndex::new();
        test.index.quiet_period = Duration::from_secs(3600);
        let path = test.write("a.jsonl", &["alpha"]);
        let report = test.sync(Source::Claude, &[&path]);
        assert!(report.unfinished && report.stored == 0);
        assert_eq!(test.claude(&path, "absent"), Verdict::Scan);
        filetime::set_file_mtime(&path, filetime::FileTime::from_unix_time(1_700_000_000, 0)).unwrap();
        assert_eq!(test.sync(Source::Claude, &[&path]).stored, 1);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_index() {
        use std::os::unix::fs::PermissionsExt;
        let test = TestIndex::new();
        let path = test.write("a.jsonl", &["alpha"]);
        test.sync(Source::Claude, &[&path]);
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&test.index.dir), 0o700);
        assert_eq!(mode(&test.index.file()), 0o600);
    }

    /// Generated sessions only. Run with
    /// `cargo test -p session-core --release index_performance -- --ignored --nocapture`.
    #[test]
    #[ignore = "takes a while; prints size and speed"]
    fn index_performance() {
        let test = TestIndex::new();
        let syllables = [
            "ba", "co", "di", "fu", "ge", "hi", "jo", "ka", "lu", "me", "ni", "po", "qu", "ra", "se", "ti",
        ];
        let mut state = 42u64;
        let mut random = move |below: u64| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % below
        };
        let mut text_bytes = 0usize;
        let paths: Vec<PathBuf> = (0..300)
            .map(|session| {
                let texts: Vec<String> = (0..100)
                    .map(|_| {
                        let mut text = String::new();
                        while text.len() < 6_000 {
                            if random(4) == 0 {
                                for _ in 0..1 + random(6) {
                                    text.push(char::from_u32(0x4E00 + random(3_000) as u32).unwrap());
                                }
                            } else {
                                for _ in 0..1 + random(3) {
                                    text.push_str(syllables[random(16) as usize]);
                                }
                            }
                            text.push(' ');
                        }
                        text
                    })
                    .collect();
                text_bytes += texts.iter().map(String::len).sum::<usize>();
                let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
                test.write(&format!("{session}.jsonl"), &texts)
            })
            .collect();
        let borrowed: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
        let started = Instant::now();
        test.sync(Source::Claude, &borrowed);
        let size: u64 = test.index.files().iter().filter_map(|path| fs::metadata(path).ok()).map(|m| m.len()).sum();
        println!(
            "{} MB of text indexed in {:?}, index {} MB",
            text_bytes / 1_000_000,
            started.elapsed(),
            size / 1_000_000
        );
        for term in ["会话", "会", "bacodi", "fu", "absent"] {
            let started = Instant::now();
            let lookup = test.lookup(&[term]).unwrap();
            println!("{term}: {} sessions in {:?}", lookup.hits.len(), started.elapsed());
        }
        let started = Instant::now();
        test.index.purge(&test.index.open_writer().unwrap(), &|| false).unwrap();
        println!("wipe after a deletion: {:?}", started.elapsed());
    }
}
