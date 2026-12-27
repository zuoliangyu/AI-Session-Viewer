//! 会话导出：把一个会话的全部消息渲染成 JSON / Markdown / HTML。
//!
//! 无 Tauri 依赖，Tauri 命令与 web 路由共用。文件名由调用方（前端）决定，
//! 这里只负责把路径校验后读出全部消息并渲染成字符串。

use std::io::BufRead;
use std::path::Path;

use serde::Serialize;

use crate::metadata;
use crate::models::message::{DisplayContentBlock, DisplayMessage};
use crate::models::session::SessionIndexEntry;
use crate::paths::validate_session_file;
use crate::provider::common::truncate_ellipsis;
use crate::provider::{antigravity, codex, gemini, grok, omp};
use crate::sources::Source;

/// 导出格式。前端以小写字符串传入（json / markdown / html）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Json,
    Markdown,
    Html,
}

impl ExportFormat {
    /// 容错解析：兼容 "md" / "htm" 等常见写法。
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "markdown" | "md" => Ok(Self::Markdown),
            "html" | "htm" => Ok(Self::Html),
            other => Err(format!("Unknown export format: {}", other)),
        }
    }
}

/// 导出内容的范围。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportContent {
    /// 全部内容，含思考过程、工具参数和输出。
    #[default]
    Full,
    /// 对话正文，加上每次工具调用的一行摘要和出错的输出。
    Summary,
    /// 只有用户与助手的对话正文。
    Conversation,
}

impl ExportContent {
    /// 缺省或空串为完整导出。
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.map(str::trim).unwrap_or("") {
            "" | "full" => Ok(Self::Full),
            "summary" => Ok(Self::Summary),
            "conversation" => Ok(Self::Conversation),
            other => Err(format!("Unknown export content: {}", other)),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Full => "完整",
            Self::Summary => "对话与工具摘要",
            Self::Conversation => "仅对话",
        }
    }
}

/// 读取会话全部消息并渲染为指定格式的字符串。
pub fn render_session(
    source: &str,
    file_path: &str,
    format: ExportFormat,
    content: ExportContent,
) -> Result<String, String> {
    // 同删除一样，先校验路径落在数据源允许的根目录内，防止任意文件读取。
    let path = validate_session_file(source, file_path)?;
    let kind = Source::parse(source)?;

    let messages = crate::sources::parse_all(source, &path)?;
    let info = SessionInfo::read(kind, &path, &messages);
    let messages = select_content(messages, content);

    Ok(match format {
        ExportFormat::Json => render_json(source, &path, &info, content, &messages)?,
        ExportFormat::Markdown => render_markdown(&info, content, &messages),
        ExportFormat::Html => render_html(&info, content, &messages),
    })
}

// ── 会话信息 ──

/// 写在导出文件开头的会话信息。
pub(crate) struct SessionInfo {
    pub(crate) title: String,
    pub(crate) source: &'static str,
    pub(crate) project: Option<String>,
    pub(crate) models: Vec<String>,
    pub(crate) started_at: Option<String>,
    pub(crate) ended_at: Option<String>,
}

impl SessionInfo {
    pub(crate) fn read(source: Source, path: &Path, messages: &[DisplayMessage]) -> Self {
        let (title, project) = title_and_project(source, path);
        let title = title
            .or_else(|| crate::provider::common::first_user_prompt(messages))
            .map(|title| single_line(&title, 120))
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "会话导出".to_string());

        let mut models: Vec<String> = Vec::new();
        for model in messages.iter().filter_map(|message| message.model.as_ref()) {
            if !models.contains(model) {
                models.push(model.clone());
            }
        }
        // Codex 的消息不带模型，模型记录在每轮的 turn_context 里。
        if models.is_empty() && source == Source::Codex {
            models = codex_models(path);
        }

        let mut times = messages.iter().filter_map(|message| message.timestamp.clone());
        let started_at = times.next();
        let ended_at = times.next_back().or_else(|| started_at.clone());
        Self {
            title,
            source: source.label(),
            project: project.filter(|project| !project.is_empty()),
            models,
            started_at,
            ended_at,
        }
    }

    /// 文件头的「名称 → 值」，没有的项不列。
    fn rows(&self, content: ExportContent) -> Vec<(&'static str, String)> {
        let mut rows = vec![("来源", self.source.to_string())];
        if let Some(project) = &self.project {
            rows.push(("项目", project.clone()));
        }
        if !self.models.is_empty() {
            rows.push(("模型", self.models.join("、")));
        }
        if let (Some(start), Some(end)) = (&self.started_at, &self.ended_at) {
            rows.push(("时间", if start == end { start.clone() } else { format!("{start} 至 {end}") }));
        }
        rows.push(("内容", content.label().to_string()));
        rows
    }
}

/// 会话标题（别名优先）与项目路径。
fn title_and_project(source: Source, path: &Path) -> (Option<String>, Option<String>) {
    let alias_of = |project_id: &str, session_id: &str| {
        metadata::load_metadata(source.as_str(), project_id)
            .sessions
            .remove(session_id)
            .and_then(|meta| meta.alias)
    };
    match source {
        Source::Claude => {
            let scan = crate::parser::jsonl::scan_session_file_once(path);
            let (custom_title, project) = scan
                .map(|scan| (scan.custom_title, scan.project_path))
                .unwrap_or_default();
            let name = |path: &Path| path.file_name()?.to_str().map(str::to_string);
            let alias = || {
                let session_id = path.file_stem()?.to_str()?;
                alias_of(&name(path.parent()?)?, session_id)
            };
            (custom_title.or_else(alias), project)
        }
        Source::Codex => {
            let Some(meta) = codex::extract_session_meta(path) else {
                return (None, None);
            };
            let title = alias_of("", &meta.id)
                .or_else(|| codex::load_thread_names().remove(&meta.id))
                .or_else(|| codex::first_prompt(path));
            (title, Some(meta.cwd))
        }
        Source::Grok | Source::Omp | Source::Gemini | Source::Antigravity => {
            let Some(entry) = listed_entry(source, path) else {
                return (None, None);
            };
            let title = alias_of("", &entry.session_id).or(entry.thread_name);
            (title, entry.cwd)
        }
    }
}

fn listed_entry(source: Source, path: &Path) -> Option<SessionIndexEntry> {
    let sessions = match source {
        Source::Grok => grok::load_all_sessions(),
        Source::Omp => omp::load_all_sessions(),
        Source::Gemini => gemini::load_all_sessions(),
        Source::Antigravity => antigravity::load_all_sessions(),
        Source::Claude | Source::Codex => return None,
    };
    sessions.into_iter().find(|entry| {
        let entry_path = Path::new(&entry.file_path);
        if source == Source::Antigravity {
            antigravity::canonicalize_session_path(entry_path).is_ok_and(|listed| listed == path)
        } else {
            entry_path.canonicalize().is_ok_and(|listed| listed == path)
        }
    })
}

fn codex_models(path: &Path) -> Vec<String> {
    let mut models: Vec<String> = Vec::new();
    let Ok(reader) = codex::open_rollout(path) else {
        return models;
    };
    for line in reader.lines().map_while(Result::ok) {
        if !line.contains("\"turn_context\"") {
            continue;
        }
        let Ok(row) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if row.get("type").and_then(|value| value.as_str()) != Some("turn_context") {
            continue;
        }
        if let Some(model) = row.pointer("/payload/model").and_then(|value| value.as_str()) {
            let model = model.trim();
            if !model.is_empty() && !models.iter().any(|known| known == model) {
                models.push(model.to_string());
            }
        }
    }
    models
}

// ── 内容选择 ──

/// 去掉所选范围之外的内容块，以及因此变空的消息。
fn select_content(messages: Vec<DisplayMessage>, content: ExportContent) -> Vec<DisplayMessage> {
    messages
        .into_iter()
        .filter_map(|mut message| {
            let is_dialogue = matches!(message.role.as_str(), "user" | "assistant");
            message.content = message
                .content
                .into_iter()
                .filter_map(|block| select_block(block, content, is_dialogue))
                .collect();
            (!message.content.is_empty()).then_some(message)
        })
        .collect()
}

fn select_block(
    block: DisplayContentBlock,
    content: ExportContent,
    is_dialogue: bool,
) -> Option<DisplayContentBlock> {
    use DisplayContentBlock as Block;
    // 图片只导出占位说明，定位串离开本机没有意义。
    let block = match block {
        Block::Image { media_type, byte_size, .. } => Block::Image {
            media_type,
            byte_size,
            image_ref: None,
        },
        other => other,
    };
    match content {
        ExportContent::Full => Some(block),
        ExportContent::Conversation => {
            (is_dialogue && matches!(block, Block::Text { .. } | Block::Image { .. })).then_some(block)
        }
        ExportContent::Summary => match block {
            Block::Text { .. } | Block::Image { .. } => Some(block),
            Block::ToolUse { id, name, input } => Some(Block::ToolUse {
                id,
                name,
                input: call_summary(&input),
            }),
            Block::FunctionCall { name, arguments, call_id } => Some(Block::FunctionCall {
                name,
                arguments: call_summary(&arguments),
                call_id,
            }),
            Block::ToolResult { tool_use_id, content, is_error: true } => Some(Block::ToolResult {
                tool_use_id,
                content: single_line(&content, 300),
                is_error: true,
            }),
            Block::ToolResult { .. }
            | Block::FunctionCallOutput { .. }
            | Block::Thinking { .. }
            | Block::Reasoning { .. } => None,
        },
    }
}

/// 一行说明一次工具调用做了什么：命令、文件、搜索词等。
pub(crate) fn call_summary(input: &str) -> String {
    const KEYS: [&str; 14] = [
        "command", "cmd", "CommandLine", "file_path", "path", "absolute_path", "AbsolutePath",
        "TargetFile", "pattern", "query", "Query", "url", "description", "prompt",
    ];
    let parsed = serde_json::from_str::<serde_json::Value>(input).ok();
    let field = parsed.as_ref().and_then(|value| {
        KEYS.iter().find_map(|key| match value.get(key)? {
            serde_json::Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
            serde_json::Value::Array(items) => {
                let words: Vec<&str> = items.iter().filter_map(|item| item.as_str()).collect();
                (!words.is_empty()).then(|| words.join(" "))
            }
            _ => None,
        })
    });
    if let Some(field) = field {
        return single_line(&field, 160);
    }
    let patch = parsed
        .as_ref()
        .and_then(|value| value.get("input").or(Some(value)))
        .and_then(|value| value.as_str())
        .unwrap_or(input);
    let files: Vec<&str> = patch
        .lines()
        .filter_map(|line| {
            ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix))
        })
        .collect();
    if !files.is_empty() {
        return single_line(&files.join("、"), 160);
    }
    if parsed.is_some_and(|value| value.is_object()) {
        return String::new();
    }
    single_line(input, 160)
}

pub(crate) fn single_line(text: &str, max_chars: usize) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_ellipsis(&joined, max_chars)
}

/// 图片块的占位说明，例如「图片：image/png，12.3 KB」。
pub(crate) fn image_label(media_type: Option<&str>, byte_size: Option<u64>) -> String {
    let mut label = format!("图片：{}", media_type.unwrap_or("未知类型"));
    if let Some(size) = byte_size {
        let kb = size as f64 / 1024.0;
        if kb >= 1024.0 {
            label.push_str(&format!("，{:.1} MB", kb / 1024.0));
        } else {
            label.push_str(&format!("，{kb:.1} KB"));
        }
    }
    label.push_str("（未包含在导出文件中）");
    label
}

// ── JSON ──

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonExport<'a> {
    source: &'a str,
    file_path: String,
    title: &'a str,
    project: Option<&'a str>,
    models: &'a [String],
    started_at: Option<&'a str>,
    ended_at: Option<&'a str>,
    content: ExportContent,
    message_count: usize,
    messages: &'a [DisplayMessage],
}

fn render_json(
    source: &str,
    path: &Path,
    info: &SessionInfo,
    content: ExportContent,
    messages: &[DisplayMessage],
) -> Result<String, String> {
    let export = JsonExport {
        source,
        file_path: path.to_string_lossy().to_string(),
        title: &info.title,
        project: info.project.as_deref(),
        models: &info.models,
        started_at: info.started_at.as_deref(),
        ended_at: info.ended_at.as_deref(),
        content,
        message_count: messages.len(),
        messages,
    };
    serde_json::to_string_pretty(&export).map_err(|e| format!("Failed to serialize JSON: {}", e))
}

// ── Markdown ──

fn role_heading(role: &str) -> &'static str {
    match role {
        "user" => "## 👤 User",
        "assistant" => "## 🤖 Assistant",
        "system" => "## ⚙️ System",
        _ => "## 💬 Message",
    }
}

fn render_markdown(info: &SessionInfo, content: ExportContent, messages: &[DisplayMessage]) -> String {
    let mut out = format!("# {}\n\n", info.title);
    for (name, value) in info.rows(content) {
        out.push_str(&format!("- {name}：{value}\n"));
    }
    out.push_str("\n---\n\n");

    for msg in messages {
        out.push_str(role_heading(&msg.role));
        if let Some(ts) = &msg.timestamp {
            out.push_str(&format!("  \n*{}*", ts));
        }
        if let Some(model) = &msg.model {
            out.push_str(&format!("  \n`{}`", model));
        }
        out.push_str("\n\n");

        for block in &msg.content {
            if content == ExportContent::Summary {
                if let Some(line) = summary_line(block) {
                    out.push_str(&format!("> {line}\n\n"));
                    continue;
                }
            }
            render_block_markdown(block, &mut out);
        }
        out.push_str("\n---\n\n");
    }

    out
}

/// 摘要模式下，工具调用和出错的输出各占一行。
fn summary_line(block: &DisplayContentBlock) -> Option<String> {
    let call = |name: &str, summary: &str| {
        if summary.is_empty() {
            format!("🔧 {name}")
        } else {
            format!("🔧 {name}：{summary}")
        }
    };
    match block {
        DisplayContentBlock::ToolUse { name, input, .. } => Some(call(name, input)),
        DisplayContentBlock::FunctionCall { name, arguments, .. } => Some(call(name, arguments)),
        DisplayContentBlock::ToolResult { content, .. } => Some(format!("❌ {content}")),
        _ => None,
    }
}

/// 围栏比内容里最长的一串反引号再多一个，内容才不会提前结束代码块。
fn fenced(lang: &str, body: &str, out: &mut String) {
    let longest = body
        .split(|c: char| c != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    out.push_str(&fence);
    out.push_str(lang);
    out.push('\n');
    out.push_str(body);
    if !body.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&fence);
    out.push_str("\n\n");
}

fn render_block_markdown(block: &DisplayContentBlock, out: &mut String) {
    match block {
        DisplayContentBlock::Image {
            media_type,
            byte_size,
            ..
        } => {
            let label = image_label(media_type.as_deref(), *byte_size);
            out.push_str(&format!("*[{label}]*\n\n"));
        }
        DisplayContentBlock::Text { text } => {
            out.push_str(text);
            out.push_str("\n\n");
        }
        DisplayContentBlock::Thinking { thinking } => {
            out.push_str("> 💭 **Thinking**\n>\n");
            for line in thinking.lines() {
                out.push_str("> ");
                out.push_str(line);
                out.push('\n');
            }
            out.push('\n');
        }
        DisplayContentBlock::Reasoning { text } => {
            out.push_str("> 💭 **Reasoning**\n>\n");
            for line in text.lines() {
                out.push_str("> ");
                out.push_str(line);
                out.push('\n');
            }
            out.push('\n');
        }
        DisplayContentBlock::ToolUse { name, input, .. } => {
            out.push_str(&format!("**🔧 Tool: `{}`**\n\n", name));
            fenced("json", input, out);
        }
        DisplayContentBlock::FunctionCall {
            name, arguments, ..
        } => {
            out.push_str(&format!("**🔧 Function: `{}`**\n\n", name));
            fenced("json", arguments, out);
        }
        DisplayContentBlock::ToolResult {
            content, is_error, ..
        } => {
            out.push_str(if *is_error {
                "**❌ Tool Result (error)**\n\n"
            } else {
                "**✅ Tool Result**\n\n"
            });
            fenced("", content, out);
        }
        DisplayContentBlock::FunctionCallOutput { output, .. } => {
            out.push_str("**✅ Function Output**\n\n");
            fenced("", output, out);
        }
    }
}

// ── HTML ──

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

const HTML_STYLE: &str = r#"
:root { color-scheme: light dark; }
* { box-sizing: border-box; }
body { font-family: -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial, "PingFang SC", "Microsoft YaHei", sans-serif; line-height: 1.6; margin: 0; padding: 2rem 1rem; background: #f6f7f9; color: #1f2328; }
.container { max-width: 880px; margin: 0 auto; }
h1 { font-size: 1.5rem; margin-bottom: .75rem; word-break: break-word; }
.info { font-size: .85rem; color: #6b7280; margin-bottom: 1.5rem; word-break: break-word; }
.msg { border: 1px solid #e3e6ea; border-radius: 10px; padding: 1rem 1.25rem; margin-bottom: 1rem; background: #fff; }
.msg.user { border-left: 4px solid #3b82f6; }
.msg.assistant { border-left: 4px solid #10b981; }
.msg.system { border-left: 4px solid #9ca3af; }
.role { font-weight: 600; margin-bottom: .5rem; }
.meta { font-size: .75rem; color: #6b7280; font-weight: 400; margin-left: .5rem; }
.text { white-space: pre-wrap; word-break: break-word; }
.thinking { background: #f1f3f5; border-radius: 6px; padding: .5rem .75rem; margin: .5rem 0; color: #4b5563; font-size: .9rem; white-space: pre-wrap; }
.tool-label { font-size: .8rem; font-weight: 600; color: #6b7280; margin: .5rem 0 .25rem; }
.tool-label.error { color: #dc2626; }
pre { background: #0d1117; color: #e6edf3; border-radius: 6px; padding: .75rem 1rem; overflow-x: auto; font-family: "JetBrains Mono", ui-monospace, SFMono-Regular, Consolas, monospace; font-size: .82rem; white-space: pre-wrap; word-break: break-word; }
@media (prefers-color-scheme: dark) {
  body { background: #0d1117; color: #e6edf3; }
  .msg { background: #161b22; border-color: #30363d; }
  .thinking { background: #21262d; color: #b0b8c0; }
}
"#;

fn render_html(info: &SessionInfo, content: ExportContent, messages: &[DisplayMessage]) -> String {
    let mut body = String::new();
    for msg in messages {
        let role_class = match msg.role.as_str() {
            "user" => "user",
            "assistant" => "assistant",
            "system" => "system",
            _ => "other",
        };
        body.push_str(&format!("<div class=\"msg {}\">", role_class));
        body.push_str(&format!(
            "<div class=\"role\">{}",
            escape_html(&display_role(&msg.role))
        ));
        let mut meta = String::new();
        if let Some(ts) = &msg.timestamp {
            meta.push_str(&escape_html(ts));
        }
        if let Some(model) = &msg.model {
            if !meta.is_empty() {
                meta.push_str(" · ");
            }
            meta.push_str(&escape_html(model));
        }
        if !meta.is_empty() {
            body.push_str(&format!("<span class=\"meta\">{}</span>", meta));
        }
        body.push_str("</div>");

        for block in &msg.content {
            if content == ExportContent::Summary {
                if let Some(line) = summary_line(block) {
                    body.push_str(&format!("<div class=\"tool-label\">{}</div>", escape_html(&line)));
                    continue;
                }
            }
            render_block_html(block, &mut body);
        }
        body.push_str("</div>\n");
    }

    let title = escape_html(&info.title);
    let header: String = info
        .rows(content)
        .iter()
        .map(|(name, value)| format!("<div>{name}：{}</div>", escape_html(value)))
        .collect();
    format!(
        "<!DOCTYPE html>\n<html lang=\"zh\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{title}</title>\n<style>{HTML_STYLE}</style>\n</head>\n<body>\n<div class=\"container\">\n<h1>{title}</h1>\n<div class=\"info\">{header}</div>\n{body}</div>\n</body>\n</html>\n"
    )
}

fn display_role(role: &str) -> String {
    match role {
        "user" => "👤 User".to_string(),
        "assistant" => "🤖 Assistant".to_string(),
        "system" => "⚙️ System".to_string(),
        other => format!("💬 {}", other),
    }
}

fn pre_block(body: &str, out: &mut String) {
    out.push_str("<pre>");
    out.push_str(&escape_html(body));
    out.push_str("</pre>");
}

fn render_block_html(block: &DisplayContentBlock, out: &mut String) {
    match block {
        DisplayContentBlock::Image {
            media_type,
            byte_size,
            ..
        } => {
            let label = image_label(media_type.as_deref(), *byte_size);
            out.push_str(&format!(
                "<div class=\"tool-label\">🖼️ {}</div>",
                escape_html(&label)
            ));
        }
        DisplayContentBlock::Text { text } => {
            out.push_str(&format!("<div class=\"text\">{}</div>", escape_html(text)));
        }
        DisplayContentBlock::Thinking { thinking } => {
            out.push_str(&format!(
                "<div class=\"thinking\">💭 {}</div>",
                escape_html(thinking)
            ));
        }
        DisplayContentBlock::Reasoning { text } => {
            out.push_str(&format!(
                "<div class=\"thinking\">💭 {}</div>",
                escape_html(text)
            ));
        }
        DisplayContentBlock::ToolUse { name, input, .. } => {
            out.push_str(&format!(
                "<div class=\"tool-label\">🔧 Tool: {}</div>",
                escape_html(name)
            ));
            pre_block(input, out);
        }
        DisplayContentBlock::FunctionCall {
            name, arguments, ..
        } => {
            out.push_str(&format!(
                "<div class=\"tool-label\">🔧 Function: {}</div>",
                escape_html(name)
            ));
            pre_block(arguments, out);
        }
        DisplayContentBlock::ToolResult {
            content, is_error, ..
        } => {
            out.push_str(&format!(
                "<div class=\"tool-label{}\">{}</div>",
                if *is_error { " error" } else { "" },
                if *is_error {
                    "❌ Tool Result (error)"
                } else {
                    "✅ Tool Result"
                }
            ));
            pre_block(content, out);
        }
        DisplayContentBlock::FunctionCallOutput { output, .. } => {
            out.push_str("<div class=\"tool-label\">✅ Function Output</div>");
            pre_block(output, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DisplayContentBlock as Block;

    fn message(role: &str, model: Option<&str>, content: Vec<Block>) -> DisplayMessage {
        DisplayMessage {
            uuid: None,
            parent_uuid: None,
            role: role.into(),
            timestamp: Some(format!("2026-12-0{}T00:00:00Z", content.len())),
            model: model.map(str::to_string),
            content,
        }
    }

    fn text(text: &str) -> Block {
        Block::Text { text: text.into() }
    }

    fn session() -> Vec<DisplayMessage> {
        vec![
            message("user", None, vec![Block::Image {
                media_type: Some("image/png".into()),
                byte_size: Some(2048),
                image_ref: Some("claude1:0:0:-:2048".into()),
            }]),
            message("assistant", Some("m1"), vec![
                Block::Thinking { thinking: "secret plan".into() },
                text("answer"),
                Block::ToolUse {
                    id: "1".into(),
                    name: "Bash".into(),
                    input: "{\"command\": \"cargo\\n  test\", \"timeout\": 1}".into(),
                },
            ]),
            message("tool", None, vec![
                Block::ToolResult { tool_use_id: "1".into(), content: "long output".into(), is_error: false },
                Block::ToolResult { tool_use_id: "2".into(), content: "it\nfailed".into(), is_error: true },
            ]),
        ]
    }

    fn info() -> SessionInfo {
        SessionInfo {
            title: "标题 <b>".into(),
            source: "Claude",
            project: Some("/work/demo".into()),
            models: vec!["m1".into(), "m2".into()],
            started_at: Some("A".into()),
            ended_at: Some("B".into()),
        }
    }

    #[test]
    fn fences_are_longer_than_any_backtick_run() {
        for (body, fence) in [("plain", "```"), ("```rust\n```", "````"), ("a `````` b", "```````")] {
            let mut out = String::new();
            fenced("json", body, &mut out);
            assert!(out.starts_with(&format!("{fence}json\n")), "{out}");
            assert!(out.ends_with(&format!("\n{fence}\n\n")), "{out}");
        }
    }

    #[test]
    fn content_levels_keep_what_they_promise() {
        let full = select_content(session(), ExportContent::Full);
        assert_eq!(full.len(), 3);
        assert_eq!(full[1].content.len(), 3);
        assert!(matches!(&full[0].content[0], Block::Image { image_ref: None, .. }));

        let markdown = |content| render_markdown(&info(), content, &select_content(session(), content));
        let summary = markdown(ExportContent::Summary);
        assert!(summary.contains("> 🔧 Bash：cargo test\n"));
        assert!(summary.contains("> ❌ it failed\n"));
        assert!(!summary.contains("secret plan") && !summary.contains("long output"));

        let conversation = markdown(ExportContent::Conversation);
        assert!(conversation.contains("answer"));
        assert!(conversation.contains("*[图片：image/png，2.0 KB（未包含在导出文件中）]*"));
        assert!(!conversation.contains("Bash") && !conversation.contains("failed"));
    }

    #[test]
    fn exports_start_with_the_session_info() {
        let markdown = render_markdown(&info(), ExportContent::Full, &[]);
        assert!(markdown.starts_with(
            "# 标题 <b>\n\n- 来源：Claude\n- 项目：/work/demo\n- 模型：m1、m2\n- 时间：A 至 B\n- 内容：完整\n"
        ));
        let html = render_html(&info(), ExportContent::Full, &session());
        assert!(html.contains("<title>标题 &lt;b&gt;</title>"));
        assert!(!html.contains("标题 <b>"));
        let json = render_json("claude", Path::new("x"), &info(), ExportContent::Summary, &[]).unwrap();
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json["content"], "summary");
        assert_eq!(json["startedAt"], "A");
    }

    #[test]
    fn call_summaries_name_commands_files_and_patches() {
        assert_eq!(call_summary("{\"command\":[\"bash\",\"-lc\",\"ls\"]}"), "bash -lc ls");
        assert_eq!(call_summary("{\"file_path\":\"src/a.ts\",\"offset\":1}"), "src/a.ts");
        let patch = "*** Begin Patch\n*** Update File: a.rs\n@@\n-x\n+y\n*** Add File: b.rs\n+z\n*** End Patch";
        assert_eq!(call_summary(patch), "a.rs、b.rs");
        let wrapped = serde_json::json!({ "input": patch }).to_string();
        assert_eq!(call_summary(&wrapped), "a.rs、b.rs");
        assert_eq!(call_summary("{\"unknown\":1}"), "");
        assert_eq!(call_summary("free  text\nhere"), "free text here");
    }

    #[test]
    fn content_option_defaults_to_full() {
        assert_eq!(ExportContent::parse(None), Ok(ExportContent::Full));
        assert_eq!(ExportContent::parse(Some("")), Ok(ExportContent::Full));
        assert_eq!(ExportContent::parse(Some("conversation")), Ok(ExportContent::Conversation));
        assert!(ExportContent::parse(Some("other")).is_err());
    }
}
