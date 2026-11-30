use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::Json;
use serde::Deserialize;
use session_core::models::project::ProjectEntry;
use session_core::provider::claude::{DeleteLevel, DeleteResult};
use session_core::sources;

#[derive(Deserialize)]
pub struct ProjectsQuery {
    pub source: String,
    #[serde(default)]
    pub rebuild: bool,
}

pub async fn get_projects(
    Query(params): Query<ProjectsQuery>,
) -> Result<Json<Vec<ProjectEntry>>, (StatusCode, String)> {
    let result = tokio::task::spawn_blocking(move || {
        if params.rebuild {
            sources::rebuild_projects(&params.source)
        } else {
            sources::get_projects(&params.source)
        }
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(result))
}

pub async fn get_source_locations() -> Result<Json<Vec<sources::SourceLocation>>, (StatusCode, String)> {
    let result = tokio::task::spawn_blocking(sources::source_locations)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteProjectQuery {
    pub source: String,
    pub project_id: String,
    #[serde(default = "default_level")]
    pub level: DeleteLevel,
}

fn default_level() -> DeleteLevel {
    DeleteLevel::SessionOnly
}

/// Map a provider error to a status: "not found" → 404, otherwise 500.
fn not_found_or_internal(error: String) -> (StatusCode, String) {
    if error.contains("not found") {
        (StatusCode::NOT_FOUND, error)
    } else {
        (StatusCode::INTERNAL_SERVER_ERROR, error)
    }
}

pub async fn delete_project(
    Query(params): Query<DeleteProjectQuery>,
) -> Result<Json<DeleteResult>, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || {
        sources::delete_project(&params.source, &params.project_id, params.level)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map(Json)
    .map_err(not_found_or_internal)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAliasBody {
    pub source: String,
    pub project_id: String,
    pub alias: Option<String>,
}

pub async fn set_project_alias(
    axum::Json(body): axum::Json<SetAliasBody>,
) -> Result<axum::Json<()>, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || {
        sources::set_project_alias(&body.source, &body.project_id, body.alias)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map(axum::Json)
    .map_err(not_found_or_internal)
}
