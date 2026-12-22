use std::path::Path;
use std::time::Instant;

use serde_json::json;
use session_core::models::message::{
    PaginatedMessages, QuestionIndexEntry, RangeMessages,
};
use session_core::paths::validate_session_file;

use super::perf;

#[tauri::command]
pub async fn get_messages(
    source: String,
    file_path: String,
    page: usize,
    page_size: usize,
    from_end: Option<bool>,
) -> Result<PaginatedMessages, String> {
    let path = validate_session_file(&source, &file_path)?;
    let file_path = path.to_string_lossy().into_owned();

    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("unknown")
        .to_string();
    let source_for_parse = source.clone();
    let from_end = from_end.unwrap_or(false);
    let started = Instant::now();
    let result = tauri::async_runtime::spawn_blocking(move || {
        session_core::sources::parse_page(
            &source_for_parse,
            Path::new(&file_path),
            page,
            page_size,
            from_end,
        )
    })
    .await
    .map_err(|error| format!("消息解析任务失败: {error}"))?;

    if perf::enabled() {
        let duration_ms = started.elapsed().as_secs_f64() * 1_000.0;
        match &result {
            Ok(messages) => perf::emit_backend(
                "messages.backend_parse",
                duration_ms,
                json!({
                    "source": source,
                    "fileName": file_name,
                    "page": page,
                    "pageSize": page_size,
                    "fromEnd": from_end,
                    "messages": messages.messages.len(),
                    "total": messages.total,
                    "hasMore": messages.has_more,
                }),
            ),
            Err(error) => perf::emit_backend(
                "messages.backend_error",
                duration_ms,
                json!({
                    "source": source,
                    "fileName": file_name,
                    "page": page,
                    "pageSize": page_size,
                    "fromEnd": from_end,
                    "errorType": if error.is_empty() { "empty" } else { "parse" },
                }),
            ),
        }
    }

    result
}

/// Load `[start, end)` of messages. Used by the progressive (windowed)
/// view to grow the loaded range in either direction without going through
/// the page/from_end gymnastics.
#[tauri::command]
pub async fn get_messages_range(
    source: String,
    file_path: String,
    start: usize,
    end: usize,
) -> Result<RangeMessages, String> {
    let path = validate_session_file(&source, &file_path)?;
    let file_path = path.to_string_lossy().into_owned();

    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("unknown")
        .to_string();
    let source_for_parse = source.clone();
    let started = Instant::now();
    let result = tauri::async_runtime::spawn_blocking(move || {
        session_core::sources::parse_range(&source_for_parse, Path::new(&file_path), start, end)
    })
    .await
    .map_err(|error| format!("消息区间解析任务失败: {error}"))?;

    if perf::enabled() {
        let duration_ms = started.elapsed().as_secs_f64() * 1_000.0;
        match &result {
            Ok(messages) => perf::emit_backend(
                "messages.range_backend_parse",
                duration_ms,
                json!({
                    "source": source,
                    "fileName": file_name,
                    "requestedStart": start,
                    "requestedEnd": end,
                    "start": messages.start,
                    "end": messages.end,
                    "messages": messages.messages.len(),
                    "total": messages.total,
                }),
            ),
            Err(error) => perf::emit_backend(
                "messages.range_backend_error",
                duration_ms,
                json!({
                    "source": source,
                    "fileName": file_name,
                    "requestedStart": start,
                    "requestedEnd": end,
                    "errorType": if error.is_empty() { "empty" } else { "parse" },
                }),
            ),
        }
    }

    result
}

/// Return lightweight user-question metadata for the whole session. The
/// transcript itself remains windowed through `get_messages_range`.
#[tauri::command]
pub async fn get_question_index(
    source: String,
    file_path: String,
) -> Result<Vec<QuestionIndexEntry>, String> {
    let path = validate_session_file(&source, &file_path)?;
    tauri::async_runtime::spawn_blocking(move || session_core::navigation::question_index(&source, &path))
    .await
    .map_err(|error| format!("提问目录解析任务失败: {error}"))?
}

#[tauri::command]
pub async fn find_in_session(
    source: String,
    file_path: String,
    query: String,
    include_details: bool,
) -> Result<Vec<session_core::session_find::BlockMatch>, String> {
    let path = validate_session_file(&source, &file_path)?;
    tauri::async_runtime::spawn_blocking(move || {
        session_core::session_find::find(&source, &path, &query, include_details)
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Fetch one image of a message, only after the user asked for it.
#[tauri::command]
pub async fn get_message_image(
    source: String,
    file_path: String,
    image_ref: String,
) -> Result<session_core::models::message::MessageImage, String> {
    let path = validate_session_file(&source, &file_path)?;
    tauri::async_runtime::spawn_blocking(move || {
        session_core::sources::load_message_image(&source, &path, &image_ref)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn get_message_location(
    source: String,
    file_path: String,
    message_id: String,
) -> Result<session_core::navigation::MessageLocation, String> {
    let path = validate_session_file(&source, &file_path)?;
    tauri::async_runtime::spawn_blocking(move || {
        session_core::navigation::message_location(&source, &path, &message_id)
    })
    .await
    .map_err(|error| format!("消息位置解析任务失败: {error}"))?
}
