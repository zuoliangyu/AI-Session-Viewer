use session_core::search::{SearchRequest, SearchResponse, SearchScope, SearchTicket};

/// `client_id` 与递增的 `sequence` 让同一窗口的新搜索停止旧搜索。
#[tauri::command(async)]
pub fn global_search(
    source: String,
    query: String,
    max_results: usize,
    scope: Option<String>,
    tags: Option<Vec<String>>,
    client_id: Option<String>,
    sequence: Option<u64>,
) -> Result<SearchResponse, String> {
    let ticket = SearchTicket::begin(client_id.as_deref(), sequence.unwrap_or(0));
    let request = SearchRequest {
        source,
        query,
        max_results,
        scope: SearchScope::from_query(scope.as_deref().unwrap_or("all")),
        tags: tags.unwrap_or_default(),
    };
    session_core::search::global_search(&request, &ticket)
}
