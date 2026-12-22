use session_core::usage_ledger::{self, UsageLedgerStatus};

async fn run(
    operation: impl FnOnce() -> Result<UsageLedgerStatus, String> + Send + 'static,
) -> Result<UsageLedgerStatus, String> {
    tauri::async_runtime::spawn_blocking(operation)
        .await
        .map_err(|error| format!("用量账本任务失败: {error}"))?
}

#[tauri::command]
pub async fn get_usage_ledger_status() -> Result<UsageLedgerStatus, String> {
    run(|| Ok(usage_ledger::status())).await
}

/// Whether deleting a session also deletes its recorded usage.
#[tauri::command]
pub async fn set_usage_ledger_delete_with_session(
    enabled: bool,
) -> Result<UsageLedgerStatus, String> {
    run(move || usage_ledger::set_delete_with_session(enabled)).await
}

#[tauri::command]
pub async fn clear_deleted_usage() -> Result<UsageLedgerStatus, String> {
    run(usage_ledger::clear_deleted).await
}
