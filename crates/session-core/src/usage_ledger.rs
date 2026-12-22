//! A lasting record of token usage, so that history does not shrink when a
//! CLI cleans up its transcripts or the user deletes a session.
//!
//! The transcripts stay authoritative: while a file exists, statistics come
//! from parsing it, exactly as without the ledger. The ledger only adds the
//! usage of files that are gone. It is written per *usage file* and always
//! replaced as a whole, so a changed file or a changed parser never leaves old
//! rows next to new ones.
//!
//! A file is recognised by its `identity`, which does not depend on where it
//! lives (moved project, archived, compressed, imported, restored). Requests
//! that forks copy between files also carry a `request_id` valid across files;
//! the sources use it to skip a recorded request that a live file still has.
//!
//! Only counters and metadata are stored, never message content. Costs are
//! not stored either (except those a tool reported itself): they follow the
//! current price table.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rusqlite::{params, Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::models::pricing::TokenCounts;
use crate::persistence::{self, StateLock};
use crate::state::FileSignature;

const FILE_NAME: &str = "usage-ledger.sqlite";
const SETTINGS_NAME: &str = "usage-ledger-settings.json";
/// Damaged ledgers are kept under this prefix; they may hold history that
/// cannot be read from anywhere else.
const PRESERVED_PREFIX: &str = "usage-ledger.corrupt-";
/// The app-wide write lock (see [`StateLock`]); it lives in the same directory.
const STATE_LOCK_NAME: &str = "state-write-lock.sqlite";

/// `PRAGMA user_version` of the database layout.
const FORMAT_VERSION: i64 = 1;

/// The default rollback journal is used on purpose: WAL needs shared memory,
/// which does not work when a container and the desktop share the directory.
const BUSY_TIMEOUT: Duration = Duration::from_secs(3);
/// After a failure other than a short lock, statistics do without the ledger
/// for this long instead of running into the same error on every request.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Small transactions, so another process never waits long.
const FILES_PER_TRANSACTION: usize = 50;

const STARTUP_DELAY: Duration = Duration::from_secs(60);
const RECORD_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS files (
    -- A replaced file gets a new id; ids are never reused.
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    source            TEXT NOT NULL,
    path              TEXT NOT NULL,
    identity          TEXT NOT NULL,
    project_id        TEXT NOT NULL,
    session_id        TEXT NOT NULL,
    session_path      TEXT NOT NULL,
    parent_session_id TEXT,
    started_at        TEXT,
    -- Source specific: Codex keeps its token_count snapshots here, which
    -- tell the history a fork replays from the fork's own requests.
    snapshots         TEXT,
    modified_key      INTEGER NOT NULL,
    len               INTEGER NOT NULL,
    parser_version    INTEGER NOT NULL,
    request_count     INTEGER NOT NULL,
    recorded_at       TEXT NOT NULL,
    UNIQUE (source, path)
);
CREATE INDEX IF NOT EXISTS files_by_session ON files (source, session_id);
CREATE TABLE IF NOT EXISTS requests (
    file_id        INTEGER NOT NULL,
    seq            INTEGER NOT NULL,
    request_id     TEXT,
    message_uuid   TEXT,
    session_id     TEXT,
    timestamp      TEXT NOT NULL,
    model          TEXT NOT NULL,
    input          INTEGER NOT NULL,
    cache_read     INTEGER NOT NULL,
    cache_write_5m INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    output         INTEGER NOT NULL,
    reported_cost  REAL,
    cost_partial   INTEGER NOT NULL,
    duration_ms    INTEGER,
    is_final       INTEGER NOT NULL,
    position       INTEGER NOT NULL,
    PRIMARY KEY (file_id, seq)
) WITHOUT ROWID;
";

// ── What is recorded ────────────────────────────────────────────────────────

/// One request with the raw counters its cost is computed from.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct LedgerRequest {
    /// Identifies the request across files; `None` when the source has no
    /// such id, then the file's identity and the position identify it.
    pub request_id: Option<String>,
    pub message_uuid: Option<String>,
    /// Only when it differs from the file's session (Claude: rows of a resumed
    /// session); empty when the row names none.
    pub session_id: Option<String>,
    pub timestamp: String,
    pub model: String,
    pub tokens: TokenCounts,
    pub reported_cost_usd: Option<f64>,
    pub reported_cost_partial: bool,
    pub duration_ms: Option<u64>,
    /// Claude: the row carried a `stop_reason`.
    pub is_final: bool,
    /// Codex: index of the snapshot that bills this request.
    pub position: u64,
}

/// Everything recorded about the content of one usage file.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FileUsage {
    pub parent_session_id: Option<String>,
    pub started_at: Option<String>,
    pub snapshots: Option<String>,
    pub requests: Vec<LedgerRequest>,
}

/// A usage file that exists right now.
#[derive(Debug, Clone)]
pub(crate) struct LiveFile {
    /// Spelled as the source lists it (see [`listed_path`]).
    pub path: String,
    pub identity: String,
    pub project_id: String,
    pub session_id: String,
    /// The session file bills link to; equals `path` for most sources.
    pub session_path: String,
    /// Signature of the content that was parsed. `None` when it could not be
    /// parsed just now: the file counts as present, but nothing is recorded.
    pub signature: Option<FileSignature>,
}

/// Recorded usage of a file that no longer exists.
#[derive(Debug, Clone)]
pub(crate) struct DeletedFile {
    pub path: String,
    pub project_id: String,
    pub session_id: String,
    pub session_path: String,
    pub usage: FileUsage,
}

/// Result of [`UsageLedger::reconcile`].
pub(crate) struct Reconciled {
    /// Identifies the set of deleted files; pass it back as `known`.
    pub token: u64,
    /// `None` when the set is still the `known` one (or the ledger could not
    /// be read): keep what was loaded earlier.
    pub deleted: Option<Vec<DeletedFile>>,
}

/// The deleted files of one source in the form its statistics use. Kept in
/// memory, so the recorded requests are only read when the set changes.
pub(crate) struct DeletedView<T> {
    token: Option<u64>,
    pub files: Arc<T>,
}

impl<T: Default> Default for DeletedView<T> {
    fn default() -> Self {
        Self {
            token: None,
            files: Arc::new(T::default()),
        }
    }
}

impl<T> DeletedView<T> {
    pub(crate) fn known(&self) -> Option<u64> {
        self.token
    }

    pub(crate) fn apply(&mut self, result: Reconciled, convert: impl FnOnce(Vec<DeletedFile>) -> T) {
        self.token = Some(result.token);
        if let Some(deleted) = result.deleted {
            self.files = Arc::new(convert(deleted));
        }
    }
}

// ── Database ────────────────────────────────────────────────────────────────

#[derive(Debug)]
enum Failure {
    /// Another process is writing; try again on the next occasion.
    Busy(String),
    /// The file is not a usable database.
    Corrupt(String),
    Other(String),
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        let text = error.to_string();
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Failure::Busy(text),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Failure::Corrupt(text),
            _ => Failure::Other(text),
        }
    }
}

impl Failure {
    fn into_text(self) -> String {
        match self {
            Failure::Busy(text) | Failure::Corrupt(text) | Failure::Other(text) => text,
        }
    }
}

/// A recorded file without its requests.
struct Entry {
    id: i64,
    path: String,
    identity: String,
    project_id: String,
    session_id: String,
    session_path: String,
    signature: FileSignature,
    parser_version: u32,
}

#[derive(Default)]
struct Caches {
    /// Source → its entries, valid for one `PRAGMA data_version`.
    entries: HashMap<String, (i64, Arc<Vec<Entry>>)>,
    /// Entry → its path that is known to be gone, so that thousands of deleted
    /// files are not looked up on every read.
    missing: HashMap<i64, String>,
    /// Counts connections: a rebuilt ledger starts its ids again, so equal ids
    /// may then mean different files.
    generation: u64,
}

impl Caches {
    fn reset(&mut self) {
        *self = Self {
            generation: self.generation + 1,
            ..Self::default()
        };
    }
}

#[derive(Default)]
struct Inner {
    connection: Option<Connection>,
    caches: Caches,
    /// Set after a failure; the ledger is left alone until then.
    retry_at: Option<Instant>,
    /// Why the last access failed.
    error: Option<String>,
    /// Why the last write failed although the ledger can be read.
    write_error: Option<String>,
    /// Told to the user once: a damaged ledger was replaced.
    notice: Option<String>,
}

pub(crate) struct UsageLedger {
    path: PathBuf,
    inner: Mutex<Inner>,
}

/// SQLite integers are signed; no real counter comes near the limit.
fn int(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Certainly gone; an unreadable directory says nothing.
fn is_missing(path: &str) -> bool {
    matches!(Path::new(path).try_exists(), Ok(false))
}

fn open(path: &Path) -> Result<Connection, Failure> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| Failure::Other(error.to_string()))?;
    }
    let mut connection = Connection::open(path)?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > FORMAT_VERSION {
        return Err(Failure::Other("用量账本由更新版本的应用创建，当前版本无法使用".to_string()));
    }
    if version < FORMAT_VERSION {
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(SCHEMA)?;
        tx.execute(
            "INSERT OR IGNORE INTO meta (key, value) VALUES ('created_at', ?1)",
            params![chrono::Utc::now().to_rfc3339()],
        )?;
        tx.pragma_update(None, "user_version", FORMAT_VERSION)?;
        tx.commit()?;
    }
    Ok(connection)
}

fn load_entries(
    connection: &Connection,
    caches: &mut Caches,
    source: &str,
) -> Result<Arc<Vec<Entry>>, Failure> {
    // Changes when another connection (process) commits; own writes drop the
    // cached list themselves.
    let version: i64 = connection.query_row("PRAGMA data_version", [], |row| row.get(0))?;
    if let Some((cached, entries)) = caches.entries.get(source) {
        if *cached == version {
            return Ok(entries.clone());
        }
    }
    let mut statement = connection.prepare_cached(
        "SELECT id, path, identity, project_id, session_id, session_path,
                modified_key, len, parser_version
         FROM files WHERE source = ?1 ORDER BY id",
    )?;
    let entries = statement
        .query_map(params![source], |row| {
            Ok(Entry {
                id: row.get(0)?,
                path: row.get(1)?,
                identity: row.get(2)?,
                project_id: row.get(3)?,
                session_id: row.get(4)?,
                session_path: row.get(5)?,
                signature: FileSignature {
                    modified_key: row.get::<_, i64>(6)?.max(0) as u64,
                    len: row.get::<_, i64>(7)?.max(0) as u64,
                },
                parser_version: row.get(8)?,
            })
        })?
        .collect::<Result<Vec<Entry>, rusqlite::Error>>()?;
    let entries = Arc::new(entries);
    caches
        .entries
        .insert(source.to_string(), (version, entries.clone()));
    Ok(entries)
}

fn delete_file(tx: &Transaction<'_>, id: i64) -> Result<(), Failure> {
    tx.prepare_cached("DELETE FROM requests WHERE file_id = ?1")?
        .execute(params![id])?;
    tx.prepare_cached("DELETE FROM files WHERE id = ?1")?
        .execute(params![id])?;
    Ok(())
}

fn insert_file(
    tx: &Transaction<'_>,
    source: &str,
    parser_version: u32,
    file: &LiveFile,
    signature: FileSignature,
    usage: &FileUsage,
) -> Result<(), Failure> {
    tx.prepare_cached(
        "INSERT INTO files (source, path, identity, project_id, session_id, session_path,
                            parent_session_id, started_at, snapshots, modified_key, len,
                            parser_version, request_count, recorded_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?
    .execute(params![
        source,
        file.path,
        file.identity,
        file.project_id,
        file.session_id,
        file.session_path,
        usage.parent_session_id,
        usage.started_at,
        usage.snapshots,
        int(signature.modified_key),
        int(signature.len),
        parser_version,
        int(usage.requests.len() as u64),
        chrono::Utc::now().to_rfc3339(),
    ])?;
    let id = tx.last_insert_rowid();
    let mut insert = tx.prepare_cached(
        "INSERT INTO requests (file_id, seq, request_id, message_uuid, session_id, timestamp,
                               model, input, cache_read, cache_write_5m, cache_write_1h, output,
                               reported_cost, cost_partial, duration_ms, is_final, position)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
    )?;
    for (seq, request) in usage.requests.iter().enumerate() {
        insert.execute(params![
            id,
            int(seq as u64),
            request.request_id,
            request.message_uuid,
            request.session_id,
            request.timestamp,
            request.model,
            int(request.tokens.input),
            int(request.tokens.cache_read),
            int(request.tokens.cache_write_5m),
            int(request.tokens.cache_write_1h),
            int(request.tokens.output),
            request.reported_cost_usd,
            request.reported_cost_partial,
            request.duration_ms.map(int),
            request.is_final,
            int(request.position),
        ])?;
    }
    Ok(())
}

/// What one live file needs, decided before the write transaction starts.
struct Change<'a> {
    file: &'a LiveFile,
    signature: FileSignature,
    /// The entry at the same path.
    current: Option<&'a Entry>,
    /// Entries of the same file under paths that no longer exist.
    moved_from: Vec<&'a Entry>,
    /// An entry with exactly this content; only its location is updated.
    reuse: Option<&'a Entry>,
    /// New content, when nothing can be reused.
    usage: Option<FileUsage>,
}

/// Bring the entries of `live` up to date. `record` supplies the parsed usage
/// of a file whose entry is missing or outdated.
fn write_live(
    connection: &mut Connection,
    source: &str,
    parser_version: u32,
    live: &[LiveFile],
    entries: &[Entry],
    record: &dyn Fn(&LiveFile) -> Option<FileUsage>,
) -> Result<bool, Failure> {
    let by_path: HashMap<&str, &Entry> =
        entries.iter().map(|entry| (entry.path.as_str(), entry)).collect();
    let mut by_identity: HashMap<&str, Vec<&Entry>> = HashMap::new();
    for entry in entries {
        by_identity.entry(entry.identity.as_str()).or_default().push(entry);
    }
    // An entry written by a newer parser is not downgraded by an older app.
    let is_current = |entry: &&Entry, signature: FileSignature| {
        entry.signature == signature && entry.parser_version >= parser_version
    };
    let pending: Vec<(&LiveFile, FileSignature)> = live
        .iter()
        .filter_map(|file| Some((file, file.signature?)))
        .filter(|(file, signature)| {
            by_path.get(file.path.as_str()).is_none_or(|entry| {
                !is_current(entry, *signature)
                    || entry.project_id != file.project_id
                    || entry.session_id != file.session_id
                    || entry.session_path != file.session_path
            })
        })
        .collect();

    let mut written = false;
    for chunk in pending.chunks(FILES_PER_TRANSACTION) {
        let mut changes: Vec<Change<'_>> = Vec::with_capacity(chunk.len());
        for &(file, signature) in chunk {
            let current = by_path.get(file.path.as_str()).copied();
            let moved_from: Vec<&Entry> = by_identity
                .get(file.identity.as_str())
                .into_iter()
                .flatten()
                .copied()
                .filter(|entry| entry.path != file.path && is_missing(&entry.path))
                .collect();
            let reuse = match current {
                Some(entry) => Some(entry).filter(|entry| is_current(entry, signature)),
                None => moved_from.iter().copied().find(|entry| is_current(entry, signature)),
            };
            let usage = if reuse.is_none() {
                let Some(usage) = record(file) else { continue };
                if usage.requests.is_empty() && current.is_none() && moved_from.is_empty() {
                    continue;
                }
                Some(usage)
            } else {
                None
            };
            changes.push(Change { file, signature, current, moved_from, reuse, usage });
        }
        if changes.is_empty() {
            continue;
        }

        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for change in &changes {
            // Checked while holding the write lock: a file deleted meanwhile,
            // together with its usage, must not be recorded again.
            if is_missing(&change.file.path) {
                continue;
            }
            let id: Option<i64> = tx
                .prepare_cached("SELECT id FROM files WHERE source = ?1 AND path = ?2")?
                .query_row(params![source, change.file.path], |row| row.get(0))
                .optional()?;
            if id != change.current.map(|entry| entry.id) {
                // Another process has just written this file.
                continue;
            }
            let reused = change.reuse.map(|entry| entry.id);
            for entry in &change.moved_from {
                if Some(entry.id) != reused {
                    delete_file(&tx, entry.id)?;
                }
            }
            if let Some(id) = reused {
                tx.prepare_cached(
                    "UPDATE files SET path = ?2, project_id = ?3, session_id = ?4, session_path = ?5
                     WHERE id = ?1",
                )?
                .execute(params![
                    id,
                    change.file.path,
                    change.file.project_id,
                    change.file.session_id,
                    change.file.session_path,
                ])?;
            } else if let Some(usage) = &change.usage {
                if let Some(entry) = change.current {
                    delete_file(&tx, entry.id)?;
                }
                if !usage.requests.is_empty() {
                    insert_file(&tx, source, parser_version, change.file, change.signature, usage)?;
                }
            }
        }
        tx.commit()?;
        written = true;
    }
    Ok(written)
}

/// Entries whose usage only the ledger still has: no live file has the same
/// identity and nothing exists at the recorded path. The latter keeps files
/// that merely left the scanned directories (another `CODEX_HOME`) out.
/// Several entries of one file (copies, moves) count once, the newest wins.
fn deleted_ids(
    entries: &[Entry],
    live: &HashSet<&str>,
    missing: &mut HashMap<i64, String>,
) -> Vec<i64> {
    let mut newest: HashMap<&str, i64> = HashMap::new();
    let mut present: HashSet<&str> = HashSet::new();
    for entry in entries {
        let identity = entry.identity.as_str();
        if live.contains(identity) {
            missing.remove(&entry.id);
            continue;
        }
        if missing.get(&entry.id) != Some(&entry.path) {
            if !is_missing(&entry.path) {
                present.insert(identity);
                continue;
            }
            missing.insert(entry.id, entry.path.clone());
        }
        // Entries are ordered by id.
        newest.insert(identity, entry.id);
    }
    let mut ids: Vec<i64> = newest
        .into_iter()
        .filter(|(identity, _)| !present.contains(identity))
        .map(|(_, id)| id)
        .collect();
    ids.sort_unstable();
    ids
}

fn load_files(connection: &Connection, ids: &[i64]) -> Result<Vec<DeletedFile>, Failure> {
    let mut file_statement = connection.prepare_cached(
        "SELECT path, project_id, session_id, session_path, parent_session_id, started_at, snapshots
         FROM files WHERE id = ?1",
    )?;
    let mut request_statement = connection.prepare_cached(
        "SELECT request_id, message_uuid, session_id, timestamp, model, input, cache_read,
                cache_write_5m, cache_write_1h, output, reported_cost, cost_partial,
                duration_ms, is_final, position
         FROM requests WHERE file_id = ?1 ORDER BY seq",
    )?;
    let mut files = Vec::with_capacity(ids.len());
    for id in ids {
        let file = file_statement
            .query_row(params![id], |row| {
                Ok(DeletedFile {
                    path: row.get(0)?,
                    project_id: row.get(1)?,
                    session_id: row.get(2)?,
                    session_path: row.get(3)?,
                    usage: FileUsage {
                        parent_session_id: row.get(4)?,
                        started_at: row.get(5)?,
                        snapshots: row.get(6)?,
                        requests: Vec::new(),
                    },
                })
            })
            .optional()?;
        // Cleared by another process a moment ago.
        let Some(mut file) = file else { continue };
        file.usage.requests = request_statement
            .query_map(params![id], |row| {
                let count = |index: usize| row.get::<_, i64>(index).map(|value| value.max(0) as u64);
                Ok(LedgerRequest {
                    request_id: row.get(0)?,
                    message_uuid: row.get(1)?,
                    session_id: row.get(2)?,
                    timestamp: row.get(3)?,
                    model: row.get(4)?,
                    tokens: TokenCounts {
                        input: count(5)?,
                        cache_read: count(6)?,
                        cache_write_5m: count(7)?,
                        cache_write_1h: count(8)?,
                        output: count(9)?,
                    },
                    reported_cost_usd: row.get(10)?,
                    reported_cost_partial: row.get(11)?,
                    duration_ms: row.get::<_, Option<i64>>(12)?.map(|value| value.max(0) as u64),
                    is_final: row.get(13)?,
                    position: count(14)?,
                })
            })?
            .collect::<Result<Vec<LedgerRequest>, rusqlite::Error>>()?;
        files.push(file);
    }
    Ok(files)
}

fn token_of(generation: u64, ids: &[i64]) -> u64 {
    let mut hasher = DefaultHasher::new();
    generation.hash(&mut hasher);
    ids.hash(&mut hasher);
    hasher.finish()
}

impl UsageLedger {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            inner: Mutex::new(Inner::default()),
        }
    }

    /// Run `work` on the open database. A damaged file is renamed and replaced
    /// by an empty one, then `work` runs again.
    fn attempt<T>(
        &self,
        mut work: impl FnMut(&mut Connection, &mut Caches) -> Result<T, Failure>,
    ) -> Result<T, String> {
        let mut guard = self.inner.lock();
        let inner: &mut Inner = &mut guard;
        if let (Some(retry_at), Some(error)) = (inner.retry_at, &inner.error) {
            if Instant::now() < retry_at {
                return Err(error.clone());
            }
        }
        let mut replaced = false;
        let failure = loop {
            let result = match self.connected(&mut inner.connection) {
                Ok(connection) => work(connection, &mut inner.caches),
                Err(failure) => Err(failure),
            };
            match result {
                Ok(value) => {
                    inner.retry_at = None;
                    inner.error = None;
                    return Ok(value);
                }
                Err(Failure::Corrupt(text)) if !replaced => {
                    replaced = true;
                    inner.connection = None;
                    inner.caches.reset();
                    match self.replace_damaged() {
                        Ok(Some(name)) => {
                            eprintln!("[usage-ledger] damaged ({text}); kept as {name}");
                            inner.notice = Some(format!(
                                "用量账本已损坏，原文件保留为 {name}，已重新建立账本。此前已删除会话的用量不再计入统计。"
                            ));
                        }
                        Ok(None) => {}
                        Err(failure) => break failure,
                    }
                }
                Err(failure) => break failure,
            }
        };
        if let Failure::Busy(text) = &failure {
            // Only a lock held by another process: the connection is fine and
            // the next access may work.
            let error = format!("用量账本正被其他进程占用：{text}");
            inner.error = Some(error.clone());
            return Err(error);
        }
        let error = format!("用量账本不可用：{}", failure.into_text());
        if inner.error.as_ref() != Some(&error) {
            eprintln!("[usage-ledger] {error}");
        }
        inner.connection = None;
        inner.caches.reset();
        inner.retry_at = Some(Instant::now() + RETRY_AFTER);
        inner.error = Some(error.clone());
        Err(error)
    }

    fn connected<'a>(&self, slot: &'a mut Option<Connection>) -> Result<&'a mut Connection, Failure> {
        if slot.is_none() {
            *slot = Some(open(&self.path)?);
        }
        slot.as_mut()
            .ok_or_else(|| Failure::Other("数据库未打开".to_string()))
    }

    /// Rename a damaged database so that a new one can be created. `None` when
    /// another process has already done so.
    fn replace_damaged(&self) -> Result<Option<String>, Failure> {
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        let _lock = StateLock::acquire_at(&dir.join(STATE_LOCK_NAME), Duration::from_secs(5))
            .map_err(Failure::Other)?;
        // Only a file that is certainly damaged is replaced, never one that is
        // merely locked or unreadable right now.
        let check = open(&self.path).and_then(|connection| {
            connection
                .query_row("PRAGMA integrity_check(1)", [], |row| row.get::<_, String>(0))
                .map_err(Failure::from)
        });
        match check {
            Ok(result) if result == "ok" => return Ok(None),
            Ok(_) | Err(Failure::Corrupt(_)) => {}
            Err(failure) => return Err(failure),
        }
        let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S%3f");
        let name = format!("{PRESERVED_PREFIX}{stamp}.sqlite");
        std::fs::rename(&self.path, dir.join(&name))
            .map_err(|error| Failure::Other(format!("账本已损坏，且无法改名保留：{error}")))?;
        // An unfinished transaction belongs to the old file.
        let journal = self.path.with_file_name(format!("{FILE_NAME}-journal"));
        if journal.exists() {
            let _ = std::fs::rename(&journal, dir.join(format!("{name}-journal")));
        }
        Ok(Some(name))
    }

    /// Record `live` and return the usage of files that are gone. Never fails:
    /// without a usable ledger the statistics cover the existing files only.
    pub(crate) fn reconcile(
        &self,
        source: &str,
        parser_version: u32,
        live: &[LiveFile],
        known: Option<u64>,
        record: &dyn Fn(&LiveFile) -> Option<FileUsage>,
    ) -> Reconciled {
        let identities: HashSet<&str> = live.iter().map(|file| file.identity.as_str()).collect();
        let result = self.attempt(|connection, caches| {
            let entries = load_entries(connection, caches, source)?;
            // A write that fails (full disk, locked) must not hide what can
            // still be read.
            let written = write_live(connection, source, parser_version, live, &entries, record);
            let mut write_error = None;
            match written {
                Ok(false) => {}
                Ok(true) => {
                    caches.entries.remove(source);
                }
                Err(Failure::Corrupt(text)) => return Err(Failure::Corrupt(text)),
                Err(failure) => {
                    // Earlier batches may have been committed.
                    caches.entries.remove(source);
                    if let Failure::Other(text) = failure {
                        write_error = Some(format!("用量账本无法写入：{text}"));
                    }
                }
            }
            let entries = load_entries(connection, caches, source)?;
            let ids = deleted_ids(&entries, &identities, &mut caches.missing);
            let token = token_of(caches.generation, &ids);
            let deleted = if known == Some(token) {
                None
            } else {
                Some(load_files(connection, &ids)?)
            };
            Ok((token, deleted, write_error))
        });
        match result {
            Ok((token, deleted, write_error)) => {
                self.inner.lock().write_error = write_error;
                Reconciled { token, deleted }
            }
            Err(_) => Reconciled {
                token: known.unwrap_or_default(),
                deleted: None,
            },
        }
    }

    /// What the user should know about the ledger: why it is not working, or
    /// (once) that a damaged one was replaced.
    pub(crate) fn warning(&self) -> Option<String> {
        let mut inner = self.inner.lock();
        inner
            .error
            .clone()
            .or_else(|| inner.write_error.clone())
            .or_else(|| inner.notice.take())
    }

    /// Record files that are about to be deleted.
    pub(crate) fn record(
        &self,
        source: &str,
        parser_version: u32,
        live: &[LiveFile],
        record: &dyn Fn(&LiveFile) -> Option<FileUsage>,
    ) -> Result<(), String> {
        self.attempt(|connection, caches| {
            let entries = load_entries(connection, caches, source)?;
            caches.entries.remove(source);
            write_live(connection, source, parser_version, live, &entries, record).map(|_| ())
        })
    }

    /// The recorded usage of a deleted session, e.g. the parent of a fork.
    pub(crate) fn deleted_session(&self, source: &str, session_id: &str) -> Option<DeletedFile> {
        self.attempt(|connection, caches| {
            let entries = load_entries(connection, caches, source)?;
            let id = entries
                .iter()
                .rev()
                .find(|entry| entry.session_id == session_id && is_missing(&entry.path))
                .map(|entry| entry.id);
            Ok(load_files(connection, id.as_slice())?.pop())
        })
        .ok()
        .flatten()
    }

    /// Drop the usage of deleted files at or below `paths` (listed paths).
    /// Files that exist are left alone.
    pub(crate) fn forget(&self, source: &str, paths: &[PathBuf]) -> Result<(), String> {
        let paths: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
        self.attempt(|connection, caches| {
            let entries = load_entries(connection, caches, source)?;
            let identities: HashSet<&str> = entries
                .iter()
                .filter(|entry| Path::new(&entry.path).ancestors().any(|path| paths.contains(path)))
                .map(|entry| entry.identity.as_str())
                .collect();
            let ids: Vec<i64> = entries
                .iter()
                .filter(|entry| identities.contains(entry.identity.as_str()) && is_missing(&entry.path))
                .map(|entry| entry.id)
                .collect();
            if ids.is_empty() {
                return Ok(());
            }
            caches.entries.remove(source);
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for id in &ids {
                delete_file(&tx, *id)?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Drop the usage of every deleted file and give the space back.
    pub(crate) fn clear_deleted(&self) -> Result<(), String> {
        self.attempt(|connection, caches| {
            let files: Vec<(i64, String)> = connection
                .prepare_cached("SELECT id, path FROM files")?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_, rusqlite::Error>>()?;
            caches.entries.clear();
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for (id, path) in &files {
                if is_missing(path) {
                    delete_file(&tx, *id)?;
                }
            }
            tx.commit()?;
            // Only cosmetic; fails while another process is reading.
            let _ = connection.execute_batch("VACUUM");
            Ok(())
        })
    }

    fn summary(&self) -> Result<LedgerSummary, String> {
        self.attempt(|connection, _| {
            let created_at: Option<String> = connection
                .query_row("SELECT value FROM meta WHERE key = 'created_at'", [], |row| row.get(0))
                .optional()?;
            let files: Vec<SummaryRow> = connection
                .prepare_cached(
                    "SELECT source, identity, path, session_path, request_count FROM files",
                )?
                .query_map([], |row| {
                    Ok(SummaryRow {
                        source: row.get(0)?,
                        identity: row.get(1)?,
                        path: row.get(2)?,
                        session_path: row.get(3)?,
                        requests: row.get::<_, i64>(4)?.max(0) as u64,
                    })
                })?
                .collect::<Result<_, rusqlite::Error>>()?;
            Ok(LedgerSummary { created_at, files })
        })
    }
}

struct SummaryRow {
    source: String,
    identity: String,
    path: String,
    session_path: String,
    requests: u64,
}

struct LedgerSummary {
    created_at: Option<String>,
    files: Vec<SummaryRow>,
}

// ── The app's ledger ────────────────────────────────────────────────────────

/// The ledger in the app directory. `None` in unit tests, which must never
/// touch the user's data; they create their own in a temporary directory.
pub(crate) fn shared() -> Option<&'static UsageLedger> {
    if cfg!(test) {
        return None;
    }
    static LEDGER: OnceLock<Option<UsageLedger>> = OnceLock::new();
    LEDGER
        .get_or_init(|| crate::app_dir::cache_file(FILE_NAME).map(UsageLedger::new))
        .as_ref()
}

/// The note about the ledger that the statistics page shows.
pub(crate) fn warning() -> Option<String> {
    shared().and_then(UsageLedger::warning)
}

/// `path` as the session lists spell it. Validated paths are canonical
/// (`\\?\C:\…` on Windows, symbolic links resolved), the lists are below the
/// configured `roots`; without this a file would be recorded twice.
pub(crate) fn listed_path(roots: &[PathBuf], path: &Path) -> PathBuf {
    let plain = crate::paths::strip_verbatim(path);
    let configured = roots
        .iter()
        .find_map(|root| Some(root.join(plain.strip_prefix(root).ok()?)));
    configured
        .or_else(|| {
            roots.iter().find_map(|root| {
                let canonical = crate::paths::strip_verbatim(&root.canonicalize().ok()?);
                Some(root.join(plain.strip_prefix(&canonical).ok()?))
            })
        })
        .unwrap_or(plain)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LedgerSettings {
    /// Deleting a session in the app also drops its usage.
    #[serde(default)]
    delete_with_session: bool,
}

fn settings_path() -> Result<PathBuf, String> {
    crate::app_dir::get_app_dir()
        .map(|dir| dir.join(SETTINGS_NAME))
        .ok_or_else(|| "无法确定本地数据目录".to_string())
}

/// Unreadable settings keep the usage: that can be undone, the opposite not.
fn delete_with_session() -> bool {
    settings_path()
        .and_then(|path| persistence::read_json::<LedgerSettings>(&path))
        .unwrap_or_default()
        .delete_with_session
}

/// Call before `paths` (session files or directories) are deleted: usage that
/// was never looked at so far would otherwise be lost, and [`after_delete`]
/// needs the entry to be at the file's current path. Never blocks a delete.
/// Not while holding the [`StateLock`]: replacing a damaged ledger takes it.
pub(crate) fn before_delete(source: &str, paths: &[PathBuf]) {
    let Some(ledger) = shared() else { return };
    if let Err(error) = crate::stats::record_paths(ledger, source, paths) {
        eprintln!("[usage-ledger] usage of a deleted session was not recorded: {error}");
    }
}

/// Call after `paths` were deleted, and again when they leave the recycle bin
/// for good. With "delete usage together with the session" on, every one of
/// these actions drops the usage; otherwise none does.
pub(crate) fn after_delete(source: &str, paths: &[PathBuf]) {
    let Some(ledger) = shared() else { return };
    if delete_with_session() {
        forget_paths(ledger, source, paths);
    }
    crate::stats::refresh_on_next_read();
}

fn forget_paths(ledger: &UsageLedger, source: &str, paths: &[PathBuf]) {
    let roots = crate::stats::usage_roots(source);
    let listed: Vec<PathBuf> = paths.iter().map(|path| listed_path(&roots, path)).collect();
    if let Err(error) = ledger.forget(source, &listed) {
        eprintln!("[usage-ledger] usage of a deleted session was not removed: {error}");
    }
}

/// What the settings page shows.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageLedgerStatus {
    pub available: bool,
    pub error: Option<String>,
    pub delete_with_session: bool,
    pub size_bytes: u64,
    /// Sessions deleted before this moment are not covered.
    pub created_at: Option<String>,
    pub session_count: u64,
    pub request_count: u64,
    pub deleted_session_count: u64,
    pub deleted_request_count: u64,
    pub path: Option<String>,
    /// Damaged ledgers that were kept.
    pub preserved_files: Vec<String>,
}

fn status_of(ledger: Option<&UsageLedger>, delete_with_session: bool) -> UsageLedgerStatus {
    let mut status = UsageLedgerStatus {
        available: false,
        error: None,
        delete_with_session,
        size_bytes: 0,
        created_at: None,
        session_count: 0,
        request_count: 0,
        deleted_session_count: 0,
        deleted_request_count: 0,
        path: None,
        preserved_files: Vec::new(),
    };
    let Some(ledger) = ledger else {
        status.error = Some("无法确定本地数据目录".to_string());
        return status;
    };
    match ledger.summary() {
        Ok(summary) => {
            status.available = true;
            count_sessions(&summary.files, &mut status);
            status.created_at = summary.created_at;
        }
        Err(error) => status.error = Some(error),
    }
    status.path = Some(ledger.path.to_string_lossy().into_owned());
    status.size_bytes = std::fs::metadata(&ledger.path).map_or(0, |metadata| metadata.len());
    if let Some(entries) = ledger.path.parent().and_then(|dir| std::fs::read_dir(dir).ok()) {
        status.preserved_files = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(PRESERVED_PREFIX) && name.ends_with(".sqlite"))
            .collect();
        status.preserved_files.sort();
    }
    status
}

fn count_sessions(files: &[SummaryRow], status: &mut UsageLedgerStatus) {
    let present: HashSet<(&str, &str)> = files
        .iter()
        .filter(|file| !is_missing(&file.path))
        .map(|file| (file.source.as_str(), file.identity.as_str()))
        .collect();
    let mut sessions: HashSet<(&str, &str)> = HashSet::new();
    let mut deleted_sessions: HashSet<(&str, &str)> = HashSet::new();
    for file in files {
        let session = (file.source.as_str(), file.session_path.as_str());
        sessions.insert(session);
        status.request_count += file.requests;
        if !present.contains(&(file.source.as_str(), file.identity.as_str())) {
            deleted_sessions.insert(session);
            status.deleted_request_count += file.requests;
        }
    }
    status.session_count = sessions.len() as u64;
    status.deleted_session_count = deleted_sessions.len() as u64;
}

pub fn status() -> UsageLedgerStatus {
    status_of(shared(), delete_with_session())
}

pub fn set_delete_with_session(enabled: bool) -> Result<UsageLedgerStatus, String> {
    {
        let lock = StateLock::acquire()?;
        let path = settings_path()?;
        let mut settings: LedgerSettings = persistence::read_json(&path).unwrap_or_default();
        settings.delete_with_session = enabled;
        lock.write_json(&path, &settings)?;
    }
    Ok(status())
}

/// Drop the usage of every session whose file is gone, including those in the
/// recycle bin (restoring one brings its usage back from the file).
pub fn clear_deleted() -> Result<UsageLedgerStatus, String> {
    let ledger = shared().ok_or_else(|| "无法确定本地数据目录".to_string())?;
    ledger.clear_deleted()?;
    crate::stats::refresh_on_next_read();
    Ok(status())
}

/// Record all sources now and then: CLIs clean up old transcripts on their
/// own, also when nobody opens the statistics page. Only new and changed
/// files are read.
pub fn start_background_recording() {
    let spawned = std::thread::Builder::new()
        .name("usage-ledger".to_string())
        .spawn(|| {
            std::thread::sleep(STARTUP_DELAY);
            loop {
                for source in crate::sources::Source::ALL {
                    // A source that is not installed is not an error here.
                    let _ = crate::stats::record_usage(source.as_str());
                }
                std::thread::sleep(RECORD_INTERVAL);
            }
        });
    if let Err(error) = spawned {
        eprintln!("[usage-ledger] background recording not started: {error}");
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A temporary directory with a ledger in it.
    pub(crate) struct LedgerDir {
        pub ledger: UsageLedger,
        pub root: PathBuf,
    }

    impl LedgerDir {
        pub(crate) fn new() -> Self {
            let root = std::env::temp_dir().join(format!("asv-ledger-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            Self {
                ledger: UsageLedger::new(root.join(FILE_NAME)),
                root,
            }
        }

        /// A second process: its own connection to the same database.
        pub(crate) fn second(&self) -> UsageLedger {
            UsageLedger::new(self.root.join(FILE_NAME))
        }

        fn write(&self, name: &str, content: &str) -> LiveFile {
            let path = self.root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, content).unwrap();
            live(&path)
        }
    }

    impl Drop for LedgerDir {
        fn drop(&mut self) {
            // Windows cannot remove an open database.
            *self.ledger.inner.lock() = Inner::default();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// The file name is the identity, whatever directory it is in.
    fn live(path: &Path) -> LiveFile {
        let text = path.to_string_lossy().into_owned();
        LiveFile {
            identity: path.file_name().unwrap().to_string_lossy().into_owned(),
            project_id: "p".to_string(),
            session_id: "s".to_string(),
            session_path: text.clone(),
            signature: FileSignature::of(path),
            path: text,
        }
    }

    /// One request per word of the file.
    fn parse(file: &LiveFile) -> Option<FileUsage> {
        let content = std::fs::read_to_string(&file.path).ok()?;
        Some(FileUsage {
            requests: content
                .split_whitespace()
                .enumerate()
                .map(|(index, word)| LedgerRequest {
                    request_id: Some(word.to_string()),
                    timestamp: "2026-01-01T00:00:00Z".to_string(),
                    model: "m".to_string(),
                    tokens: TokenCounts { input: 1, cache_read: 2, cache_write_5m: 3, cache_write_1h: 4, output: 5 },
                    reported_cost_usd: Some(0.5),
                    reported_cost_partial: true,
                    duration_ms: Some(7),
                    is_final: true,
                    position: index as u64,
                    ..LedgerRequest::default()
                })
                .collect(),
            snapshots: Some("[]".to_string()),
            parent_session_id: Some("parent".to_string()),
            started_at: Some("2026-01-01T00:00:00Z".to_string()),
        })
    }

    fn deleted_words(ledger: &UsageLedger, version: u32, live: &[LiveFile]) -> Vec<Vec<String>> {
        let result = ledger.reconcile("claude", version, live, None, &parse);
        assert_eq!(ledger.warning(), None);
        result
            .deleted
            .unwrap()
            .into_iter()
            .map(|file| {
                file.usage
                    .requests
                    .into_iter()
                    .filter_map(|request| request.request_id)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn existing_files_add_nothing_and_deleted_ones_keep_every_field() {
        let dir = LedgerDir::new();
        let file = dir.write("a.jsonl", "one two");
        let live = [file.clone()];
        let first = dir.ledger.reconcile("claude", 1, &live, None, &parse);
        assert!(first.deleted.unwrap().is_empty());

        let expected = parse(&file).unwrap();
        std::fs::remove_file(&file.path).unwrap();
        let gone = dir.ledger.reconcile("claude", 1, &[], Some(first.token), &parse);
        let deleted = gone.deleted.unwrap();
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].usage, expected);
        assert_eq!(deleted[0].path, file.path);
        // Unchanged: nothing is loaded again.
        let again = dir.ledger.reconcile("claude", 1, &[], Some(gone.token), &parse);
        assert!(again.deleted.is_none());
        assert_eq!(again.token, gone.token);
        // Another source is not affected.
        assert!(dir.ledger.reconcile("codex", 1, &[], None, &parse).deleted.unwrap().is_empty());
    }

    #[test]
    fn an_appended_file_replaces_its_rows() {
        let dir = LedgerDir::new();
        let file = dir.write("a.jsonl", "one");
        deleted_words(&dir.ledger, 1, std::slice::from_ref(&file));
        let file = dir.write("a.jsonl", "one two three");
        deleted_words(&dir.ledger, 1, std::slice::from_ref(&file));
        std::fs::remove_file(&file.path).unwrap();
        assert_eq!(deleted_words(&dir.ledger, 1, &[]), [["one", "two", "three"]]);
    }

    #[test]
    fn moving_archiving_and_restoring_never_duplicate() {
        let dir = LedgerDir::new();
        let file = dir.write("old/a.jsonl", "one two");
        deleted_words(&dir.ledger, 1, std::slice::from_ref(&file));
        // Moved, same content: the entry follows without being parsed again.
        let moved_path = dir.root.join("new/a.jsonl");
        std::fs::create_dir_all(moved_path.parent().unwrap()).unwrap();
        std::fs::rename(&file.path, &moved_path).unwrap();
        let moved = live(&moved_path);
        let result = dir
            .ledger
            .reconcile("claude", 1, std::slice::from_ref(&moved), None, &|_| panic!("parsed again"));
        assert!(result.deleted.unwrap().is_empty());
        // Moved and rewritten (new cwd).
        std::fs::remove_file(&moved_path).unwrap();
        let rewritten = dir.write("third/a.jsonl", "one two three");
        assert!(deleted_words(&dir.ledger, 1, std::slice::from_ref(&rewritten)).is_empty());
        assert_eq!(dir.ledger.summary().unwrap().files.len(), 1);
        // Recycled and restored.
        let bin = dir.root.join("bin");
        std::fs::rename(&rewritten.path, &bin).unwrap();
        assert_eq!(deleted_words(&dir.ledger, 1, &[]).len(), 1);
        std::fs::rename(&bin, &rewritten.path).unwrap();
        assert!(deleted_words(&dir.ledger, 1, std::slice::from_ref(&rewritten)).is_empty());
    }

    #[test]
    fn two_copies_of_one_file_count_once_after_both_are_gone() {
        let dir = LedgerDir::new();
        let copies = [dir.write("x/a.jsonl", "one"), dir.write("y/a.jsonl", "one two")];
        assert!(deleted_words(&dir.ledger, 1, &copies).is_empty());
        std::fs::remove_file(&copies[0].path).unwrap();
        assert!(deleted_words(&dir.ledger, 1, &copies[1..]).is_empty());
        std::fs::remove_file(&copies[1].path).unwrap();
        assert_eq!(deleted_words(&dir.ledger, 1, &[]), [["one", "two"]]);
    }

    #[test]
    fn files_outside_the_scanned_directories_are_not_deleted() {
        let dir = LedgerDir::new();
        let file = dir.write("a.jsonl", "one");
        deleted_words(&dir.ledger, 1, std::slice::from_ref(&file));
        // E.g. another CODEX_HOME: not listed any more, but still there.
        assert!(deleted_words(&dir.ledger, 1, &[]).is_empty());
    }

    #[test]
    fn a_new_parser_version_rewrites_existing_files_and_keeps_deleted_ones() {
        let dir = LedgerDir::new();
        let kept = dir.write("kept.jsonl", "one");
        let gone = dir.write("gone.jsonl", "two");
        deleted_words(&dir.ledger, 1, &[kept.clone(), gone.clone()]);
        std::fs::remove_file(&gone.path).unwrap();

        let newer = |file: &LiveFile| {
            parse(file).map(|mut usage| {
                for request in &mut usage.requests {
                    request.request_id = Some("v2".to_string());
                }
                usage
            })
        };
        let result = dir.ledger.reconcile("claude", 2, std::slice::from_ref(&kept), None, &newer);
        assert_eq!(result.deleted.unwrap().len(), 1);
        // An older app running next to it does not downgrade the entry.
        dir.ledger
            .reconcile("claude", 1, std::slice::from_ref(&kept), None, &|_| panic!("downgraded"));
        std::fs::remove_file(&kept.path).unwrap();
        let mut words = deleted_words(&dir.ledger, 2, &[]);
        words.sort();
        assert_eq!(words, [["two"], ["v2"]]);
    }

    #[test]
    fn an_unreadable_file_keeps_its_earlier_record() {
        let dir = LedgerDir::new();
        let mut file = dir.write("a.jsonl", "one");
        deleted_words(&dir.ledger, 1, std::slice::from_ref(&file));
        file.signature = None;
        assert!(deleted_words(&dir.ledger, 1, std::slice::from_ref(&file)).is_empty());
        std::fs::remove_file(&file.path).unwrap();
        assert_eq!(deleted_words(&dir.ledger, 1, &[]), [["one"]]);
    }

    #[test]
    fn forgetting_and_clearing_only_touch_deleted_files() {
        let dir = LedgerDir::new();
        let files = ["p/a.jsonl", "p/b.jsonl", "q/c.jsonl", "q/d.jsonl"].map(|name| dir.write(name, "one"));
        deleted_words(&dir.ledger, 1, &files);
        std::fs::remove_file(&files[0].path).unwrap();
        // A whole directory was deleted, but one file is back.
        dir.ledger.forget("claude", &[dir.root.join("p")]).unwrap();
        assert!(deleted_words(&dir.ledger, 1, &files[1..]).is_empty());
        assert_eq!(dir.ledger.summary().unwrap().files.len(), 3);

        std::fs::remove_file(&files[2].path).unwrap();
        assert_eq!(deleted_words(&dir.ledger, 1, &[files[1].clone(), files[3].clone()]).len(), 1);
        let status = status_of(Some(&dir.ledger), false);
        assert_eq!((status.session_count, status.deleted_session_count), (3, 1));
        assert_eq!((status.request_count, status.deleted_request_count), (3, 1));
        assert!(status.available && status.size_bytes > 0 && status.created_at.is_some());
        dir.ledger.clear_deleted().unwrap();
        assert!(deleted_words(&dir.ledger, 1, &[files[1].clone(), files[3].clone()]).is_empty());
        assert_eq!(status_of(Some(&dir.ledger), false).session_count, 2);
    }

    #[test]
    fn a_file_deleted_before_the_write_is_not_recorded_again() {
        let dir = LedgerDir::new();
        let file = dir.write("a.jsonl", "one");
        // Another process deletes the session while this one still has it in
        // its list.
        let result = dir.ledger.reconcile("claude", 1, std::slice::from_ref(&file), None, &|file| {
            let usage = parse(file);
            std::fs::remove_file(&file.path).unwrap();
            usage
        });
        assert!(result.deleted.unwrap().is_empty());
        assert!(deleted_words(&dir.ledger, 1, &[]).is_empty());
    }

    #[test]
    fn concurrent_processes_record_every_file_once() {
        let dir = LedgerDir::new();
        let files: Vec<LiveFile> = (0..120)
            .map(|index| dir.write(&format!("{index}.jsonl"), "one two"))
            .collect();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let other = dir.second();
                let files = &files;
                scope.spawn(move || {
                    for _ in 0..3 {
                        other.reconcile("claude", 1, files, None, &parse);
                    }
                });
            }
        });
        // A writer that waited too long for the others gives up until its next
        // turn, so finish what may be left.
        dir.ledger.reconcile("claude", 1, &files, None, &parse);
        let summary = dir.ledger.summary().unwrap();
        assert_eq!(summary.files.len(), files.len());
        assert_eq!(summary.files.iter().map(|file| file.requests).sum::<u64>(), 240);
        for file in &files {
            std::fs::remove_file(&file.path).unwrap();
        }
        assert_eq!(deleted_words(&dir.ledger, 1, &[]).len(), files.len());
    }

    #[test]
    fn a_damaged_ledger_is_kept_under_another_name_and_rebuilt() {
        let dir = LedgerDir::new();
        let damaged = "this is not a database ".repeat(400);
        std::fs::write(dir.root.join(FILE_NAME), &damaged).unwrap();
        let file = dir.write("a.jsonl", "one");
        dir.ledger.reconcile("claude", 1, std::slice::from_ref(&file), None, &parse);
        assert!(dir.ledger.warning().unwrap().contains(PRESERVED_PREFIX));
        std::fs::remove_file(&file.path).unwrap();
        // `deleted_words` also checks that the notice is not repeated.
        assert_eq!(deleted_words(&dir.ledger, 1, &[]), [["one"]]);
        let status = status_of(Some(&dir.ledger), false);
        assert_eq!(status.preserved_files.len(), 1);
        let kept = std::fs::read_to_string(dir.root.join(&status.preserved_files[0])).unwrap();
        assert_eq!(kept, damaged);
    }

    #[test]
    fn an_unusable_or_newer_ledger_reports_an_error_and_is_left_alone() {
        let dir = LedgerDir::new();
        std::fs::create_dir(dir.root.join(FILE_NAME)).unwrap();
        let file = dir.write("a.jsonl", "one");
        let result = dir.ledger.reconcile("claude", 1, std::slice::from_ref(&file), Some(5), &parse);
        assert!(result.deleted.is_none() && dir.ledger.warning().is_some());
        assert_eq!(result.token, 5, "earlier results stay valid");
        assert!(!status_of(Some(&dir.ledger), false).available);
        std::fs::remove_dir(dir.root.join(FILE_NAME)).unwrap();

        let connection = Connection::open(dir.root.join(FILE_NAME)).unwrap();
        connection.pragma_update(None, "user_version", FORMAT_VERSION + 1).unwrap();
        drop(connection);
        let newer = dir.second();
        assert!(newer.reconcile("claude", 1, &[], None, &parse).deleted.is_none());
        assert!(newer.warning().is_some());
        let connection = Connection::open(dir.root.join(FILE_NAME)).unwrap();
        let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, FORMAT_VERSION + 1);
    }

    #[test]
    fn a_locked_ledger_delays_the_write_without_failing() {
        let dir = LedgerDir::new();
        let file = dir.write("a.jsonl", "one");
        deleted_words(&dir.ledger, 1, &[]);
        let mut other = Connection::open(dir.root.join(FILE_NAME)).unwrap();
        // A pending write blocks writers but not readers.
        let tx = other.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        let blocked = dir.ledger.reconcile("claude", 1, std::slice::from_ref(&file), None, &parse);
        assert!(blocked.deleted.unwrap().is_empty());
        assert_eq!(dir.ledger.warning(), None);
        drop(tx);
        deleted_words(&dir.ledger, 1, std::slice::from_ref(&file));
        assert_eq!(dir.ledger.summary().unwrap().files.len(), 1);
    }

    #[test]
    fn listed_paths_are_below_the_configured_root() {
        let dir = LedgerDir::new();
        let file = dir.write("root/p/a.jsonl", "one");
        let root = dir.root.join("root");
        let canonical = Path::new(&file.path).canonicalize().unwrap();
        assert_eq!(listed_path(std::slice::from_ref(&root), &canonical), PathBuf::from(&file.path));
        // Also when the file itself is already gone.
        std::fs::remove_file(&file.path).unwrap();
        assert_eq!(listed_path(&[root], &canonical), PathBuf::from(&file.path));
    }
}
