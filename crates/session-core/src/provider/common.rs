//! Helpers shared by providers that parse a whole transcript at once
//! (Grok, Gemini CLI, Antigravity): pagination over the parsed messages,
//! session-list summaries, and display truncation.

use crate::models::message::{DisplayContentBlock, DisplayMessage, PaginatedMessages, RangeMessages};
use crate::models::project::ProjectEntry;
use crate::models::session::{SessionIndexEntry, SessionStatus};

/// How a grouped project is presented.
pub(crate) struct ProjectLabel {
    pub display_path: String,
    pub short_name: String,
    /// The real directory behind the project; `None` marks a virtual bucket.
    pub directory: Option<String>,
}

impl ProjectLabel {
    /// A project that is a real directory.
    pub(crate) fn directory(path: &str) -> Self {
        Self {
            display_path: path.to_string(),
            short_name: project_short_name(path),
            directory: Some(path.to_string()),
        }
    }

    /// A synthesized bucket (sessions without a usable working directory).
    pub(crate) fn virtual_bucket(display_path: &str, short_name: &str) -> Self {
        Self {
            display_path: display_path.to_string(),
            short_name: short_name.to_string(),
            directory: None,
        }
    }
}

/// Group sessions into projects (ordered by id). `project_of` names a
/// session's project (`None` leaves it out); `label` describes a project
/// from its id and sessions. Only valid sessions count towards the total.
pub(crate) fn group_projects(
    source: &str,
    sessions: Vec<SessionIndexEntry>,
    project_of: impl Fn(&SessionIndexEntry) -> Option<String>,
    label: impl Fn(&str, &[SessionIndexEntry]) -> ProjectLabel,
) -> Vec<ProjectEntry> {
    let mut grouped: std::collections::BTreeMap<String, Vec<SessionIndexEntry>> =
        std::collections::BTreeMap::new();
    for session in sessions {
        if let Some(project) = project_of(&session) {
            grouped.entry(project).or_default().push(session);
        }
    }
    grouped
        .into_iter()
        .map(|(id, sessions)| {
            let label = label(&id, &sessions);
            ProjectEntry {
                source: source.to_string(),
                display_path: label.display_path,
                short_name: label.short_name,
                session_count: sessions
                    .iter()
                    .filter(|session| session.status == SessionStatus::Valid)
                    .count(),
                last_modified: sessions
                    .iter()
                    .filter_map(|session| session.modified.clone())
                    .max(),
                model_provider: None,
                alias: None,
                path_exists: label
                    .directory
                    .as_deref()
                    .is_some_and(|directory| std::path::Path::new(directory).exists()),
                is_virtual: label.directory.is_none(),
                worktree_of: None,
                worktree_name: None,
                id,
            }
        })
        .collect()
}

/// Call `visit` with `(0-based line index, trimmed UTF-8 line)` for every
/// non-empty valid UTF-8 line in `reader`, skipping invalid UTF-8 lines
/// without stopping early (consistent with Claude/Codex/Antigravity parsers).
pub(crate) fn for_each_utf8_line(
    mut reader: impl std::io::BufRead,
    mut visit: impl FnMut(usize, &str),
) -> std::io::Result<()> {
    let mut buffer = Vec::new();
    let mut index = 0usize;
    loop {
        buffer.clear();
        let read = reader.read_until(b'\n', &mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        let current = index;
        index += 1;
        if let Ok(raw) = std::str::from_utf8(&buffer) {
            let trimmed = raw.trim_start_matches('\u{feff}').trim();
            if !trimmed.is_empty() {
                visit(current, trimmed);
            }
        }
    }
}

/// Only the sessions that are not valid (empty or corrupt).
pub(crate) fn invalid_only(sessions: Vec<SessionIndexEntry>) -> Vec<SessionIndexEntry> {
    sessions
        .into_iter()
        .filter(|session| session.status != SessionStatus::Valid)
        .collect()
}

/// Valid when the session has messages, empty otherwise.
pub(crate) fn status_for(message_count: u32) -> SessionStatus {
    if message_count == 0 {
        SessionStatus::Empty
    } else {
        SessionStatus::Valid
    }
}

/// Navigation projection of fully parsed messages.
pub(crate) fn navigation_from(
    messages: Result<Vec<DisplayMessage>, String>,
) -> Result<Vec<crate::models::message::NavigationMessage>, String> {
    Ok(messages?
        .iter()
        .map(crate::models::message::NavigationMessage::from_display)
        .collect())
}

/// Move a project's session paths into one recycle-bin entry and drop their
/// metadata. `sessions` pairs each session's paths with its id; sessions
/// without existing paths are skipped.
pub(crate) fn recycle_project_group(
    source: &str,
    project_id: &str,
    project_name: String,
    sessions: Vec<(Vec<std::path::PathBuf>, String)>,
) -> Result<super::claude::DeleteResult, String> {
    let mut paths = Vec::new();
    let mut session_ids = Vec::new();
    for (session_paths, session_id) in sessions {
        let existing: Vec<_> = session_paths.into_iter().filter(|path| path.exists()).collect();
        if existing.is_empty() {
            continue;
        }
        paths.extend(existing);
        session_ids.push(session_id);
    }
    if !session_ids.is_empty() {
        crate::recyclebin::move_group_to_recyclebin(
            &paths,
            source,
            project_id,
            &session_ids,
            Some(project_name),
        )?;
    }
    Ok(super::claude::DeleteResult {
        sessions_deleted: session_ids.len(),
        config_cleaned: false,
        bookmarks_removed: 0,
        cleanup_warnings: Vec::new(),
    })
}

/// One page of `all`. `from_end` counts pages from the newest message
/// (`page = 0` is the last page); a page past the end is empty.
pub(crate) fn paginate(
    all: Vec<DisplayMessage>,
    page: usize,
    page_size: usize,
    from_end: bool,
) -> PaginatedMessages {
    let total = all.len();
    let bounds = crate::state::page_bounds(total, page, page_size, from_end);
    let end = bounds.end.min(total);
    let start = bounds.start.min(end);
    PaginatedMessages {
        messages: all[start..end].to_vec(),
        total,
        page,
        page_size,
        has_more: if from_end { start > 0 } else { end < total },
    }
}

/// A page of a transcript that is parsed as a whole, served from the shared
/// message cache (keyed by path and file signature) when possible.
pub(crate) fn cached_page(
    path: &std::path::Path,
    page: usize,
    page_size: usize,
    from_end: bool,
    parse_all: fn(&std::path::Path) -> Result<Vec<DisplayMessage>, String>,
) -> Result<PaginatedMessages, String> {
    if let Some(cached) = crate::state::get_cached_page(path, page, page_size, from_end)? {
        return Ok(cached);
    }
    let messages = parse_and_cache(path, parse_all)?;
    Ok(paginate(messages, page, page_size, from_end))
}

fn parse_and_cache(
    path: &std::path::Path,
    parse_all: fn(&std::path::Path) -> Result<Vec<DisplayMessage>, String>,
) -> Result<Vec<DisplayMessage>, String> {
    let before = crate::state::FileSignature::of(path);
    let messages = parse_all(path)?;
    if let Some(before) = before {
        crate::state::store_full_messages_at(path, before, &messages);
    }
    Ok(messages)
}

/// `[start, end)` of a whole-parse transcript, via the shared message cache.
pub(crate) fn cached_range(
    path: &std::path::Path,
    start: usize,
    end: usize,
    parse_all: fn(&std::path::Path) -> Result<Vec<DisplayMessage>, String>,
) -> Result<RangeMessages, String> {
    if let Some((messages, total)) = crate::state::get_cached_range(path, start, end)? {
        return Ok(RangeMessages {
            messages,
            total,
            start: start.min(total),
            end: end.min(total),
        });
    }
    let messages = parse_and_cache(path, parse_all)?;
    Ok(slice_range(messages, start, end))
}

/// `all[start..end]`, clamped to the available messages.
pub(crate) fn slice_range(all: Vec<DisplayMessage>, start: usize, end: usize) -> RangeMessages {
    let total = all.len();
    let start = start.min(total);
    let end = end.min(total).max(start);
    RangeMessages {
        messages: all[start..end].to_vec(),
        total,
        start,
        end,
    }
}

/// Messages that carry visible text (tool calls/outputs alone don't count).
pub(crate) fn text_message_count(messages: &[DisplayMessage]) -> u32 {
    messages
        .iter()
        .filter(|message| {
            message
                .content
                .iter()
                .any(|block| matches!(block, DisplayContentBlock::Text { .. }))
        })
        .count() as u32
}

/// The first user prompt, trimmed to 200 characters for session lists.
pub(crate) fn first_user_prompt(messages: &[DisplayMessage]) -> Option<String> {
    messages
        .iter()
        .filter(|message| message.role == "user")
        .find_map(|message| {
            message.content.iter().find_map(|block| match block {
                DisplayContentBlock::Text { text } => Some(text.trim().chars().take(200).collect()),
                _ => None,
            })
        })
}

/// The last segment of a project path (either separator style, so a web
/// server on Linux still names Windows paths correctly); the whole id when
/// it has no usable segment.
pub(crate) fn project_short_name(id: &str) -> String {
    let name = crate::parser::path_encoder::short_name_from_path(id);
    if name.is_empty() || name == ".." || name == "." {
        id.to_string()
    } else {
        name
    }
}

/// RFC 3339 (second precision) of a file timestamp.
pub(crate) fn system_time_rfc3339(time: std::time::SystemTime) -> String {
    let since = time.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    chrono::DateTime::from_timestamp(since.as_secs() as i64, 0)
        .map(|time| time.to_rfc3339())
        .unwrap_or_default()
}

/// A per-file snapshot of parsed values keyed by path: an entry is reused
/// while the file's signature is unchanged, rescanned otherwise, and dropped
/// when the file disappears. Serializable so providers can persist it.
#[derive(serde::Serialize, serde::Deserialize, Clone)]
#[serde(bound(serialize = "S: serde::Serialize, V: serde::Serialize"))]
#[serde(bound(deserialize = "S: serde::de::DeserializeOwned, V: serde::de::DeserializeOwned"))]
pub(crate) struct SnapshotCache<S, V> {
    pub version: u32,
    pub entries: std::collections::HashMap<String, SnapshotEntry<S, V>>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub(crate) struct SnapshotEntry<S, V> {
    pub signature: S,
    pub value: V,
}

impl<S, V> Default for SnapshotCache<S, V> {
    fn default() -> Self {
        Self {
            version: 0,
            entries: std::collections::HashMap::new(),
        }
    }
}

impl<S: PartialEq, V> SnapshotCache<S, V> {
    /// Bring the snapshot in line with `paths` (the current file set) at
    /// `version`. Returns whether anything changed (worth persisting).
    pub(crate) fn reconcile(
        &mut self,
        version: u32,
        paths: impl IntoIterator<Item = std::path::PathBuf>,
        signature: impl Fn(&std::path::Path) -> Option<S>,
        mut scan: impl FnMut(&std::path::Path) -> Option<V>,
    ) -> bool {
        let mut changed = self.version != version;
        if changed {
            self.entries.clear();
        }
        self.version = version;
        let mut previous = std::mem::take(&mut self.entries);
        for path in paths {
            let key = path.to_string_lossy().into_owned();
            let current = signature(&path);
            match (previous.remove(&key), current) {
                (Some(entry), Some(current)) if entry.signature == current => {
                    self.entries.insert(key, entry);
                }
                (_, current) => {
                    changed = true;
                    if let (Some(signature), Some(value)) = (current, scan(&path)) {
                        self.entries.insert(key, SnapshotEntry { signature, value });
                    }
                }
            }
        }
        changed || !previous.is_empty()
    }

    /// Rescan one file now (after a watcher event); a vanished file is dropped.
    pub(crate) fn refresh(
        &mut self,
        path: &std::path::Path,
        signature: impl Fn(&std::path::Path) -> Option<S>,
        scan: impl FnOnce(&std::path::Path) -> Option<V>,
    ) {
        let key = path.to_string_lossy().into_owned();
        self.entries.remove(&key);
        if let (Some(signature), Some(value)) = (signature(path), scan(path)) {
            self.entries.insert(key, SnapshotEntry { signature, value });
        }
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.values().map(|entry| &entry.value)
    }
}

/// Cut `text` to `max` characters, noting the original length.
pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((index, _)) => format!(
            "{}\n…（已截断，共 {} 字符）",
            &text[..index],
            text.chars().count()
        ),
        None => text.to_string(),
    }
}

/// The first `max_chars` characters, with `...` appended only when
/// something was cut.
pub(crate) fn truncate_ellipsis(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((index, _)) => format!("{}...", &text[..index]),
        None => text.to_string(),
    }
}

/// At most `max_bytes` bytes, cut at a character boundary, with `…`
/// appended only when something was cut.
pub(crate) fn truncate_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// A JSON timestamp as RFC 3339 UTC: an RFC 3339 string, or epoch seconds
/// (values above 1e11 are taken as milliseconds).
pub(crate) fn rfc3339_from_json(value: Option<&serde_json::Value>) -> Option<String> {
    use chrono::{DateTime, SecondsFormat, Utc};
    let value = value?;
    let parsed = if let Some(text) = value.as_str() {
        DateTime::parse_from_rfc3339(text.trim()).ok()?.with_timezone(&Utc)
    } else {
        let number = value.as_f64()?;
        let millis = if number > 1e11 { number } else { number * 1000.0 };
        DateTime::<Utc>::from_timestamp_millis(millis as i64)?
    };
    Some(parsed.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Decompress a zstd stream that may hold several concatenated frames and
/// skippable frames.
#[cfg(test)]
pub(crate) fn decompress_zstd(input: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut output = Vec::new();
    ZstdFrames::new(input)
        .read_to_end(&mut output)
        .map_err(|error| format!("zstd 解压失败：{error}"))?;
    Ok(output)
}

const ZSTD_SKIPPABLE_MAGIC: std::ops::RangeInclusive<u32> = 0x184D_2A50..=0x184D_2A5F;

type FrameSource<R> = std::io::Chain<std::io::Cursor<[u8; 4]>, R>;

/// A streaming reader over every frame of a zstd stream, so large rollouts
/// are decoded line by line instead of being inflated into memory at once.
pub(crate) struct ZstdFrames<R: std::io::Read> {
    reader: Option<R>,
    decoder: Option<ruzstd::decoding::StreamingDecoder<FrameSource<R>, ruzstd::decoding::FrameDecoder>>,
}

impl<R: std::io::Read> ZstdFrames<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader: Some(reader),
            decoder: None,
        }
    }

    /// Fill `buf` completely; `Ok(false)` on a clean end of stream.
    fn read_exact_or_eof(reader: &mut R, buf: &mut [u8]) -> std::io::Result<bool> {
        let mut filled = 0;
        while filled < buf.len() {
            match reader.read(&mut buf[filled..])? {
                0 if filled == 0 => return Ok(false),
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                n => filled += n,
            }
        }
        Ok(true)
    }

    /// Position on the next data frame, skipping skippable frames.
    fn open_next_frame(&mut self) -> std::io::Result<bool> {
        let Some(mut reader) = self.reader.take() else {
            return Ok(false);
        };
        loop {
            let mut magic = [0u8; 4];
            if !Self::read_exact_or_eof(&mut reader, &mut magic)? {
                return Ok(false);
            }
            if ZSTD_SKIPPABLE_MAGIC.contains(&u32::from_le_bytes(magic)) {
                let mut length = [0u8; 4];
                if !Self::read_exact_or_eof(&mut reader, &mut length)? {
                    return Ok(false);
                }
                let length = u64::from(u32::from_le_bytes(length));
                std::io::copy(&mut std::io::Read::take(&mut reader, length), &mut std::io::sink())?;
                continue;
            }
            let source = std::io::Read::chain(std::io::Cursor::new(magic), reader);
            let decoder = ruzstd::decoding::StreamingDecoder::new(source)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?;
            self.decoder = Some(decoder);
            return Ok(true);
        }
    }
}

impl<R: std::io::Read> std::io::Read for ZstdFrames<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some(decoder) = self.decoder.as_mut() {
                match decoder.read(buf) {
                    Ok(0) => {
                        let decoder = self.decoder.take().expect("decoder present");
                        self.reader = Some(decoder.into_inner().into_inner().1);
                    }
                    Ok(n) => return Ok(n),
                    // Everything decoded so far was already handed out. The
                    // damage is reported once and then reads as the end, so a
                    // reader that skips errors cannot loop forever.
                    Err(error) => {
                        self.decoder = None;
                        return Err(error);
                    }
                }
            }
            if !self.open_next_frame()? {
                return Ok(0);
            }
        }
    }
}
