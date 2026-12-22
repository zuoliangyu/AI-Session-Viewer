use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::Json;
use serde::Deserialize;
use session_core::metadata;
use session_core::models::session::SessionIndexEntry;
use session_core::sources::{self, SessionListing, Source};

pub async fn fork_session(
    Json(request): Json<session_core::fork::ForkRequest>,
) -> Result<Json<session_core::fork::ForkResult>, (StatusCode, String)> {
    session_core::fork::fork_session(request)
        .await
        .map(Json)
        .map_err(|error| (StatusCode::BAD_REQUEST, error))
}

pub async fn repair_session_thinking(
    Json(request): Json<session_core::repair::ThinkingRepairRequest>,
) -> Result<Json<session_core::repair::ThinkingRepairReport>, (StatusCode, String)> {
    session_core::repair::repair_thinking(request)
        .await
        .map(Json)
        .map_err(|error| (StatusCode::BAD_REQUEST, error))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionsQuery {
    pub source: String,
    pub project_id: String,
    /// Pick up changes on disk instead of answering from the cached list.
    #[serde(default)]
    pub refresh: bool,
}

async fn list_sessions(
    params: SessionsQuery,
    listing: SessionListing,
) -> Result<Json<Vec<SessionIndexEntry>>, (StatusCode, String)> {
    // Reject unknown sources and invalid Claude project ids as bad requests;
    // anything failing after that is a server-side read error.
    let source = Source::parse(&params.source).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    if source == Source::Claude {
        session_core::paths::resolve_claude_project_dir(&params.project_id)
            .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    }
    tokio::task::spawn_blocking(move || {
        sources::list_sessions(&params.source, &params.project_id, listing)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map(Json)
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

pub async fn get_sessions(
    Query(params): Query<SessionsQuery>,
) -> Result<Json<Vec<SessionIndexEntry>>, (StatusCode, String)> {
    let listing = if params.refresh {
        SessionListing::Refreshed
    } else {
        SessionListing::Current
    };
    list_sessions(params, listing).await
}

pub async fn get_invalid_sessions(
    Query(params): Query<SessionsQuery>,
) -> Result<Json<Vec<SessionIndexEntry>>, (StatusCode, String)> {
    list_sessions(params, SessionListing::Invalid).await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteQuery {
    pub file_path: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
    /// Bulk cleanup of empty sessions: refuse if the session has messages by
    /// now. Older clients don't send it.
    #[serde(default)]
    pub only_if_empty: bool,
}

/// Recoverable recycle-bin delete (same as desktop). The file must belong to
/// the given project and session id when those are provided.
pub async fn delete_session(
    Query(params): Query<DeleteQuery>,
) -> Result<Json<()>, (StatusCode, String)> {
    let source = params
        .source
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "source is required".to_string()))?;
    tokio::task::spawn_blocking(move || {
        sources::delete_session(
            &source,
            &params.file_path,
            params.project_id.as_deref(),
            params.session_id.as_deref(),
            params.only_if_empty,
        )
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map(Json)
    .map_err(|e| (StatusCode::BAD_REQUEST, e))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMetaBody {
    pub source: String,
    pub project_id: String,
    pub session_id: String,
    pub alias: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub file_path: Option<String>,
}

pub async fn update_session_meta(
    Json(body): Json<UpdateMetaBody>,
) -> Result<Json<()>, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || {
        sources::update_session_meta(
            &body.source,
            &body.project_id,
            &body.session_id,
            body.alias,
            body.tags,
            body.file_path.as_deref(),
        )
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map(Json)
    .map_err(|e| (StatusCode::BAD_REQUEST, e))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameChatBody {
    pub source: String,
    pub project_path: String,
    pub session_id: String,
    pub alias: Option<String>,
}

pub async fn rename_chat_session(
    Json(body): Json<RenameChatBody>,
) -> Result<Json<()>, (StatusCode, String)> {
    tokio::task::spawn_blocking(move || {
        sources::rename_chat_session(
            &body.source,
            &body.project_path,
            &body.session_id,
            body.alias.as_deref(),
        )
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map(Json)
    .map_err(|e| (StatusCode::BAD_REQUEST, e))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagsQuery {
    pub source: String,
    pub project_id: String,
}

pub async fn get_all_tags(
    Query(params): Query<TagsQuery>,
) -> Result<Json<Vec<String>>, (StatusCode, String)> {
    let source = params.source;
    let project_id = params.project_id;
    let tags = tokio::task::spawn_blocking(move || metadata::get_all_tags(&source, &project_id))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(tags))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrossTagsQuery {
    pub source: String,
}

pub async fn get_cross_project_tags(
    Query(params): Query<CrossTagsQuery>,
) -> Result<Json<std::collections::HashMap<String, Vec<String>>>, (StatusCode, String)> {
    let source = params.source;
    let result = tokio::task::spawn_blocking(move || metadata::get_all_cross_project_tags(&source))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    Ok(Json(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_query_flags_default_to_off_for_older_clients() {
        let list = |query: &str| {
            let uri = format!("/api/sessions?source=claude&projectId=p{query}");
            Query::<SessionsQuery>::try_from_uri(&uri.parse().unwrap())
                .unwrap()
                .0
                .refresh
        };
        assert!(!list(""));
        assert!(list("&refresh=true"));

        let delete = |query: &str| {
            let uri = format!("/api/sessions?source=claude&filePath=a.jsonl{query}");
            Query::<DeleteQuery>::try_from_uri(&uri.parse().unwrap())
                .unwrap()
                .0
                .only_if_empty
        };
        assert!(!delete(""));
        assert!(!delete("&onlyIfEmpty=false"));
        assert!(delete("&onlyIfEmpty=true"));
    }
}
