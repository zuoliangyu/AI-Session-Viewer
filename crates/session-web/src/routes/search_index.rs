use axum::http::StatusCode;
use axum::response::Json;
use serde::Deserialize;
use session_core::search_index::{self, SearchIndexStatus};

type StatusResponse = Result<Json<SearchIndexStatus>, (StatusCode, String)>;

async fn run(
    operation: impl FnOnce() -> Result<SearchIndexStatus, String> + Send + 'static,
) -> StatusResponse {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

pub async fn get_search_index_status() -> StatusResponse {
    run(|| Ok(search_index::status())).await
}

#[derive(Deserialize)]
pub struct EnabledBody {
    pub enabled: bool,
}

pub async fn set_search_index_enabled(Json(body): Json<EnabledBody>) -> StatusResponse {
    run(move || search_index::set_enabled(body.enabled)).await
}

pub async fn rebuild_search_index() -> StatusResponse {
    run(search_index::rebuild).await
}

pub async fn clear_search_index() -> StatusResponse {
    run(search_index::clear).await
}
