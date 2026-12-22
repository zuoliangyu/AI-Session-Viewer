use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

use crate::provider::common::truncate_ellipsis;

use crate::models::message::{
    base64_decoded_len, ContentBlock, ContentValue, DisplayContentBlock, DisplayMessage,
    MessageImage, PaginatedMessages, RawImageSource, RawRecord,
};
use crate::state::{
    get_cached_full_messages, get_cached_page, paginate_from_range, store_full_messages_at,
    store_partial_messages_at, tail_window_len, FileSignature,
};

/// Line-level markers for record types that never produce display messages.
/// Pre-built so the per-line check doesn't allocate.
const SKIP_TYPE_MARKERS: &[&str] = &[
    "\"type\":\"file-history-snapshot\"",
    "\"type\":\"progress\"",
];

/// Call `visit` with every non-empty line and the byte offset it starts at.
/// Lines that are not UTF-8 are skipped, like any other damaged line.
fn for_each_line(path: &Path, mut visit: impl FnMut(u64, &str)) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("Failed to open file: {}", e))?;
    let mut reader = BufReader::new(file);
    let mut buffer = Vec::new();
    let mut offset = 0u64;
    loop {
        buffer.clear();
        let read = reader
            .read_until(b'\n', &mut buffer)
            .map_err(|e| format!("Failed to read file: {}", e))?;
        if read == 0 {
            return Ok(());
        }
        let start = offset;
        offset += read as u64;
        if let Ok(line) = std::str::from_utf8(&buffer) {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                visit(start, trimmed);
            }
        }
    }
}

/// Parse one line into a record that will be displayed. Every reader (full,
/// tail page, navigation) goes through here, so they always agree on which
/// lines count as messages and therefore on every message index.
fn displayable_record(line: &str) -> Option<RawRecord> {
    if SKIP_TYPE_MARKERS.iter().any(|marker| line.contains(marker)) {
        return None;
    }
    // Cheap gate: only user/assistant records can become a message, so the
    // costly JSON parse is skipped for everything else.
    if !line.contains("\"user\"") && !line.contains("\"assistant\"") {
        return None;
    }
    let mut record: RawRecord = serde_json::from_str(line).ok()?;
    if !record_is_displayable(&record) {
        return None;
    }
    drop_tool_image_payloads(&mut record);
    Some(record)
}

/// Replace base64 payloads inside tool results by their decoded size, so a
/// window of raw records never holds image data. (Top-level image blocks
/// already deserialize to a size only.)
fn drop_tool_image_payloads(record: &mut RawRecord) {
    let Some(message) = record.message.as_mut() else {
        return;
    };
    let ContentValue::Blocks(blocks) = &mut message.content else {
        return;
    };
    for block in blocks {
        let ContentBlock::ToolResult {
            content: Some(serde_json::Value::Array(items)),
            ..
        } = block
        else {
            continue;
        };
        for item in items.iter_mut().filter(|item| is_image_item(item)) {
            if let Some(data) = item.pointer_mut("/source/data") {
                if let Some(size) = data.as_str().map(base64_decoded_len) {
                    *data = serde_json::Value::from(size);
                }
            }
        }
    }
}

fn is_image_item(item: &serde_json::Value) -> bool {
    item.get("type").and_then(|t| t.as_str()) == Some("image")
}

/// Parse a JSONL session file and return paginated display messages.
/// Uses line-level pre-filtering to skip irrelevant record types.
pub fn parse_session_messages(
    path: &Path,
    page: usize,
    page_size: usize,
    from_end: bool,
) -> Result<PaginatedMessages, String> {
    if let Ok(Some(cached)) = get_cached_page(path, page, page_size, from_end) {
        return Ok(cached);
    }

    if from_end {
        return parse_tail_messages(path, page, page_size);
    }

    let all_messages = parse_all_messages(path)?;
    let total = all_messages.len();
    let start = page * page_size;
    let end = (start + page_size).min(total);
    let has_more = end < total;

    let page_messages = if start < total {
        all_messages[start..end].to_vec()
    } else {
        Vec::new()
    };

    Ok(PaginatedMessages {
        messages: page_messages,
        total,
        page,
        page_size,
        has_more,
    })
}

fn parse_tail_messages(
    path: &Path,
    page: usize,
    page_size: usize,
) -> Result<PaginatedMessages, String> {
    let window_len = tail_window_len(page, page_size);
    // Taken before reading: a file that grows meanwhile is not cached.
    let before = FileSignature::of(path);
    // Keep only the tail window as *raw* records. We defer the expensive
    // `convert_content` (to_string_pretty of tool inputs, big tool-result
    // string joins) to the very end, so all but the last `window_len`
    // records skip that work entirely — the common case when opening a long
    // session and only needing the most recent messages.
    let mut tail_records: VecDeque<(u64, RawRecord)> = VecDeque::new();
    let mut total = 0usize;

    for_each_line(path, |offset, line| {
        let Some(record) = displayable_record(line) else {
            return;
        };
        total += 1;
        if tail_records.len() == window_len {
            tail_records.pop_front();
        }
        tail_records.push_back((offset, record));
    })?;

    // Convert only the retained tail window.
    let messages: Vec<DisplayMessage> = tail_records
        .into_iter()
        .filter_map(|(offset, record)| display_message_from_record(record, offset))
        .collect();
    let range_start = total.saturating_sub(messages.len());
    if let Some(before) = before {
        store_partial_messages_at(path, before, total, range_start, &messages);
    }

    paginate_from_range(&messages, total, page, page_size, true, range_start)
        .ok_or_else(|| "Failed to paginate tail messages".to_string())
}

/// Whether a raw record yields a displayed message. Shares `block_is_visible`
/// with `convert_content`, but builds no strings, so it's cheap enough to run
/// over every line while counting `total`.
fn record_is_displayable(record: &RawRecord) -> bool {
    if record.record_type != "user" && record.record_type != "assistant" {
        return false;
    }
    match &record.message {
        Some(msg) => content_produces_block(&msg.content),
        None => false,
    }
}

/// True iff `convert_content` would produce at least one display block.
fn content_produces_block(content: &ContentValue) -> bool {
    match content {
        ContentValue::Text(s) => !s.trim().is_empty(),
        ContentValue::Blocks(blocks) => blocks.iter().any(block_is_visible),
    }
}

/// The single rule for which content blocks are shown: a visible block
/// converts to one or more display blocks, any other to none.
fn block_is_visible(block: &ContentBlock) -> bool {
    match block {
        ContentBlock::Text { text } => !text.trim().is_empty(),
        ContentBlock::Thinking { thinking } => !thinking.trim().is_empty(),
        ContentBlock::ToolUse { .. }
        | ContentBlock::ToolResult { .. }
        | ContentBlock::Image { .. } => true,
        ContentBlock::Unknown => false,
    }
}

/// Whether everything visible in a "user" record is tool output (such records
/// are shown as tool messages). Images inside a tool result belong to it; an
/// image the user attached does not.
fn only_tool_results(content: &ContentValue) -> bool {
    match content {
        ContentValue::Text(_) => false,
        ContentValue::Blocks(blocks) => blocks
            .iter()
            .all(|block| matches!(block, ContentBlock::ToolResult { .. }) || !block_is_visible(block)),
    }
}

/// Load a half-open `[start, end)` slice of messages. Used for the
/// progressive / windowed view in `MessagesPage` so the frontend can grow
/// its loaded window in either direction without going through the
/// page/from_end gymnastics. Falls back to a full parse when the range
/// can't be served from the existing partial cache; `parse_all_messages`
/// memoizes that parse.
pub fn parse_messages_range(
    path: &Path,
    start: usize,
    end: usize,
) -> Result<crate::models::message::RangeMessages, String> {
    if let Ok(Some((slice, total))) = crate::state::get_cached_range(path, start, end) {
        let actual_end = (start + slice.len()).min(total);
        return Ok(crate::models::message::RangeMessages {
            messages: slice,
            total,
            start,
            end: actual_end,
        });
    }

    let all_messages = parse_all_messages(path)?;
    let total = all_messages.len();

    let clamped_start = start.min(total);
    let clamped_end = end.min(total);
    let slice = if clamped_end > clamped_start {
        all_messages[clamped_start..clamped_end].to_vec()
    } else {
        Vec::new()
    };

    Ok(crate::models::message::RangeMessages {
        messages: slice,
        total,
        start: clamped_start,
        end: clamped_end,
    })
}

/// Parse all messages from a JSONL file and memoize them in the message cache.
pub fn parse_all_messages(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    if let Ok(Some(cached)) = get_cached_full_messages(path) {
        return Ok(cached);
    }
    let before = FileSignature::of(path);
    let messages = parse_all_messages_uncached(path)?;
    if let Some(before) = before {
        store_full_messages_at(path, before, &messages);
    }
    Ok(messages)
}

/// Full parse for search: reuse a cached parse but never populate the cache,
/// so scanning many hits can't evict the session the user is viewing.
pub fn parse_all_messages_for_search(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    if let Ok(Some(cached)) = get_cached_full_messages(path) {
        return Ok(cached);
    }
    parse_all_messages_uncached(path)
}

pub(crate) fn parse_all_messages_uncached(path: &Path) -> Result<Vec<DisplayMessage>, String> {
    let mut messages: Vec<DisplayMessage> = Vec::new();
    for_each_line(path, |offset, line| {
        if let Some(message) = displayable_record(line)
            .and_then(|record| display_message_from_record(record, offset))
        {
            messages.push(message);
        }
    })?;
    Ok(messages)
}

/// The message a single transcript line is shown as, if any.
pub(crate) fn display_message_from_line(line: &str) -> Option<DisplayMessage> {
    displayable_record(line.trim()).and_then(|record| display_message_from_record(record, 0))
}

pub(crate) fn parse_navigation_messages(
    path: &Path,
) -> Result<Vec<crate::models::message::NavigationMessage>, String> {
    use crate::models::message::{preview_texts, NavigationMessage};

    let mut messages = Vec::new();
    for_each_line(path, |_, line| {
        let Some(record) = displayable_record(line) else {
            return;
        };
        let Some(message) = record.message else {
            return;
        };
        let (texts, has_tool): (Vec<&str>, bool) = match &message.content {
            ContentValue::Text(text) => (vec![text.as_str()], false),
            ContentValue::Blocks(blocks) => (
                blocks
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect(),
                blocks
                    .iter()
                    .any(|block| matches!(block, ContentBlock::ToolUse { .. })),
            ),
        };
        let role = if message.role == "user" && only_tool_results(&message.content) {
            "tool"
        } else {
            message.role.as_str()
        };
        messages.push(NavigationMessage {
            uuid: record.uuid,
            parent_uuid: record.parent_uuid,
            role: role.to_string(),
            timestamp: record.timestamp,
            model: message.model,
            preview: preview_texts(texts.into_iter(), if role == "user" { 200 } else { 220 }),
            has_tool,
        });
    })?;
    Ok(messages)
}

fn display_message_from_record(record: RawRecord, offset: u64) -> Option<DisplayMessage> {
    if !record_is_displayable(&record) {
        return None;
    }

    let msg = record.message?;
    let role = if msg.role == "user" && only_tool_results(&msg.content) {
        "tool".to_string()
    } else {
        msg.role
    };

    Some(DisplayMessage {
        uuid: record.uuid,
        parent_uuid: record.parent_uuid,
        role,
        timestamp: record.timestamp,
        model: msg.model,
        content: convert_content(&msg.content, offset),
    })
}

// ── Images ──

/// Where an image sits: the byte offset of its line, its content block, and
/// its position inside a tool result (if any). The size guards against a file
/// that was rewritten since the message was listed.
#[derive(Debug, PartialEq, Eq)]
struct ImageLocator {
    offset: u64,
    block: usize,
    item: Option<usize>,
    size: u64,
}

const IMAGE_REF_PREFIX: &str = "claude1";

impl ImageLocator {
    fn encode(&self) -> String {
        let item = self.item.map_or_else(|| "-".to_string(), |item| item.to_string());
        format!(
            "{IMAGE_REF_PREFIX}:{}:{}:{item}:{}",
            self.offset, self.block, self.size
        )
    }

    fn decode(image_ref: &str) -> Option<Self> {
        let mut parts = image_ref.split(':');
        if parts.next()? != IMAGE_REF_PREFIX {
            return None;
        }
        let offset = parts.next()?.parse().ok()?;
        let block = parts.next()?.parse().ok()?;
        let item = match parts.next()? {
            "-" => None,
            item => Some(item.parse().ok()?),
        };
        let size = parts.next()?.parse().ok()?;
        parts.next().is_none().then_some(Self {
            offset,
            block,
            item,
            size,
        })
    }
}

fn image_block(
    media_type: Option<String>,
    size: Option<u64>,
    offset: u64,
    block: usize,
    item: Option<usize>,
) -> DisplayContentBlock {
    let locator = ImageLocator {
        offset,
        block,
        item,
        size: size.unwrap_or(0),
    };
    DisplayContentBlock::image(media_type, size, locator.encode())
}

/// Read one image of a (validated) Claude session file.
pub fn load_image(path: &Path, image_ref: &str) -> Result<MessageImage, String> {
    let changed = || "图片位置已失效，会话文件可能已变化，请刷新后重试".to_string();
    let locator =
        ImageLocator::decode(image_ref).ok_or_else(|| "无效的图片引用".to_string())?;

    let mut file = File::open(path).map_err(|e| format!("Failed to open file: {}", e))?;
    file.seek(SeekFrom::Start(locator.offset))
        .map_err(|e| format!("Failed to read file: {}", e))?;
    let mut line = Vec::new();
    BufReader::new(file)
        .read_until(b'\n', &mut line)
        .map_err(|e| format!("Failed to read file: {}", e))?;
    let record: serde_json::Value = serde_json::from_slice(&line).map_err(|_| changed())?;

    let mut image = record
        .pointer("/message/content")
        .and_then(|content| content.get(locator.block))
        .ok_or_else(changed)?;
    if let Some(item) = locator.item {
        image = image
            .get("content")
            .and_then(|content| content.get(item))
            .ok_or_else(changed)?;
    }
    if !is_image_item(image) {
        return Err(changed());
    }
    let text = |pointer: &str| image.pointer(pointer).and_then(|value| value.as_str());
    let (Some(media_type), Some(data)) = (text("/source/media_type"), text("/source/data")) else {
        return Err(changed());
    };
    if base64_decoded_len(data) != locator.size {
        return Err(changed());
    }
    MessageImage::from_base64(media_type, data)
}

/// Extract the custom title set by CC `/rename` from a JSONL file.
/// Returns the LAST non-empty `customTitle` found.
/// If the last `custom-title` record has an empty `customTitle`, returns None
/// (this represents a "clear alias" intent written by the app).
pub fn extract_custom_title(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);
    let mut last_title: Option<String> = None; // None means "no record yet" or "cleared"

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => continue,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() || !trimmed.contains("\"type\":\"custom-title\"") {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if value.get("type").and_then(|v| v.as_str()) == Some("custom-title") {
                let title = value
                    .get("customTitle")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if title.trim().is_empty() {
                    // Empty = "clear" intent; reset to None
                    last_title = None;
                } else {
                    last_title = Some(title.trim().to_string());
                }
            }
        }
    }

    last_title
}

/// Append a `custom-title` record to a JSONL file.
/// Matches the format written by CC `/rename`.
///
/// - `title = Some("name")` → appends `{"type":"custom-title","customTitle":"name","sessionId":"..."}`
/// - `title = None` or `title = Some("")` → appends `{"type":"custom-title","customTitle":"","sessionId":"..."}`
///   (empty string acts as "clear" signal; `extract_custom_title` will return None next read)
pub fn append_custom_title(
    path: &Path,
    session_id: &str,
    title: Option<&str>,
) -> Result<(), String> {
    use std::io::Write as IoWrite;

    let title_str = title.unwrap_or("").trim();

    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .map_err(|e| format!("Failed to open JSONL for append: {}", e))?;

    let record = serde_json::json!({
        "type": "custom-title",
        "customTitle": title_str,
        "sessionId": session_id,
    });
    writeln!(file, "{}", record)
        .map_err(|e| format!("Failed to write custom-title record: {}", e))?;
    Ok(())
}

/// Extract session metadata (session_id, git_branch, etc.) from the first few lines
pub fn extract_session_metadata(path: &Path) -> Option<(String, Option<String>, Option<String>)> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);

    for line in reader.lines().take(10) {
        let line = match line {
            Ok(l) => l,
            Err(_) => continue,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let record: RawRecord = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(_) => continue,
        };

        if let Some(session_id) = record.session_id {
            return Some((session_id, record.git_branch, record.cwd));
        }
    }
    None
}

fn convert_content(content: &ContentValue, offset: u64) -> Vec<DisplayContentBlock> {
    match content {
        ContentValue::Text(s) => {
            if s.trim().is_empty() {
                Vec::new()
            } else {
                vec![DisplayContentBlock::Text { text: s.clone() }]
            }
        }
        ContentValue::Blocks(blocks) => {
            let mut result = Vec::new();
            // The raw index is kept: it is part of an image's locator.
            for (block_index, block) in blocks.iter().enumerate() {
                if !block_is_visible(block) {
                    continue;
                }
                match block {
                    ContentBlock::Text { text } => {
                        result.push(DisplayContentBlock::Text { text: text.clone() });
                    }
                    ContentBlock::Thinking { thinking } => {
                        result.push(DisplayContentBlock::Thinking {
                            thinking: thinking.clone(),
                        });
                    }
                    ContentBlock::ToolUse { id, name, input } => {
                        let input_str = serde_json::to_string_pretty(input)
                            .unwrap_or_else(|_| input.to_string());
                        result.push(DisplayContentBlock::ToolUse {
                            id: id.clone(),
                            name: name.clone(),
                            input: input_str,
                        });
                    }
                    ContentBlock::Image { source } => {
                        let (media_type, size) = match source {
                            Some(RawImageSource::Known { media_type, data }) => {
                                (media_type.clone(), data.map(|size| size.0))
                            }
                            _ => (None, None),
                        };
                        result.push(image_block(media_type, size, offset, block_index, None));
                    }
                    ContentBlock::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } => {
                        let mut images = Vec::new();
                        let content_str = match content {
                            Some(v) => match v {
                                serde_json::Value::String(s) => s.clone(),
                                serde_json::Value::Array(arr) => {
                                    // tool_result content can be an array of content blocks
                                    let mut parts = Vec::new();
                                    for (item_index, item) in arr.iter().enumerate() {
                                        if is_image_item(item) {
                                            images.push(image_block(
                                                item.pointer("/source/media_type")
                                                    .and_then(|t| t.as_str())
                                                    .map(str::to_string),
                                                item.pointer("/source/data")
                                                    .and_then(|size| size.as_u64()),
                                                offset,
                                                block_index,
                                                Some(item_index),
                                            ));
                                        } else if let Some(text) =
                                            item.get("text").and_then(|t| t.as_str())
                                        {
                                            parts.push(text.to_string());
                                        }
                                    }
                                    parts.join("\n")
                                }
                                _ => serde_json::to_string_pretty(v)
                                    .unwrap_or_else(|_| v.to_string()),
                            },
                            None => String::new(),
                        };
                        result.push(DisplayContentBlock::ToolResult {
                            tool_use_id: tool_use_id.clone(),
                            content: content_str,
                            is_error: is_error.unwrap_or(false),
                        });
                        result.append(&mut images);
                    }
                    ContentBlock::Unknown => {}
                }
            }
            result
        }
    }
}

// ── Single-pass session file scanner ──

/// Result of a single-pass scan of a JSONL session file.
#[derive(Debug)]
pub struct SessionFileScan {
    pub first_prompt: Option<String>,
    pub custom_title: Option<String>,
    pub git_branch: Option<String>,
    pub project_path: Option<String>,
    pub message_count: u32,
    pub has_messages: bool,
    /// `true` only when a **non-last** line fails JSON parsing.
    /// A truncated final line (common after SIGKILL) is silently ignored.
    pub is_corrupt: bool,
}

/// Scan a JSONL session file in a single pass, extracting all metadata needed
/// for session list display.
///
/// Returns `None` only if the file cannot be opened.
pub fn scan_session_file_once(path: &Path) -> Option<SessionFileScan> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);

    let mut scan = SessionFileScan {
        first_prompt: None,
        custom_title: None,
        git_branch: None,
        project_path: None,
        message_count: 0,
        has_messages: false,
        is_corrupt: false,
    };

    let mut metadata_done = false;

    // Sliding-window approach: hold `prev` so we always know if the line
    // being processed is the last one (to avoid marking truncated tails as Corrupt).
    let mut prev: Option<String> = None;

    let process =
        |trimmed: &str, is_last: bool, scan: &mut SessionFileScan, metadata_done: &mut bool| {
            if trimmed.is_empty() {
                return;
            }

            let want_meta = !*metadata_done;
            let want_user = trimmed.contains("\"type\":\"user\"");
            let want_assistant = trimmed.contains("\"type\":\"assistant\"");
            let want_title = trimmed.contains("\"type\":\"custom-title\"");

            if !want_meta && !want_user && !want_assistant && !want_title {
                return;
            }

            let value: serde_json::Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(_) => {
                    if !is_last {
                        scan.is_corrupt = true;
                    }
                    return;
                }
            };

            let record_type = value.get("type").and_then(|t| t.as_str()).unwrap_or("");

            if want_meta {
                if value.get("sessionId").and_then(|v| v.as_str()).is_some() {
                    *metadata_done = true;
                }
                if scan.git_branch.is_none() {
                    scan.git_branch = value
                        .get("gitBranch")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string());
                }
                if scan.project_path.is_none() {
                    scan.project_path = value
                        .get("cwd")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string());
                }
            }

            match record_type {
                "user" => {
                    scan.message_count += 1;
                    scan.has_messages = true;
                    if scan.first_prompt.is_none() {
                        if let Some(msg) = value.get("message") {
                            if msg.get("role").and_then(|r| r.as_str()) == Some("user") {
                                if let Some(text) =
                                    extract_first_text_from_json_content(msg.get("content"))
                                {
                                    scan.first_prompt = Some(truncate_ellipsis(&text, 200));
                                }
                            }
                        }
                    }
                }
                "assistant" => {
                    scan.message_count += 1;
                    scan.has_messages = true;
                }
                "custom-title" => {
                    let title = value
                        .get("customTitle")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if title.is_empty() {
                        scan.custom_title = None;
                    } else {
                        scan.custom_title = Some(title);
                    }
                }
                _ => {}
            }
        };

    for line_result in reader.lines() {
        let line = match line_result {
            Ok(l) => l,
            Err(_) => continue,
        };
        let trimmed = line.trim().to_string();

        // Flush previous line as "not last"
        if let Some(p) = prev.take() {
            process(&p, false, &mut scan, &mut metadata_done);
        }

        if !trimmed.is_empty() {
            prev = Some(trimmed);
        }
    }

    // Flush the final line as "last" (truncated JSON is not corruption)
    if let Some(p) = prev {
        process(&p, true, &mut scan, &mut metadata_done);
    }

    Some(scan)
}

/// Extract the first non-empty text string from a JSON content field.
/// Handles both plain string content and content block arrays.
fn extract_first_text_from_json_content(content: Option<&serde_json::Value>) -> Option<String> {
    let content = content?;
    match content {
        serde_json::Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        serde_json::Value::Array(arr) => {
            for item in arr {
                if item.get("type").and_then(|t| t.as_str()) == Some("text") {
                    if let Some(text) = item.get("text").and_then(|t| t.as_str()) {
                        if !text.trim().is_empty() {
                            return Some(text.to_string());
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Fixture(std::path::PathBuf);

    impl Fixture {
        fn new(content: &[u8]) -> Self {
            let path =
                std::env::temp_dir().join(format!("asv-jsonl-{}.jsonl", uuid::Uuid::new_v4()));
            std::fs::write(&path, content).unwrap();
            Self(path)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            crate::state::clear_message_cache_for_path(&self.0);
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn image(data: &str) -> serde_json::Value {
        json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}})
    }

    fn user(uuid: String, content: serde_json::Value) -> String {
        json!({"type":"user","uuid":uuid,"message":{"role":"user","content":content}}).to_string()
    }

    /// Rows that show, rows that don't, and damaged ones, repeated past the
    /// cached tail window.
    fn mixed_session() -> Vec<u8> {
        let mut bytes = Vec::new();
        for round in 0..30 {
            let rows = [
                user(format!("text-{round}"), json!(format!("问题 {round}"))),
                user(format!("empty-{round}"), json!("  ")),
                user(format!("empty-blocks-{round}"), json!([{"type":"text","text":""}, {"type":"future"}])),
                "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"cut".to_string(),
                String::new(),
                json!({"type":"file-history-snapshot","messageId":"x"}).to_string(),
                user(format!("image-{round}"), json!([image("QUJD")])),
                json!({"type":"assistant","uuid":format!("call-{round}"),"message":{"role":"assistant","model":"m","content":[
                    {"type":"thinking","thinking":""},
                    {"type":"tool_use","id":"call","name":"Read","input":{"file_path":"a.png"}}
                ]}}).to_string(),
                user(format!("result-{round}"), json!([
                    {"type":"tool_result","tool_use_id":"call","content":[{"type":"text","text":"done"}, image("QUI=")]}
                ])),
                user(format!("odd-image-{round}"), json!([{"type":"image","source":"unexpected"}])),
                json!({"type":"summary","summary":"\"user\""}).to_string(),
            ];
            for row in rows {
                bytes.extend_from_slice(row.as_bytes());
                bytes.push(b'\n');
            }
            bytes.extend_from_slice(b"{\"type\":\"user\",\"bad\":\"\xff\xfe\"}\n");
        }
        bytes
    }

    fn as_json(messages: &[DisplayMessage]) -> serde_json::Value {
        serde_json::to_value(messages).unwrap()
    }

    #[test]
    fn tail_pages_concatenate_to_the_full_parse() {
        let fixture = Fixture::new(&mixed_session());
        let all = parse_all_messages_uncached(&fixture.0).unwrap();
        assert_eq!(all.len(), 30 * 5);
        assert_eq!(parse_navigation_messages(&fixture.0).unwrap().len(), all.len());

        for page_size in [1, 7, 50, 1000] {
            let mut joined: Vec<DisplayMessage> = Vec::new();
            for page in 0.. {
                // Every page is parsed from the file, not from a wider cache.
                crate::state::clear_message_cache_for_path(&fixture.0);
                let part = parse_session_messages(&fixture.0, page, page_size, true).unwrap();
                assert_eq!(part.total, all.len());
                let mut messages = part.messages;
                messages.append(&mut joined);
                joined = messages;
                if !part.has_more {
                    break;
                }
            }
            assert_eq!(as_json(&joined), as_json(&all), "page size {page_size}");
        }
    }

    #[test]
    fn images_become_placeholders_with_the_right_role() {
        let fixture = Fixture::new(&mixed_session());
        let all = parse_all_messages_uncached(&fixture.0).unwrap();

        assert_eq!(all[1].role, "user");
        assert!(matches!(
            &all[1].content[..],
            [DisplayContentBlock::Image { media_type: Some(media_type), byte_size: Some(3), image_ref: Some(_) }]
                if media_type == "image/png"
        ));
        assert_eq!(all[3].role, "tool");
        assert!(matches!(
            &all[3].content[..],
            [
                DisplayContentBlock::ToolResult { content, .. },
                DisplayContentBlock::Image { byte_size: Some(2), image_ref: Some(_), .. }
            ] if content == "done"
        ));
        // An unknown source still shows, without an offer to load it.
        assert!(matches!(
            &all[4].content[..],
            [DisplayContentBlock::Image { media_type: None, byte_size: None, image_ref: None }]
        ));
        assert!(!as_json(&all).to_string().contains("QUJD"));
    }

    #[test]
    fn load_image_returns_the_referenced_payload_only() {
        let fixture = Fixture::new(&mixed_session());
        let all = parse_all_messages_uncached(&fixture.0).unwrap();
        let reference = |message: &DisplayMessage| {
            message
                .content
                .iter()
                .find_map(|block| match block {
                    DisplayContentBlock::Image { image_ref, .. } => image_ref.clone(),
                    _ => None,
                })
                .unwrap()
        };
        for message in [&all[1], &all[146]] {
            let image = load_image(&fixture.0, &reference(message)).unwrap();
            assert_eq!(image.media_type, "image/png");
            assert_eq!(image.data_base64, "QUJD");
        }
        let nested = load_image(&fixture.0, &reference(&all[148])).unwrap();
        assert_eq!(nested.data_base64, "QUI=");

        for invalid in ["", "claude1:0:0:-:3", "claude1:999999999:0:-:3", "claude1:x:0:-:3", "other:0:0:-:3"] {
            assert!(load_image(&fixture.0, invalid).is_err(), "{invalid}");
        }
        // The file was rewritten: the reference no longer matches.
        let stale = reference(&all[146]);
        std::fs::write(&fixture.0, user("new".into(), json!("text"))).unwrap();
        assert!(load_image(&fixture.0, &stale).is_err());
    }

    #[test]
    fn image_locators_round_trip() {
        for item in [None, Some(4)] {
            let locator = ImageLocator { offset: 1234, block: 2, item, size: 99 };
            assert_eq!(ImageLocator::decode(&locator.encode()), Some(locator));
        }
        assert_eq!(ImageLocator::decode("claude1:1:2:-:3:4"), None);
    }
}

