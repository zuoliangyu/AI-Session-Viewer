use lru::LruCache;
use parking_lot::Mutex;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use crate::models::message::{DisplayContentBlock, DisplayMessage, PaginatedMessages};

const MESSAGE_CACHE_CAPACITY: usize = 20;
/// Approximate ceiling for the text held by all cached messages. The entry
/// stored last always stays, or paging through one huge session would parse
/// it again for every page.
const MESSAGE_CACHE_MAX_BYTES: usize = 256 * 1024 * 1024;
const WARM_TAIL_PAGES: usize = 4;

/// Messages are shared behind an `Arc` so a cache hit (and the LRU
/// bookkeeping in `put_cache_entry`) is a refcount bump; only the requested
/// page/range is ever copied out.
#[derive(Debug, Clone)]
pub struct CachedMessages {
    signature: FileSignature,
    total: usize,
    range_start: usize,
    messages: Arc<[DisplayMessage]>,
    is_complete: bool,
    bytes: usize,
}

/// Rough heap size of parsed messages: their text plus the structs.
fn approximate_bytes(messages: &[DisplayMessage]) -> usize {
    let text = |value: &Option<String>| value.as_ref().map_or(0, String::len);
    messages
        .iter()
        .map(|message| {
            let blocks: usize = message
                .content
                .iter()
                .map(|block| {
                    std::mem::size_of::<DisplayContentBlock>()
                        + match block {
                            DisplayContentBlock::Text { text } => text.len(),
                            DisplayContentBlock::Thinking { thinking } => thinking.len(),
                            DisplayContentBlock::ToolUse { id, name, input } => {
                                id.len() + name.len() + input.len()
                            }
                            DisplayContentBlock::ToolResult { tool_use_id, content, .. } => {
                                tool_use_id.len() + content.len()
                            }
                            DisplayContentBlock::Reasoning { text } => text.len(),
                            DisplayContentBlock::FunctionCall { name, arguments, call_id } => {
                                name.len() + arguments.len() + call_id.len()
                            }
                            DisplayContentBlock::FunctionCallOutput { call_id, output } => {
                                call_id.len() + output.len()
                            }
                            DisplayContentBlock::Image { .. } => 0,
                        }
                })
                .sum();
            std::mem::size_of::<DisplayMessage>()
                + blocks
                + text(&message.uuid)
                + text(&message.parent_uuid)
                + text(&message.timestamp)
                + text(&message.model)
        })
        .sum()
}

#[derive(Debug, Clone, Copy)]
pub struct PageBounds {
    pub start: usize,
    pub end: usize,
    pub has_more: bool,
}

impl CachedMessages {
    fn full(signature: FileSignature, messages: Arc<[DisplayMessage]>) -> Self {
        let total = messages.len();
        Self::partial(signature, total, 0, messages)
    }

    fn partial(
        signature: FileSignature,
        total: usize,
        range_start: usize,
        messages: Arc<[DisplayMessage]>,
    ) -> Self {
        let is_complete = range_start == 0 && messages.len() == total;
        Self {
            signature,
            total,
            range_start,
            bytes: approximate_bytes(&messages),
            messages,
            is_complete,
        }
    }

    fn to_page(&self, page: usize, page_size: usize, from_end: bool) -> Option<PaginatedMessages> {
        paginate_from_range(
            &self.messages,
            self.total,
            page,
            page_size,
            from_end,
            self.range_start,
        )
    }

    fn should_replace(&self, incoming: &Self) -> bool {
        if self.signature != incoming.signature {
            return true;
        }
        if incoming.is_complete && !self.is_complete {
            return true;
        }
        if self.is_complete {
            return false;
        }

        let self_end = self.range_start.saturating_add(self.messages.len());
        let incoming_end = incoming.range_start.saturating_add(incoming.messages.len());
        incoming.range_start <= self.range_start
            && incoming_end >= self_end
            && (incoming.range_start < self.range_start || incoming_end > self_end)
    }
}

fn global_message_cache() -> &'static Mutex<LruCache<String, CachedMessages>> {
    static MESSAGE_CACHE: OnceLock<Mutex<LruCache<String, CachedMessages>>> = OnceLock::new();
    MESSAGE_CACHE.get_or_init(|| {
        Mutex::new(LruCache::new(
            NonZeroUsize::new(MESSAGE_CACHE_CAPACITY).unwrap(),
        ))
    })
}

fn cache_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn clear_message_cache() {
    global_message_cache().lock().clear();
    crate::navigation::clear_cache();
}

pub fn clear_message_cache_for_path(path: &Path) {
    let key = cache_key(path);
    let _ = global_message_cache().lock().pop(&key);
    crate::navigation::clear_cache_for_path(path);
}

pub fn file_modified_key(path: &Path) -> Result<u64, String> {
    if let Some(key) = crate::provider::antigravity::path_modified_key(path) {
        return Ok(key);
    }
    let modified = std::fs::metadata(path)
        .map_err(|e| format!("Failed to read metadata: {}", e))?
        .modified()
        .map_err(|e| format!("Failed to read modified time: {}", e))?;
    Ok(modified_key_of(modified))
}

fn modified_key_of(modified: std::time::SystemTime) -> u64 {
    let duration = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
    duration
        .as_secs()
        .saturating_mul(1_000_000_000)
        .saturating_add(duration.subsec_nanos() as u64)
}

/// Give a rewritten session its `original` time back, so it keeps its place in
/// the lists, but a moment later: every cache recognizes changes by the
/// [`FileSignature`], and a rewrite can leave the length as it was.
pub(crate) fn restore_time_after_rewrite(path: &Path, original: std::time::SystemTime) {
    // The second step is for file systems that only store (even) seconds.
    for step in [Duration::from_millis(1), Duration::from_secs(2)] {
        let Some(time) = original.checked_add(step) else {
            return;
        };
        let _ = filetime::set_file_mtime(path, filetime::FileTime::from_system_time(time));
        if file_modified_key(path).is_ok_and(|key| key != modified_key_of(original)) {
            return;
        }
    }
}

/// A file's modification time (nanoseconds since the epoch) and length:
/// two equal signatures mean the file is unchanged, including same-second
/// edits and same-length rewrites. Shared by every cache keyed on files.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "camelCase")]
pub struct FileSignature {
    pub modified_key: u64,
    pub len: u64,
}

impl FileSignature {
    pub fn of(path: &Path) -> Option<Self> {
        if let Some(signature) = crate::provider::antigravity::path_file_signature(path) {
            return Some(signature);
        }
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            modified_key: modified_key_of(metadata.modified().ok()?),
            len: metadata.len(),
        })
    }
}

pub fn page_bounds(total: usize, page: usize, page_size: usize, from_end: bool) -> PageBounds {
    if from_end {
        let end = total.saturating_sub(page.saturating_mul(page_size));
        let start = end.saturating_sub(page_size);
        PageBounds {
            start,
            end,
            has_more: start > 0,
        }
    } else {
        let start = page.saturating_mul(page_size);
        let end = start.saturating_add(page_size).min(total);
        PageBounds {
            start,
            end,
            has_more: end < total,
        }
    }
}

pub fn tail_window_len(page: usize, page_size: usize) -> usize {
    let required = page.saturating_add(1).saturating_mul(page_size);
    let warm = page_size.saturating_mul(WARM_TAIL_PAGES);
    required.max(warm)
}

pub fn paginate_from_range(
    messages: &[DisplayMessage],
    total: usize,
    page: usize,
    page_size: usize,
    from_end: bool,
    range_start: usize,
) -> Option<PaginatedMessages> {
    let bounds = page_bounds(total, page, page_size, from_end);
    if bounds.end < bounds.start {
        return None;
    }
    if !messages.is_empty() && bounds.end > bounds.start {
        let range_end = range_start.saturating_add(messages.len());
        if bounds.start < range_start || bounds.end > range_end {
            return None;
        }
    } else if bounds.end > 0 && messages.is_empty() {
        return None;
    }

    let local_start = bounds.start.saturating_sub(range_start);
    let local_end = bounds.end.saturating_sub(range_start);

    Some(PaginatedMessages {
        messages: messages[local_start..local_end].to_vec(),
        total,
        page,
        page_size,
        has_more: bounds.has_more,
    })
}

fn get_cache_entry(path: &Path) -> Result<Option<CachedMessages>, String> {
    let key = cache_key(path);
    let signature = FileSignature::of(path)
        .ok_or_else(|| format!("Failed to read metadata of {}", path.display()))?;
    let mut cache = global_message_cache().lock();

    if let Some(entry) = cache.get(&key).cloned() {
        if entry.signature == signature {
            return Ok(Some(entry));
        }
    }

    let _ = cache.pop(&key);
    Ok(None)
}

fn put_cache_entry(path: &Path, entry: CachedMessages) {
    insert_within(
        &mut global_message_cache().lock(),
        cache_key(path),
        entry,
        MESSAGE_CACHE_MAX_BYTES,
    );
}

/// Insert unless the cached entry is at least as good, then drop the least
/// recently used entries until the cache fits `max_bytes` again.
fn insert_within(
    cache: &mut LruCache<String, CachedMessages>,
    key: String,
    entry: CachedMessages,
    max_bytes: usize,
) {
    if cache.get(&key).is_some_and(|existing| !existing.should_replace(&entry)) {
        return;
    }
    cache.put(key, entry);
    let mut bytes: usize = cache.iter().map(|(_, entry)| entry.bytes).sum();
    while bytes > max_bytes && cache.len() > 1 {
        let Some((_, dropped)) = cache.pop_lru() else { break };
        bytes = bytes.saturating_sub(dropped.bytes);
    }
}

/// Share a complete snapshot with readers without cloning every message or
/// holding the global LRU lock during parsing and search.
pub(crate) fn shared_messages(
    path: &Path,
    parse: impl FnOnce() -> Result<Vec<DisplayMessage>, String>,
) -> Result<Arc<[DisplayMessage]>, String> {
    if let Some(entry) = get_cache_entry(path)?.filter(|entry| entry.is_complete) {
        return Ok(entry.messages);
    }
    let before = FileSignature::of(path).ok_or_else(|| format!("Cannot read {}", path.display()))?;
    let messages: Arc<[DisplayMessage]> = parse()?.into();
    if FileSignature::of(path) != Some(before) {
        return Err("会话文件正在变化，请重试搜索".to_string());
    }
    put_cache_entry(path, CachedMessages::full(before, messages.clone()));
    Ok(messages)
}

pub fn get_cached_full_messages(path: &Path) -> Result<Option<Vec<DisplayMessage>>, String> {
    Ok(get_cache_entry(path)?
        .and_then(|entry| entry.is_complete.then(|| entry.messages.to_vec())))
}

/// Try to satisfy a range request `[start, end)` directly from the cache.
/// Returns `(slice, total)` if the cached entry's range fully contains the
/// requested window. The slice is in absolute index order (i.e. the first
/// element corresponds to message at index `start`).
pub fn get_cached_range(
    path: &Path,
    start: usize,
    end: usize,
) -> Result<Option<(Vec<DisplayMessage>, usize)>, String> {
    if end <= start {
        return Ok(None);
    }
    let entry = match get_cache_entry(path)? {
        Some(e) => e,
        None => return Ok(None),
    };

    let cached_end = entry.range_start.saturating_add(entry.messages.len());
    if start < entry.range_start || end > cached_end {
        return Ok(None);
    }

    let local_start = start - entry.range_start;
    let local_end = end - entry.range_start;
    if local_end > entry.messages.len() {
        return Ok(None);
    }
    let slice = entry.messages[local_start..local_end].to_vec();
    Ok(Some((slice, entry.total)))
}

pub fn get_cached_page(
    path: &Path,
    page: usize,
    page_size: usize,
    from_end: bool,
) -> Result<Option<PaginatedMessages>, String> {
    Ok(get_cache_entry(path)?.and_then(|entry| entry.to_page(page, page_size, from_end)))
}

/// Cache a complete parse. `before` is the file's signature from *before*
/// parsing started: when the file changed meanwhile the result is not cached,
/// so old content is never labelled with the new version.
pub fn store_full_messages_at(path: &Path, before: FileSignature, messages: &[DisplayMessage]) {
    store_partial_messages_at(path, before, messages.len(), 0, messages);
}

/// [`store_full_messages_at`] for the messages from `range_start` on.
pub fn store_partial_messages_at(
    path: &Path,
    before: FileSignature,
    total: usize,
    range_start: usize,
    messages: &[DisplayMessage],
) {
    if FileSignature::of(path) == Some(before) {
        put_cache_entry(
            path,
            CachedMessages::partial(before, total, range_start, Arc::from(messages)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_length_rewrite_changes_the_signature() {
        let path = std::env::temp_dir().join(format!("asv-rewrite-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, "openai").unwrap();
        let before = FileSignature::of(&path).unwrap();
        let time = std::fs::metadata(&path).unwrap().modified().unwrap();

        std::fs::write(&path, "custom").unwrap();
        restore_time_after_rewrite(&path, time);
        let after = FileSignature::of(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(after.len, before.len);
        assert!(after.modified_key > before.modified_key);
        assert!(after.modified_key - before.modified_key <= 2_000_000_000);
    }

    fn message(text: &str) -> DisplayMessage {
        DisplayMessage {
            uuid: None,
            parent_uuid: None,
            role: "user".to_string(),
            timestamp: None,
            model: None,
            content: vec![DisplayContentBlock::Text { text: text.to_string() }],
        }
    }

    #[test]
    fn a_file_changed_while_parsing_is_not_cached() {
        let path = std::env::temp_dir().join(format!("asv-state-{}.jsonl", uuid::Uuid::new_v4()));
        std::fs::write(&path, "one\n").unwrap();
        let before = FileSignature::of(&path).unwrap();
        std::fs::write(&path, "one\ntwo\n").unwrap();
        store_full_messages_at(&path, before, &[message("one")]);
        assert!(get_cached_full_messages(&path).unwrap().is_none());

        let before = FileSignature::of(&path).unwrap();
        store_full_messages_at(&path, before, &[message("one"), message("two")]);
        assert_eq!(get_cached_full_messages(&path).unwrap().unwrap().len(), 2);
        clear_message_cache_for_path(&path);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn the_cache_is_bounded_by_bytes_but_keeps_the_newest_entry() {
        let entry = |size: usize| {
            CachedMessages::full(FileSignature::default(), Arc::from([message(&"x".repeat(size))]))
        };
        let mut cache = LruCache::new(NonZeroUsize::new(20).unwrap());
        insert_within(&mut cache, "a".into(), entry(4_000), 10_000);
        insert_within(&mut cache, "b".into(), entry(4_000), 10_000);
        assert_eq!(cache.len(), 2);
        insert_within(&mut cache, "c".into(), entry(4_000), 10_000);
        assert!(!cache.contains("a"));
        assert!(cache.contains("b") && cache.contains("c"));
        insert_within(&mut cache, "huge".into(), entry(50_000), 10_000);
        assert_eq!(cache.len(), 1);
        assert!(cache.contains("huge"));
    }
}
