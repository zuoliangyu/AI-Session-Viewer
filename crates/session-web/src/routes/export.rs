use axum::extract::Query;
use axum::http::StatusCode;
use serde::Deserialize;
use session_core::export::{render_session, ExportContent, ExportFormat};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportQuery {
    pub source: String,
    pub file_path: String,
    pub format: String,
    /// full（默认）/ summary / conversation
    #[serde(default)]
    pub content: Option<String>,
}

/// 渲染单个会话为 JSON / Markdown / HTML，正文即导出内容（text/plain）。
/// 文件名由前端决定，浏览器侧用 Blob 触发下载。
/// `x-export-content` 回报实际采用的内容范围：旧版服务端会忽略 `content` 并
/// 导出全部内容，前端据此识别。
pub async fn export_session(
    Query(params): Query<ExportQuery>,
) -> Result<([(&'static str, &'static str); 1], String), (StatusCode, String)> {
    let fmt = ExportFormat::parse(&params.format).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let content = ExportContent::parse(params.content.as_deref())
        .map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let applied = match content {
        ExportContent::Full => "full",
        ExportContent::Summary => "summary",
        ExportContent::Conversation => "conversation",
    };
    let source = params.source;
    let file_path = params.file_path;

    let body =
        tokio::task::spawn_blocking(move || render_session(&source, &file_path, fmt, content))
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(([("x-export-content", applied)], body))
}
