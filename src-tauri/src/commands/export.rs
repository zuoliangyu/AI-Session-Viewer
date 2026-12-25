use std::path::Path;

use session_core::export::{render_session, ExportContent, ExportFormat};
use session_core::handoff::{
    extract_handoff_context as core_extract_handoff_context, HandoffReport, HandoffRequest,
};

/// 只读提取会话的交接上下文预览（`render: false`）或纯净脱敏 Markdown（`render: true`）。
#[tauri::command(async)]
pub fn extract_handoff_context(request: HandoffRequest) -> Result<HandoffReport, String> {
    core_extract_handoff_context(request)
}

/// 渲染单个会话为指定格式的字符串。文件名由前端决定，这里只返回内容。
/// `content` 为 full（默认）/ summary / conversation。
#[tauri::command(async)]
pub fn export_session(
    source: String,
    file_path: String,
    format: String,
    content: Option<String>,
) -> Result<String, String> {
    let fmt = ExportFormat::parse(&format)?;
    let content = ExportContent::parse(content.as_deref())?;
    render_session(&source, &file_path, fmt, content)
}

/// 把导出内容写入用户通过保存/选目录对话框选定的路径。
///
/// 轻量守卫：只允许写 `.json` / `.md` / `.html` / `.csv` 后缀（会话与用量导出场景），
/// 且父目录必须已存在，避免被当成任意文件写入接口。内容按原字节写出：CSV 的
/// UTF-8 BOM 由前端加在 `content` 开头，这里不添加也不去除。
#[tauri::command(async)]
pub fn write_export_file(path: String, content: String) -> Result<(), String> {
    let p = Path::new(&path);

    if !has_export_extension(p) {
        return Err("Export file must end with .json, .md, .html or .csv".to_string());
    }

    match p.parent() {
        Some(parent) if parent.as_os_str().is_empty() || parent.is_dir() => {}
        Some(parent) => {
            return Err(format!(
                "Target directory does not exist: {}",
                parent.display()
            ))
        }
        None => return Err("Invalid export path".to_string()),
    }

    std::fs::write(p, content.as_bytes()).map_err(|e| format!("Failed to write export file: {}", e))
}

fn has_export_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "json" | "md" | "html" | "csv"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_extension_allows_only_export_formats() {
        for name in ["a.json", "a.md", "a.html", "usage.csv", "USAGE.CSV"] {
            assert!(has_export_extension(Path::new(name)), "{name}");
        }
        for name in ["a.exe", "a.bat", "a.csv.exe", "a.txt", "csv", ".csv", "a."] {
            assert!(!has_export_extension(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn csv_export_keeps_the_callers_bom_byte_for_byte() {
        let path = std::env::temp_dir().join(format!(
            "ai-session-viewer-export-{}.csv",
            uuid::Uuid::new_v4()
        ));
        let content = "\u{feff}日期,花费\r\n2026-12-01,1.5\r\n";
        write_export_file(path.to_string_lossy().into_owned(), content.to_string()).unwrap();
        let written = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(written, content.as_bytes());
        assert!(written.starts_with(b"\xEF\xBB\xBF"));
    }
}
