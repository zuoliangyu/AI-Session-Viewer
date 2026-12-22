use axum::http::StatusCode;
use axum::response::Json;
use serde::Deserialize;
use session_core::usage_ledger::{self, UsageLedgerStatus};

type StatusResponse = Result<Json<UsageLedgerStatus>, (StatusCode, String)>;

async fn run(
    operation: impl FnOnce() -> Result<UsageLedgerStatus, String> + Send + 'static,
) -> StatusResponse {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

pub async fn get_status() -> StatusResponse {
    run(|| Ok(usage_ledger::status())).await
}

#[derive(Deserialize)]
pub struct DeleteWithSessionBody {
    pub enabled: bool,
}

/// Whether deleting a session also deletes its recorded usage.
pub async fn set_delete_with_session(Json(body): Json<DeleteWithSessionBody>) -> StatusResponse {
    run(move || usage_ledger::set_delete_with_session(body.enabled)).await
}

pub async fn clear_deleted() -> StatusResponse {
    run(usage_ledger::clear_deleted).await
}
