use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::Json;
use serde::Deserialize;
use session_core::models::message::{
    PaginatedMessages, QuestionIndexEntry, RangeMessages,
};

use crate::resolve_session_file_path;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagesQuery {
    pub source: String,
    pub file_path: String,
    #[serde(default)]
    pub page: usize,
    #[serde(default = "default_page_size")]
    pub page_size: usize,
    #[serde(default)]
    pub from_end: bool,
}

fn default_page_size() -> usize {
    50
}

pub async fn get_messages(
    Query(params): Query<MessagesQuery>,
) -> Result<Json<PaginatedMessages>, (StatusCode, String)> {
    let source = params.source;
    let resolved_path = resolve_session_file_path(&source, &params.file_path)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let page = params.page;
    let page_size = params.page_size;
    let from_end = params.from_end;

    let result = tokio::task::spawn_blocking(move || {
        session_core::sources::parse_page(&source, &resolved_path, page, page_size, from_end)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagesRangeQuery {
    pub source: String,
    pub file_path: String,
    pub start: usize,
    pub end: usize,
}

/// Load `[start, end)` slice of a session for the windowed message view.
pub async fn get_messages_range(
    Query(params): Query<MessagesRangeQuery>,
) -> Result<Json<RangeMessages>, (StatusCode, String)> {
    let source = params.source;
    let resolved_path = resolve_session_file_path(&source, &params.file_path)
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let start = params.start;
    let end = params.end;

    let result = tokio::task::spawn_blocking(move || {
        session_core::sources::parse_range(&source, &resolved_path, start, end)
    })
    .await
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionIndexQuery {
    pub source: String,
    pub file_path: String,
}

/// Return session-wide user-question metadata without widening the message window.
pub async fn get_question_index(
    Query(params): Query<QuestionIndexQuery>,
) -> Result<Json<Vec<QuestionIndexEntry>>, (StatusCode, String)> {
    let source = params.source;
    let resolved_path = resolve_session_file_path(&source, &params.file_path)
        .map_err(|error| (StatusCode::BAD_REQUEST, error))?;

    let result = tokio::task::spawn_blocking(move || session_core::navigation::question_index(&source, &resolved_path))
    .await
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))?;

    Ok(Json(result))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindRequest {
    source: String,
    file_path: String,
    query: String,
    include_details: bool,
}

pub async fn find_in_session(
    Json(params): Json<FindRequest>,
) -> Result<Json<Vec<session_core::session_find::BlockMatch>>, (StatusCode, String)> {
    let path = resolve_session_file_path(&params.source, &params.file_path)
        .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    tokio::task::spawn_blocking(move || {
        session_core::session_find::find(&params.source, &path, &params.query, params.include_details)
    })
    .await
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    .map(Json)
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageImageQuery {
    pub source: String,
    pub file_path: String,
    pub image_ref: String,
}

/// Fetch one image of a message, only after the user asked for it.
pub async fn get_message_image(
    Query(params): Query<MessageImageQuery>,
) -> Result<Json<session_core::models::message::MessageImage>, (StatusCode, String)> {
    let resolved_path = resolve_session_file_path(&params.source, &params.file_path)
        .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    tokio::task::spawn_blocking(move || {
        session_core::sources::load_message_image(&params.source, &resolved_path, &params.image_ref)
    })
    .await
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    .map(Json)
    .map_err(|error| (StatusCode::UNPROCESSABLE_ENTITY, error))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageLocationQuery {
    pub source: String,
    pub file_path: String,
    pub message_id: String,
}

pub async fn get_message_location(
    Query(params): Query<MessageLocationQuery>,
) -> Result<Json<session_core::navigation::MessageLocation>, (StatusCode, String)> {
    let resolved_path = resolve_session_file_path(&params.source, &params.file_path)
        .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    tokio::task::spawn_blocking(move || {
        session_core::navigation::message_location(&params.source, &resolved_path, &params.message_id)
    })
    .await
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    .map(Json)
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error))
}
