use session_core::search_index::{self, SearchIndexStatus};

/// Runs a blocking index operation off the UI thread.
async fn run(
    operation: impl FnOnce() -> Result<SearchIndexStatus, String> + Send + 'static,
) -> Result<SearchIndexStatus, String> {
    tauri::async_runtime::spawn_blocking(operation)
        .await
        .map_err(|error| format!("搜索索引任务失败: {error}"))?
}

#[tauri::command]
pub async fn get_search_index_status() -> Result<SearchIndexStatus, String> {
    run(|| Ok(search_index::status())).await
}

#[tauri::command]
pub async fn set_search_index_enabled(enabled: bool) -> Result<SearchIndexStatus, String> {
    run(move || search_index::set_enabled(enabled)).await
}

#[tauri::command]
pub async fn rebuild_search_index() -> Result<SearchIndexStatus, String> {
    run(search_index::rebuild).await
}

#[tauri::command]
pub async fn clear_search_index() -> Result<SearchIndexStatus, String> {
    run(search_index::clear).await
}
