use session_core::metadata;
use session_core::models::session::SessionIndexEntry;
use session_core::repair::{ThinkingRepairMode, ThinkingRepairReport, ThinkingRepairRequest};
use session_core::sources::{self, SessionListing};

/// Preview (`apply = false`) or apply removal of thinking blocks that break
/// resuming a Claude session through another provider.
#[tauri::command]
pub async fn repair_session_thinking(
    source: String,
    file_path: String,
    mode: ThinkingRepairMode,
    apply: bool,
) -> Result<ThinkingRepairReport, String> {
    session_core::repair::repair_thinking(ThinkingRepairRequest {
        source,
        file_path,
        mode,
        apply,
    })
    .await
}

async fn list_sessions(
    source: String,
    project_id: String,
    listing: SessionListing,
    task: &'static str,
) -> Result<Vec<SessionIndexEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        sources::list_sessions(&source, &project_id, listing)
    })
    .await
    .map_err(|error| format!("{task}: {error}"))?
}

#[tauri::command]
pub async fn get_sessions(
    source: String,
    project_id: String,
) -> Result<Vec<SessionIndexEntry>, String> {
    list_sessions(source, project_id, SessionListing::Current, "会话列表读取任务失败").await
}

#[tauri::command]
pub async fn refresh_sessions_cache(
    source: String,
    project_id: String,
) -> Result<Vec<SessionIndexEntry>, String> {
    list_sessions(source, project_id, SessionListing::Refreshed, "会话缓存刷新任务失败").await
}

#[tauri::command]
pub async fn get_invalid_sessions(
    source: String,
    project_id: String,
) -> Result<Vec<SessionIndexEntry>, String> {
    list_sessions(source, project_id, SessionListing::Invalid, "无效会话读取任务失败").await
}

/// Move a session to the recycle bin. The path must be an actual session of
/// the source's root and belong to the given project and session id, so an
/// IPC caller can't hand us e.g. `~/.ssh/id_rsa`.
///
/// `only_if_empty` (bulk cleanup of empty sessions) re-checks the file and
/// refuses to delete a session that has messages by now.
#[tauri::command]
pub async fn delete_session(
    file_path: String,
    source: String,
    project_id: String,
    session_id: String,
    only_if_empty: Option<bool>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        metadata::validate_session_id(&session_id)?;
        sources::delete_session(
            &source,
            &file_path,
            Some(&project_id),
            Some(&session_id),
            only_if_empty.unwrap_or(false),
        )
    })
    .await
    .map_err(|error| format!("会话删除任务失败: {error}"))?
}

#[tauri::command(async)]
pub fn update_session_meta(
    source: String,
    project_id: String,
    session_id: String,
    alias: Option<String>,
    tags: Vec<String>,
    file_path: Option<String>,
) -> Result<(), String> {
    sources::update_session_meta(
        &source,
        &project_id,
        &session_id,
        alias,
        tags,
        file_path.as_deref(),
    )
}

#[tauri::command(async)]
pub fn rename_chat_session(
    source: String,
    project_path: String,
    session_id: String,
    alias: Option<String>,
) -> Result<(), String> {
    sources::rename_chat_session(&source, &project_path, &session_id, alias.as_deref())
}

#[tauri::command(async)]
pub fn get_all_tags(source: String, project_id: String) -> Result<Vec<String>, String> {
    Ok(metadata::get_all_tags(&source, &project_id))
}

#[tauri::command(async)]
pub fn get_cross_project_tags(
    source: String,
) -> Result<std::collections::HashMap<String, Vec<String>>, String> {
    Ok(metadata::get_all_cross_project_tags(&source))
}
