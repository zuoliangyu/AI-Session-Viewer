use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::Json;
use serde::Deserialize;
use session_core::search::{
    SearchRequest, SearchResponse, SearchScope, SearchTicket, SEARCH_CANCELLED,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchQuery {
    pub source: String,
    pub query: String,
    #[serde(default = "default_max_results")]
    pub max_results: usize,
    #[serde(default)]
    pub scope: Option<String>,
    /// A JSON array of strings; tags may contain any character.
    #[serde(default)]
    pub tags: Option<String>,
    /// Random id of the browser page. A newer `sequence` of the same page
    /// stops its older searches; other clients are never affected.
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub sequence: u64,
}

fn default_max_results() -> usize {
    50
}

pub async fn global_search(
    Query(params): Query<SearchQuery>,
) -> Result<Json<SearchResponse>, (StatusCode, String)> {
    let tags: Vec<String> = match params.tags.as_deref().filter(|tags| !tags.is_empty()) {
        Some(tags) => serde_json::from_str(tags)
            .map_err(|_| (StatusCode::BAD_REQUEST, "Invalid tags parameter".to_string()))?,
        None => Vec::new(),
    };
    // Registered before queueing, so a waiting older search stops at once.
    let ticket = SearchTicket::begin(params.client_id.as_deref(), params.sequence);
    let request = SearchRequest {
        source: params.source,
        query: params.query,
        max_results: params.max_results,
        scope: SearchScope::from_query(params.scope.as_deref().unwrap_or("all")),
        tags,
    };

    tokio::task::spawn_blocking(move || session_core::search::global_search(&request, &ticket))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
        .map_err(|e| {
            let status = if e == SEARCH_CANCELLED {
                StatusCode::CONFLICT
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (status, e)
        })
}
