use session_core::models::project::ProjectEntry;
use session_core::provider::claude::{DeleteLevel, DeleteResult};
use session_core::sources;

#[tauri::command]
pub async fn get_projects(source: String) -> Result<Vec<ProjectEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || sources::get_projects(&source))
        .await
        .map_err(|error| format!("项目列表读取任务失败: {error}"))?
}

#[tauri::command]
pub async fn get_source_locations() -> Result<Vec<sources::SourceLocation>, String> {
    tauri::async_runtime::spawn_blocking(sources::source_locations)
        .await
        .map_err(|error| format!("数据目录读取任务失败: {error}"))
}

#[tauri::command]
pub async fn refresh_projects_cache(source: String) -> Result<Vec<ProjectEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || sources::refresh_projects(&source))
        .await
        .map_err(|error| format!("项目缓存刷新任务失败: {error}"))?
}

#[tauri::command]
pub async fn rebuild_projects_cache(source: String) -> Result<Vec<ProjectEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || sources::rebuild_projects(&source))
        .await
        .map_err(|error| format!("项目缓存重建任务失败: {error}"))?
}

#[tauri::command]
pub async fn delete_project(
    source: String,
    project_id: String,
    level: DeleteLevel,
) -> Result<DeleteResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        sources::delete_project(&source, &project_id, level)
    })
    .await
    .map_err(|error| format!("项目删除任务失败: {error}"))?
}

#[tauri::command]
pub fn set_project_alias(
    source: String,
    project_id: String,
    alias: Option<String>,
) -> Result<(), String> {
    sources::set_project_alias(&source, &project_id, alias)
}
