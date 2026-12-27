//! Read-only handoff context extraction for damaged, truncated, or long sessions.
//!
//! Produces a clean, slimmed, secret-redacted Markdown context bundle (with
//! completeness report, Antigravity Brain Markdown artifacts, and an optional
//! two-stage distillation prompt for generating `AGENTS.md`, `SKILL.md`, and
//! `HANDOFF.md` in a fresh conversation).

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::ops::Range;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::export::{call_summary, image_label, single_line, SessionInfo};
use crate::models::message::{DisplayContentBlock, DisplayMessage};
use crate::paths::validate_session_file;
use crate::provider::antigravity::{self, BrainArtifact, StepReadReport};
use crate::provider::{codex, gemini, grok, omp};
use crate::sources::Source;

fn default_true() -> bool {
    true
}

/// Request payload shared by Tauri commands and web routes.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRequest {
    pub source: String,
    pub file_path: String,
    /// Strip noisy terminal outputs, repeated errors, thinking blocks, and
    /// outer XML wrappers while preserving user asks, conclusions, and tool summaries.
    #[serde(default = "default_true")]
    pub slim: bool,
    /// Redact API keys, tokens, private keys, and credentials.
    #[serde(default = "default_true")]
    pub redact_secrets: bool,
    /// Prepend the two-stage knowledge distillation prompt (`AGENTS.md` /
    /// `SKILL.md` / `HANDOFF.md`) so the output can be handed directly to a new agent.
    #[serde(default)]
    pub include_prompt: bool,
    /// Artifact names (relative paths under `brain/<id>/`) to embed.
    /// `None` defaults to all discovered artifacts when rendering.
    #[serde(default)]
    pub include_artifacts: Option<Vec<String>>,
    /// `false` returns only the completeness report and discovered artifacts;
    /// `true` also renders the full Markdown handoff document.
    #[serde(default)]
    pub render: bool,
}

/// One underlying file or index read for this session.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffSourceFile {
    pub name: String,
    /// `"transcript"` | `"companion"` | `"fts"` | `"artifact"`
    pub kind: String,
    pub size_bytes: u64,
}

/// Metadata of a Markdown artifact discovered alongside the session.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffArtifactInfo {
    pub name: String,
    pub size_bytes: u64,
    pub modified: Option<String>,
}

/// Completeness report and optional rendered Markdown handoff bundle.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffReport {
    pub title: String,
    pub source: String,
    pub project: Option<String>,
    pub session_id: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub models: Vec<String>,
    pub message_count: usize,
    pub turn_count: usize,
    pub sources: Vec<HandoffSourceFile>,
    pub merged_companion: bool,
    pub companion_recovered_steps: usize,
    pub used_fts_fallback: bool,
    /// Whether the underlying transcript was actually scanned for malformed/corrupt lines.
    pub integrity_checked: bool,
    pub malformed_lines: usize,
    pub truncated_steps: Vec<u64>,
    pub missing_step_ranges: Vec<String>,
    pub available_artifacts: Vec<HandoffArtifactInfo>,
    pub included_artifacts: Vec<String>,
    pub redacted_count: usize,
    pub omitted_noise_blocks: usize,
    pub output_bytes: usize,
    pub markdown: Option<String>,
}

const HANDOFF_EXTRACTION_PROMPT: &str = r#"请基于下方由 AI-Session-Viewer 只读提取并脱敏的旧会话上下文与产物文档，将有效知识提炼为项目常驻规范、按需触发的 Skills 与交接文档。不要照搬流水账，严格按以下两阶段执行：

### 阶段 1：先汇报拆解方案（暂不落盘）
请按单一职责分类，先向我输出拟写入清单并等待确认：
1. **数据源与完整性评估**：结合下方完整性报告，指出是否存在疑似截断、缺失步骤或仅由 FTS 索引恢复的区间，以及哪些关键上下文可能需要补充确认。
2. **长期常驻规范（精简）**：每轮对话都需遵守的技术栈、目录约定与硬约束，建议写入项目根目录 `AGENTS.md`（若已存在则给出增量合并片段）。
3. **按需触发的 Skills 草案列表**：把特定模块的开发规范、排障/部署流程和踩坑经验拆分为独立 Skills，拟写入 `<workspace>/.agents/skills/<skill-name>/SKILL.md`（跨项目通用的规范请单独标注，询问是否写入全局目录）。每个草案列出：目录名、一句话触发描述、核心步骤与禁止事项。
4. **未完成进度交接**：拟写入项目根目录 `HANDOFF.md`（包含当前状态、已敲定决策、待办下一步与关键文件清单）。

### 阶段 2：确认后落盘与校验
待我回复确认后再正式创建或更新文件，并遵守：
- 每个 `SKILL.md` 以 YAML frontmatter 开头，包含 `name`（小写字母加连字符，不超过 64 字符）和 `description`（第三人称写清触发条件并在末尾附简短排除条件，不超过 1,024 字符）。
- 正文控制在 500 行以内，写成可执行的检查清单、操作步骤与禁止事项，避免空泛背景说明。

---

"#;

/// Extract a completeness preview (`render: false`) or full handoff Markdown
/// document (`render: true`) for any supported session source.
pub fn extract_handoff_context(request: HandoffRequest) -> Result<HandoffReport, String> {
    let path = validate_session_file(&request.source, &request.file_path)?;
    let kind = Source::parse(&request.source)?;

    let (messages, step_report, integrity_checked, artifacts) = load_session_bundle(kind, &path)?;
    let info = SessionInfo::read(kind, &path, &messages);
    let session_id = session_id_for(kind, &path);

    let turn_count = messages
        .iter()
        .filter(|message| {
            message.role == "user"
                && message.content.iter().any(|block| {
                    matches!(
                        block,
                        DisplayContentBlock::Text { .. } | DisplayContentBlock::Image { .. }
                    )
                })
        })
        .count();

    let sources: Vec<HandoffSourceFile> = step_report
        .sources
        .iter()
        .map(|item| HandoffSourceFile {
            name: item.name.clone(),
            kind: item.kind.to_string(),
            size_bytes: item.size_bytes,
        })
        .collect();

    let missing_step_ranges: Vec<String> = step_report
        .missing_step_ranges
        .iter()
        .map(|(start, end)| {
            if start == end {
                start.to_string()
            } else {
                format!("{start}-{end}")
            }
        })
        .collect();

    let available_artifacts: Vec<HandoffArtifactInfo> = artifacts
        .iter()
        .map(|artifact| HandoffArtifactInfo {
            name: artifact.name.clone(),
            size_bytes: artifact.size_bytes,
            modified: artifact.modified.clone(),
        })
        .collect();

    let mut report = HandoffReport {
        title: info.title.clone(),
        source: info.source.to_string(),
        project: info.project.clone(),
        session_id,
        started_at: info.started_at.clone(),
        ended_at: info.ended_at.clone(),
        models: info.models.clone(),
        message_count: messages.len(),
        turn_count,
        sources,
        merged_companion: step_report.used_companion,
        companion_recovered_steps: step_report.companion_recovered_steps,
        used_fts_fallback: step_report.used_fts_fallback,
        integrity_checked,
        malformed_lines: step_report.malformed_lines,
        truncated_steps: step_report.truncated_steps.clone(),
        missing_step_ranges,
        available_artifacts,
        included_artifacts: Vec::new(),
        redacted_count: 0,
        omitted_noise_blocks: 0,
        output_bytes: 0,
        markdown: None,
    };

    if !request.render {
        return Ok(report);
    }

    let selected_artifacts: Vec<&BrainArtifact> = match &request.include_artifacts {
        None => artifacts.iter().collect(),
        Some(wanted) => {
            let allow: HashSet<&str> = wanted.iter().map(String::as_str).collect();
            artifacts
                .iter()
                .filter(|artifact| allow.contains(artifact.name.as_str()))
                .collect()
        }
    };
    report.included_artifacts = selected_artifacts
        .iter()
        .map(|artifact| artifact.name.clone())
        .collect();

    let (prepared_messages, omitted_noise) = if request.slim {
        slim_messages(messages)
    } else {
        (strip_image_refs(messages), 0)
    };
    report.omitted_noise_blocks = omitted_noise;

    let mut redacted_total = 0usize;
    let mut maybe_redact = |text: &str| -> String {
        if request.redact_secrets {
            let (cleaned, count) = redact_secrets(text);
            redacted_total += count;
            cleaned
        } else {
            text.to_string()
        }
    };

    let safe_title = maybe_redact(&report.title);
    // The UI names the saved file after this title.
    report.title = safe_title.clone();
    let rendered_artifacts: Vec<(String, String)> = selected_artifacts
        .iter()
        .filter_map(|artifact| {
            let content = fs::read_to_string(&artifact.path).ok()?;
            let trimmed = content.trim();
            if trimmed.is_empty() {
                return None;
            }
            Some((artifact.name.clone(), maybe_redact(trimmed)))
        })
        .collect();

    let mut dialogue_body = String::new();
    for msg in &prepared_messages {
        render_handoff_message(msg, request.slim, &mut maybe_redact, &mut dialogue_body);
    }

    report.redacted_count = redacted_total;

    let mut out = String::new();
    if request.include_prompt {
        out.push_str(HANDOFF_EXTRACTION_PROMPT);
    }

    out.push_str(&format!("# {safe_title}\n\n"));
    out.push_str("## 会话信息与完整性报告\n\n");
    out.push_str(&format!("- 来源：{}\n", report.source));
    if let Some(project) = &report.project {
        out.push_str(&format!("- 项目：{project}\n"));
    }
    if let Some(id) = &report.session_id {
        out.push_str(&format!("- 会话 ID：`{id}`\n"));
    }
    if !report.models.is_empty() {
        out.push_str(&format!("- 模型：{}\n", report.models.join("、")));
    }
    if let (Some(start), Some(end)) = (&report.started_at, &report.ended_at) {
        let range = if start == end {
            start.clone()
        } else {
            format!("{start} 至 {end}")
        };
        out.push_str(&format!("- 时间：{range}\n"));
    }
    out.push_str(&format!(
        "- 统计：{} 条原始消息（约 {} 轮提问）\n",
        report.message_count, report.turn_count
    ));
    out.push_str(&format!(
        "- 提取模式：{} | 敏感信息脱敏：{}\n",
        if request.slim {
            "瘦身交接（保留提问、结论与改动摘要）"
        } else {
            "完整内容"
        },
        if request.redact_secrets {
            format!("已开启（替换 {} 处）", report.redacted_count)
        } else {
            "未开启".to_string()
        }
    ));
    if report.omitted_noise_blocks > 0 {
        out.push_str(&format!(
            "- 降噪过滤：已省略或去重 {} 个冗长/重复输出块\n",
            report.omitted_noise_blocks
        ));
    }
    if !report.sources.is_empty() {
        let formatted: Vec<String> = report
            .sources
            .iter()
            .map(|src| format!("`{}` ({})", src.name, format_bytes(src.size_bytes)))
            .collect();
        out.push_str(&format!("- 读取数据来源：{}\n", formatted.join("、")));
    }
    if report.merged_companion {
        out.push_str(&format!(
            "- 双转录合并：已对齐合并 `transcript_full.jsonl` 与 `transcript.jsonl`（互补恢复 {} 步）\n",
            report.companion_recovered_steps
        ));
    }
    if report.used_fts_fallback {
        out.push_str(
            "- 兜底恢复：原始 JSONL 转录缺失或为空，当前内容从 `conversation_summaries.db`（`conversations_fts`）只读恢复（可能不含工具调用明细与原始时间戳）\n",
        );
    }
    if !report.integrity_checked && !report.used_fts_fallback {
        out.push_str("- 完整性检查：未能完成底层逐行完整性扫描\n");
    }
    if report.malformed_lines > 0 {
        out.push_str(&format!(
            "- 异常行：跳过 {} 行无法解析的损坏 JSON 记录\n",
            report.malformed_lines
        ));
    }
    if !report.truncated_steps.is_empty() {
        let steps_list: Vec<String> = report
            .truncated_steps
            .iter()
            .take(20)
            .map(u64::to_string)
            .collect();
        let suffix = if report.truncated_steps.len() > 20 {
            format!(" 等共 {} 步", report.truncated_steps.len())
        } else {
            String::new()
        };
        out.push_str(&format!(
            "- 疑似截断步骤：`step_index` {}{}\n",
            steps_list.join(", "),
            suffix
        ));
    }
    if !report.missing_step_ranges.is_empty() {
        let shown: Vec<&str> = report
            .missing_step_ranges
            .iter()
            .take(15)
            .map(String::as_str)
            .collect();
        let suffix = if report.missing_step_ranges.len() > 15 {
            format!(" 等共 {} 处", report.missing_step_ranges.len())
        } else {
            String::new()
        };
        out.push_str(&format!(
            "- 缺失或跳过的步骤区间：{}{}\n",
            shown.join("、"),
            suffix
        ));
    }

    if !rendered_artifacts.is_empty() {
        out.push_str("\n---\n\n## 现成产物文档（Artifacts）\n\n");
        for (name, body) in &rendered_artifacts {
            out.push_str(&format!("### `{name}`\n\n"));
            out.push_str(body);
            out.push_str("\n\n---\n\n");
        }
    } else {
        out.push_str("\n---\n\n");
    }

    out.push_str("## 对话上下文\n\n");
    if dialogue_body.trim().is_empty() {
        out.push_str("*（未提取到可见对话正文）*\n");
    } else {
        out.push_str(&dialogue_body);
    }

    report.output_bytes = out.len();
    report.markdown = Some(out);
    Ok(report)
}

fn trim_ascii_bytes(mut bytes: &[u8]) -> &[u8] {
    while let Some(&first) = bytes.first() {
        if first.is_ascii_whitespace() {
            bytes = &bytes[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = bytes.last() {
        if last.is_ascii_whitespace() {
            bytes = &bytes[..bytes.len() - 1];
        } else {
            break;
        }
    }
    bytes
}

fn count_malformed_jsonl_lines(mut reader: impl BufRead) -> Result<usize, std::io::Error> {
    let mut buf = Vec::new();
    let mut malformed = 0usize;
    loop {
        buf.clear();
        let read = reader.read_until(b'\n', &mut buf)?;
        if read == 0 {
            break;
        }
        let trimmed = trim_ascii_bytes(&buf);
        if trimmed.is_empty() {
            continue;
        }
        match std::str::from_utf8(trimmed) {
            Ok(line) => {
                let line = line.trim_start_matches('\u{feff}').trim();
                if !line.is_empty()
                    && serde_json::from_str::<serde::de::IgnoredAny>(line).is_err()
                {
                    malformed += 1;
                }
            }
            Err(_) => malformed += 1,
        }
    }
    Ok(malformed)
}

fn inspect_transcript_integrity(kind: Source, path: &Path) -> (bool, usize) {
    if kind == Source::Gemini
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return match fs::read(path) {
            Ok(bytes) => {
                let slice = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
                let bad = usize::from(
                    serde_json::from_slice::<serde::de::IgnoredAny>(slice).is_err(),
                );
                (true, bad)
            }
            Err(_) => (false, 0),
        };
    }
    if kind == Source::Codex {
        return match codex::open_rollout(path) {
            Ok(reader) => match count_malformed_jsonl_lines(reader) {
                Ok(malformed) => (true, malformed),
                Err(_) => (false, 0),
            },
            Err(_) => (false, 0),
        };
    }
    match fs::File::open(path) {
        Ok(file) => match count_malformed_jsonl_lines(BufReader::new(file)) {
            Ok(malformed) => (true, malformed),
            Err(_) => (false, 0),
        },
        Err(_) => (false, 0),
    }
}

fn load_session_bundle(
    kind: Source,
    path: &Path,
) -> Result<(Vec<DisplayMessage>, StepReadReport, bool, Vec<BrainArtifact>), String> {
    if kind == Source::Antigravity {
        let (messages, report) = antigravity::parse_all_messages_with_report(path)?;
        let artifacts = antigravity::list_brain_artifacts(path);
        let checked = !antigravity::is_fts_path(path);
        return Ok((messages, report, checked, artifacts));
    }
    let messages = crate::sources::parse_all(kind.as_str(), path)?;
    let size_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("transcript")
        .to_string();
    let (integrity_checked, malformed_lines) = inspect_transcript_integrity(kind, path);
    let report = StepReadReport {
        sources: vec![antigravity::SourceFileInfo {
            name,
            kind: "transcript",
            size_bytes,
        }],
        malformed_lines,
        ..StepReadReport::default()
    };
    Ok((messages, report, integrity_checked, Vec::new()))
}

fn session_id_for(kind: Source, path: &Path) -> Option<String> {
    match kind {
        Source::Claude => path.file_stem()?.to_str().map(str::to_string),
        Source::Codex => codex::extract_session_meta(path).map(|m| m.id),
        Source::Grok => grok::extract_session_meta(path).map(|m| m.id),
        Source::Omp => omp::extract_session_meta(path).map(|m| m.id),
        Source::Gemini => gemini::extract_session_meta(path).map(|m| m.id),
        Source::Antigravity => antigravity::extract_session_meta(path).map(|m| m.id),
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

// ── Slimming & noise reduction ──

fn strip_image_refs(messages: Vec<DisplayMessage>) -> Vec<DisplayMessage> {
    messages
        .into_iter()
        .map(|mut msg| {
            msg.content = msg
                .content
                .into_iter()
                .map(|block| match block {
                    DisplayContentBlock::Image {
                        media_type,
                        byte_size,
                        ..
                    } => DisplayContentBlock::Image {
                        media_type,
                        byte_size,
                        image_ref: None,
                    },
                    other => other,
                })
                .collect();
            msg
        })
        .collect()
}

fn remove_xml_tag_block(text: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while cursor < text.len() {
        let rest = &text[cursor..];
        let Some(rel_start) = rest.find(&open) else {
            out.push_str(rest);
            break;
        };
        let start = cursor + rel_start;
        let after_open = start + open.len();
        let Some(rel_close) = text[after_open..].find(&close) else {
            // Unclosed tag (e.g. a user mentioning `<system-reminder>` in prose):
            // keep the remaining original text intact.
            out.push_str(rest);
            break;
        };
        // If another `<tag>` opens before `</tag>`, treat the earlier one as a
        // bare mention in user prose and strip only from the innermost `<tag>`.
        let inner = &text[after_open..after_open + rel_close];
        let effective_start = match inner.rfind(&open) {
            Some(inner_open) => after_open + inner_open,
            None => start,
        };
        out.push_str(&text[cursor..effective_start]);
        cursor = after_open + rel_close + close.len();
    }
    out
}

/// Remove injected agent metadata/wrapper tags while keeping the real message text.
pub(crate) fn strip_wrapper_noise(text: &str) -> String {
    for inner_tag in ["USER_REQUEST", "user_query"] {
        let open = format!("<{inner_tag}>");
        let close = format!("</{inner_tag}>");
        if let Some((_, rest)) = text.split_once(&open) {
            if let Some((body, _)) = rest.rsplit_once(&close) {
                return body.trim().to_string();
            }
        }
    }
    let mut cleaned = text.to_string();
    for tag in [
        "ADDITIONAL_METADATA",
        "USER_SETTINGS_CHANGE",
        "system-reminder",
        "environment_context",
        "user_info",
    ] {
        cleaned = remove_xml_tag_block(&cleaned, tag);
    }
    cleaned.trim().to_string()
}

fn looks_like_error_output(output: &str) -> bool {
    let trimmed = output.trim_start();
    trimmed.starts_with("[error]")
        || trimmed.starts_with("Error:")
        || trimmed.starts_with("ERROR:")
        || trimmed.starts_with("fatal:")
}

fn slim_messages(messages: Vec<DisplayMessage>) -> (Vec<DisplayMessage>, usize) {
    let mut result = Vec::new();
    let mut omitted = 0usize;
    let mut seen_errors: HashSet<String> = HashSet::new();

    for mut message in messages {
        // Codex notices are `system` messages: subagent reports are worth keeping.
        let keeps_text = matches!(message.role.as_str(), "user" | "assistant" | "system");
        let mut kept = Vec::new();
        for block in message.content {
            match block {
                DisplayContentBlock::Image {
                    media_type,
                    byte_size,
                    ..
                } => kept.push(DisplayContentBlock::Image {
                    media_type,
                    byte_size,
                    image_ref: None,
                }),
                DisplayContentBlock::Text { text } => {
                    let cleaned = if message.role == "user" {
                        strip_wrapper_noise(&text)
                    } else {
                        text.trim().to_string()
                    };
                    if cleaned.is_empty() {
                        omitted += 1;
                        continue;
                    }
                    // Deduplicate repeated standalone error notices (e.g. repeated API retries).
                    if message.role == "assistant"
                        && (cleaned.starts_with("⚠️ 错误：") || looks_like_error_output(&cleaned))
                    {
                        let key = single_line(&cleaned, 200);
                        if !seen_errors.insert(key) {
                            omitted += 1;
                            continue;
                        }
                    }
                    if keeps_text {
                        kept.push(DisplayContentBlock::Text { text: cleaned });
                    } else {
                        omitted += 1;
                    }
                }
                DisplayContentBlock::ToolUse { id, name, input } => {
                    kept.push(DisplayContentBlock::ToolUse {
                        id,
                        name,
                        input: call_summary(&input),
                    });
                }
                DisplayContentBlock::FunctionCall {
                    name,
                    arguments,
                    call_id,
                } => {
                    kept.push(DisplayContentBlock::FunctionCall {
                        name,
                        arguments: call_summary(&arguments),
                        call_id,
                    });
                }
                DisplayContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error: true,
                } => {
                    let summary = single_line(&content, 300);
                    if summary.is_empty() || !seen_errors.insert(summary.clone()) {
                        omitted += 1;
                    } else {
                        kept.push(DisplayContentBlock::ToolResult {
                            tool_use_id,
                            content: summary,
                            is_error: true,
                        });
                    }
                }
                DisplayContentBlock::FunctionCallOutput { call_id, output }
                    if looks_like_error_output(&output) =>
                {
                    let summary = single_line(&output, 300);
                    if summary.is_empty() || !seen_errors.insert(summary.clone()) {
                        omitted += 1;
                    } else {
                        kept.push(DisplayContentBlock::ToolResult {
                            tool_use_id: call_id,
                            content: summary,
                            is_error: true,
                        });
                    }
                }
                DisplayContentBlock::ToolResult { .. }
                | DisplayContentBlock::FunctionCallOutput { .. }
                | DisplayContentBlock::Thinking { .. }
                | DisplayContentBlock::Reasoning { .. } => {
                    omitted += 1;
                }
            }
        }
        if !kept.is_empty() {
            message.content = kept;
            result.push(message);
        }
    }

    (result, omitted)
}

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

fn render_handoff_message(
    msg: &DisplayMessage,
    slim: bool,
    redact: &mut impl FnMut(&str) -> String,
    out: &mut String,
) {
    let heading = match msg.role.as_str() {
        "user" => "### User",
        "assistant" => "### Assistant",
        "tool" => "### Tool",
        "system" => "### System",
        _ => "### Message",
    };
    out.push_str(heading);
    if let Some(ts) = &msg.timestamp {
        out.push_str(&format!(" · *{ts}*"));
    }
    if let Some(model) = &msg.model {
        out.push_str(&format!(" · `{model}`"));
    }
    out.push_str("\n\n");

    for block in &msg.content {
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
                out.push_str(&redact(text));
                out.push_str("\n\n");
            }
            DisplayContentBlock::Thinking { thinking } => {
                let cleaned = redact(thinking);
                out.push_str("> **Thinking**\n>\n");
                for line in cleaned.lines() {
                    out.push_str("> ");
                    out.push_str(line);
                    out.push('\n');
                }
                out.push('\n');
            }
            DisplayContentBlock::Reasoning { text } => {
                let cleaned = redact(text);
                out.push_str("> **Reasoning**\n>\n");
                for line in cleaned.lines() {
                    out.push_str("> ");
                    out.push_str(line);
                    out.push('\n');
                }
                out.push('\n');
            }
            DisplayContentBlock::ToolUse { name, input, .. } => {
                let cleaned = redact(input);
                if slim {
                    if cleaned.is_empty() {
                        out.push_str(&format!("> Tool `{name}`\n\n"));
                    } else {
                        out.push_str(&format!("> Tool `{name}`: {cleaned}\n\n"));
                    }
                } else {
                    out.push_str(&format!("**Tool: `{name}`**\n\n"));
                    fenced("json", &cleaned, out);
                }
            }
            DisplayContentBlock::FunctionCall {
                name, arguments, ..
            } => {
                let cleaned = redact(arguments);
                if slim {
                    if cleaned.is_empty() {
                        out.push_str(&format!("> Tool `{name}`\n\n"));
                    } else {
                        out.push_str(&format!("> Tool `{name}`: {cleaned}\n\n"));
                    }
                } else {
                    out.push_str(&format!("**Function: `{name}`**\n\n"));
                    fenced("json", &cleaned, out);
                }
            }
            DisplayContentBlock::ToolResult {
                content, is_error, ..
            } => {
                let cleaned = redact(content);
                if slim {
                    out.push_str(&format!("> Error: {cleaned}\n\n"));
                } else {
                    out.push_str(if *is_error {
                        "**Tool Result (error)**\n\n"
                    } else {
                        "**Tool Result**\n\n"
                    });
                    fenced("", &cleaned, out);
                }
            }
            DisplayContentBlock::FunctionCallOutput { output, .. } => {
                let cleaned = redact(output);
                out.push_str("**Function Output**\n\n");
                fenced("", &cleaned, out);
            }
        }
    }
}

// ── Secret redaction (pure std, zero extra dependencies) ──

const MAX_JSON_REDACT_DEPTH: usize = 6;

/// Redact PEM private keys, known provider API tokens, Bearer headers,
/// URL credentials, and common secret env/config assignments.
///
/// When `input` is a valid JSON object or array (such as tool arguments when
/// `slim` is disabled, including double-encoded JSON strings in Antigravity
/// transcripts), parses it recursively so arbitrarily nested JSON string
/// escapes (`\\n`, `\\\"`, etc.) are decoded cleanly before redaction.
/// Returns `(redacted_text, replacement_count)`.
pub(crate) fn redact_secrets(input: &str) -> (String, usize) {
    if let Some(redacted) = try_redact_json(input, 0) {
        return redacted;
    }
    redact_text_secrets(input)
}

fn redact_text_secrets(input: &str) -> (String, usize) {
    let mut total = 0usize;
    let (step1, c1) = redact_pem_blocks(input);
    total += c1;
    let (step2, c2) = redact_url_credentials(&step1);
    total += c2;
    let (step3, c3) = redact_bearer_tokens(&step2);
    total += c3;
    let (step4, c4) = redact_prefixed_tokens(&step3);
    total += c4;
    let (step5, c5) = redact_secret_assignments(&step4);
    total += c5;
    (step5, total)
}

fn try_redact_json(input: &str, depth: usize) -> Option<(String, usize)> {
    if depth >= MAX_JSON_REDACT_DEPTH {
        return None;
    }
    let trimmed = input.trim();
    let looks_structured = (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'));
    if !looks_structured {
        return None;
    }
    // Validates the text and limits its nesting, which `JsonNode::parse` relies on.
    serde_json::from_str::<serde_json::Value>(trimmed).ok()?;
    let root = JsonNode::parse(trimmed, &mut 0)?;
    let mut edits = Vec::new();
    let hits = redact_json_node(root, trimmed, depth, &mut edits);
    if hits == 0 {
        return Some((input.to_string(), 0));
    }
    // Only the secrets are replaced: writing the parsed value out again would
    // sort the keys and round large numbers.
    edits.sort_by_key(|(span, _)| span.start);
    let lead_len = input.len() - input.trim_start().len();
    let mut out = String::with_capacity(input.len());
    out.push_str(&input[..lead_len]);
    let mut copied = 0usize;
    for (span, replacement) in edits {
        out.push_str(&trimmed[copied..span.start]);
        out.push_str(&replacement);
        copied = span.end;
    }
    out.push_str(&trimmed[copied..]);
    out.push_str(&input[lead_len + trimmed.len()..]);
    Some((out, hits))
}

/// A replacement for a byte range of the JSON source; ranges never overlap.
type JsonEdit = (Range<usize>, String);

/// A JSON value together with its place in the source text.
struct JsonNode {
    span: Range<usize>,
    kind: JsonKind,
}

enum JsonKind {
    Object(Vec<(JsonNode, JsonNode)>),
    Array(Vec<JsonNode>),
    /// Decoded text; `changed` once it no longer matches the source.
    String { text: String, changed: bool },
    /// Number, boolean or null.
    Scalar,
}

impl JsonNode {
    /// Read the value at `pos`. `source` must be valid JSON.
    fn parse(source: &str, pos: &mut usize) -> Option<Self> {
        let bytes = source.as_bytes();
        skip_json_whitespace(bytes, pos);
        let start = *pos;
        let kind = match bytes.get(start)? {
            b'{' => {
                *pos += 1;
                let mut entries = Vec::new();
                while !at_json_end(bytes, pos, b'}')? {
                    let key = Self::parse(source, pos)?;
                    skip_json_whitespace(bytes, pos);
                    if bytes.get(*pos) != Some(&b':') {
                        return None;
                    }
                    *pos += 1;
                    entries.push((key, Self::parse(source, pos)?));
                }
                JsonKind::Object(entries)
            }
            b'[' => {
                *pos += 1;
                let mut items = Vec::new();
                while !at_json_end(bytes, pos, b']')? {
                    items.push(Self::parse(source, pos)?);
                }
                JsonKind::Array(items)
            }
            b'"' => {
                *pos += 1;
                while *bytes.get(*pos)? != b'"' {
                    *pos += if bytes[*pos] == b'\\' { 2 } else { 1 };
                }
                *pos += 1;
                JsonKind::String {
                    text: serde_json::from_str(&source[start..*pos]).ok()?,
                    changed: false,
                }
            }
            _ => {
                while bytes.get(*pos).is_some_and(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')
                }) {
                    *pos += 1;
                }
                if *pos == start {
                    return None;
                }
                JsonKind::Scalar
            }
        };
        Some(Self { span: start..*pos, kind })
    }

    fn text(&self) -> Option<&str> {
        match &self.kind {
            JsonKind::String { text, .. } => Some(text),
            _ => None,
        }
    }
}

fn skip_json_whitespace(bytes: &[u8], pos: &mut usize) {
    while matches!(bytes.get(*pos), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        *pos += 1;
    }
}

/// Move to the next element of an object or array; `true` after its `close`.
fn at_json_end(bytes: &[u8], pos: &mut usize, close: u8) -> Option<bool> {
    skip_json_whitespace(bytes, pos);
    let next = *bytes.get(*pos)?;
    if next == close || next == b',' {
        *pos += 1;
    }
    Some(next == close)
}

fn json_string(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

fn redact_json_node(
    node: JsonNode,
    source: &str,
    depth: usize,
    edits: &mut Vec<JsonEdit>,
) -> usize {
    match node.kind {
        JsonKind::Object(entries) => {
            let mut count = 0usize;
            let mut names: HashSet<String> = entries
                .iter()
                .filter_map(|(key, _)| key.text().map(str::to_string))
                .collect();
            for (key, value) in entries {
                let name = key.text().unwrap_or_default();
                if is_secret_key_name(name) && is_secret_json_scalar(&value, source) {
                    edits.push((value.span, json_string("[REDACTED]")));
                    count += 1;
                } else {
                    count += redact_json_node(value, source, depth, edits);
                }
                // A credential can be the key itself, e.g. `{"ghp_...": "alice"}`.
                let (safe_key, key_hits) = redact_text_secrets(name);
                if key_hits == 0 {
                    continue;
                }
                count += key_hits;
                // Two redacted keys must not end up with the same name.
                names.remove(name);
                let mut unique_key = safe_key.clone();
                let mut n = 2usize;
                while !names.insert(unique_key.clone()) {
                    unique_key = format!("{safe_key}_{n}");
                    n += 1;
                }
                edits.push((key.span, json_string(&unique_key)));
            }
            count
        }
        JsonKind::Array(mut items) => {
            let split_keys = redact_split_pem(&mut items, edits);
            split_keys
                + items
                    .into_iter()
                    .map(|item| redact_json_node(item, source, depth, edits))
                    .sum::<usize>()
        }
        JsonKind::String { text, changed } => {
            let (cleaned, hits) =
                try_redact_json(&text, depth + 1).unwrap_or_else(|| redact_text_secrets(&text));
            if hits > 0 || changed {
                edits.push((node.span, json_string(&cleaned)));
            }
            hits
        }
        JsonKind::Scalar => 0,
    }
}

/// Whether the value of a secret-named JSON key is worth masking.
fn is_secret_json_scalar(value: &JsonNode, source: &str) -> bool {
    match &value.kind {
        JsonKind::String { text, .. } => {
            text.len() >= 8
                && !is_placeholder_value(text)
                && !text.starts_with('$')
                && !text.contains(' ')
        }
        // `true`, `false` and `null` are shorter than this.
        JsonKind::Scalar => source[value.span.clone()].len() >= 8,
        _ => false,
    }
}

/// Where a private key starts in `text` when its END marker is not in `text`.
fn unclosed_pem_start(text: &str) -> Option<usize> {
    const BEGIN: &str = "-----BEGIN ";
    let start = text.rfind(BEGIN)?;
    let label = &text[start + BEGIN.len()..];
    let label_len = label.find("-----")?;
    let is_private_key =
        label[..label_len].contains("PRIVATE KEY") && !label[..label_len].contains('\n');
    (is_private_key && !label[label_len..].contains("-----END ")).then_some(start)
}

/// End offset of a private key END marker in `text`.
fn pem_end(text: &str) -> Option<usize> {
    const TAIL: &str = "PRIVATE KEY-----";
    let end = text.find("-----END ")?;
    text[end..].find(TAIL).map(|offset| end + offset + TAIL.len())
}

/// Redact private keys stored as an array of lines. Without an END marker only
/// the following base64-looking lines are treated as part of the key.
fn redact_split_pem(items: &mut Vec<JsonNode>, edits: &mut Vec<JsonEdit>) -> usize {
    let mut count = 0usize;
    let mut index = 0usize;
    while index < items.len() {
        let Some(start) = items[index].text().and_then(unclosed_pem_start) else {
            index += 1;
            continue;
        };
        let following: Vec<&str> = items[index + 1..].iter().map_while(JsonNode::text).collect();
        let closing = following
            .iter()
            .enumerate()
            .find_map(|(offset, line)| pem_end(line).map(|end| (offset, end)));
        let (consumed, rest) = match closing {
            Some((offset, end)) => (offset + 1, following[offset][end..].to_string()),
            None => {
                let body_lines = following
                    .iter()
                    .take_while(|line| {
                        let line = line.trim();
                        !line.is_empty()
                            && line.bytes().all(|b| {
                                b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
                            })
                    })
                    .count();
                (body_lines, String::new())
            }
        };
        let before = items[index]
            .text()
            .map(|text| text[..start].to_string())
            .unwrap_or_default();
        items[index].kind = JsonKind::String {
            text: format!("{before}[REDACTED_PRIVATE_KEY]"),
            changed: true,
        };
        // Text after the END marker stays, in the entry it was in.
        let removed = if rest.trim().is_empty() {
            consumed
        } else {
            items[index + consumed].kind = JsonKind::String { text: rest, changed: true };
            consumed - 1
        };
        if removed > 0 {
            let span = items[index].span.end..items[index + removed].span.end;
            edits.push((span, String::new()));
            items.drain(index + 1..=index + removed);
        }
        count += 1;
        index += 1;
    }
    count
}

fn redact_pem_blocks(input: &str) -> (String, usize) {
    if !input.contains("PRIVATE KEY-----") {
        return (input.to_string(), 0);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut count = 0usize;
    while let Some(begin) = rest.find("-----BEGIN ") {
        let after_begin = &rest[begin..];
        let Some(close_rel) = after_begin[5..].find("-----") else {
            out.push_str(&rest[..begin + 11]);
            rest = &rest[begin + 11..];
            continue;
        };
        let header_finish = 5 + close_rel + 5;
        let header = &after_begin[..header_finish];
        if !header.contains("PRIVATE KEY") || header.contains('\n') {
            out.push_str(&rest[..begin + header_finish]);
            rest = &rest[begin + header_finish..];
            continue;
        }
        out.push_str(&rest[..begin]);
        let body = &after_begin[header_finish..];
        if let Some(end_marker) = body.find("-----END ") {
            let tail = &body[end_marker..];
            let block_end = tail
                .find("PRIVATE KEY-----")
                .map_or(body.len(), |offset| end_marker + offset + "PRIVATE KEY-----".len());
            out.push_str("[REDACTED_PRIVATE_KEY]");
            count += 1;
            rest = &body[block_end..];
        } else {
            out.push_str("[REDACTED_PRIVATE_KEY]");
            count += 1;
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    (out, count)
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
}

/// Whether `bytes[..end]` ends with an unescaped `\n`, `\r`, or `\t` JSON
/// escape sequence (an odd number of backslashes preceding `n`, `r`, or `t`).
fn ends_with_escaped_ws(bytes: &[u8], end: usize) -> bool {
    if end < 2 || !matches!(bytes[end - 1], b'n' | b'r' | b't') {
        return false;
    }
    let mut backslashes = 0usize;
    let mut pos = end - 1;
    while pos > 0 && bytes[pos - 1] == b'\\' {
        backslashes += 1;
        pos -= 1;
    }
    backslashes & 1 == 1
}

fn is_boundary_before(bytes: &[u8], index: usize) -> bool {
    index == 0 || !is_token_char(bytes[index - 1]) || ends_with_escaped_ws(bytes, index)
}

fn is_placeholder_value(val: &str) -> bool {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return true;
    }
    let upper = trimmed.to_ascii_uppercase();
    trimmed.starts_with('<')
        || trimmed.starts_with("${")
        || trimmed.starts_with("$ENV")
        || trimmed.starts_with("[REDACTED")
        || trimmed.chars().all(|c| c == '*' || c == 'x' || c == 'X' || c == '.')
        || upper.starts_with("YOUR_")
        || upper.starts_with("REPLACE_")
        || upper.starts_with("EXAMPLE")
        || upper.starts_with("DUMMY")
        || upper.starts_with("TEST_KEY")
        || matches!(
            upper.as_str(),
            "TRUE" | "FALSE" | "NULL" | "NONE" | "UNDEFINED" | "REDACTED" | "CHANGEME" | "TODO"
        )
}

fn redact_url_credentials(input: &str) -> (String, usize) {
    if !input.contains("://") || !input.contains('@') {
        return (input.to_string(), 0);
    }
    const SCHEMES: [&str; 10] = [
        "https://",
        "http://",
        "postgresql://",
        "postgres://",
        "mysql://",
        "mongodb+srv://",
        "mongodb://",
        "redis://",
        "amqp://",
        "sftp://",
    ];
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut count = 0usize;
    while cursor < input.len() {
        let rest = &input[cursor..];
        let Some(rel_sep) = rest.find("://") else {
            out.push_str(rest);
            break;
        };
        let sep_pos = cursor + rel_sep;
        let scheme_match = SCHEMES.iter().find(|scheme| {
            let prefix_len = scheme.len() - 3;
            sep_pos >= prefix_len
                && input.is_char_boundary(sep_pos - prefix_len)
                && input[sep_pos - prefix_len..sep_pos + 3].eq_ignore_ascii_case(scheme)
        });
        if scheme_match.is_none() {
            out.push_str(&input[cursor..sep_pos + 3]);
            cursor = sep_pos + 3;
            continue;
        }
        let authority_start = sep_pos + 3;
        let authority_tail = &input[authority_start..];
        let authority_end = authority_tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '/' | '?' | '#' | '"' | '\'' | '\\' | ')' | '>' | ']')
            })
            .unwrap_or(authority_tail.len());
        let authority = &authority_tail[..authority_end];
        if let Some(at_pos) = authority.rfind('@') {
            let userinfo = &authority[..at_pos];
            if let Some(colon_pos) = userinfo.find(':') {
                let password = &userinfo[colon_pos + 1..];
                if !password.is_empty() && !is_placeholder_value(password) {
                    out.push_str(&input[cursor..authority_start + colon_pos + 1]);
                    out.push_str("[REDACTED]");
                    out.push_str(&authority[at_pos..]);
                    count += 1;
                    cursor = authority_start + authority_end;
                    continue;
                }
            }
        }
        out.push_str(&input[cursor..authority_start + authority_end]);
        cursor = authority_start + authority_end;
    }
    (out, count)
}

fn redact_bearer_tokens(input: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;
    while i < bytes.len() {
        if i + 7 <= bytes.len()
            && is_boundary_before(bytes, i)
            && input.is_char_boundary(i)
            && input.is_char_boundary(i + 6)
            && input[i..i + 6].eq_ignore_ascii_case("bearer")
        {
            let mut tok_start = i + 6;
            let mut has_ws = false;
            while tok_start < bytes.len() {
                if matches!(bytes[tok_start], b' ' | b'\t') {
                    tok_start += 1;
                    has_ws = true;
                } else if tok_start + 1 < bytes.len()
                    && bytes[tok_start] == b'\\'
                    && bytes[tok_start + 1] == b't'
                {
                    tok_start += 2;
                    has_ws = true;
                } else {
                    break;
                }
            }
            if has_ws {
                let mut tok_end = tok_start;
                while tok_end < bytes.len()
                    && (bytes[tok_end].is_ascii_alphanumeric()
                        || matches!(bytes[tok_end], b'_' | b'-' | b'.' | b'+' | b'/' | b'='))
                {
                    tok_end += 1;
                }
                let token = &input[tok_start..tok_end];
                if token.len() >= 20 && !is_placeholder_value(token) {
                    out.push_str(&input[i..tok_start]);
                    out.push_str("[REDACTED]");
                    count += 1;
                    i = tok_end;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

fn match_prefixed_token(slice: &str) -> Option<usize> {
    const PREFIXES: [(&str, usize); 28] = [
        ("github_pat_", 30),
        ("sk_live_", 24),
        ("sk_test_", 24),
        ("rk_live_", 24),
        ("rk_test_", 24),
        ("pk_live_", 24),
        ("whsec_", 24),
        ("sk-ant-", 24),
        ("sk-proj-", 24),
        ("sk-live-", 24),
        ("sk-test-", 24),
        ("sk-", 24),
        ("ghp_", 24),
        ("gho_", 24),
        ("ghu_", 24),
        ("ghs_", 24),
        ("ghr_", 24),
        ("AIza", 35),
        ("xoxb-", 24),
        ("xoxp-", 24),
        ("xoxa-", 24),
        ("xoxr-", 24),
        ("xoxs-", 24),
        ("glpat-", 24),
        ("npm_", 24),
        ("pypi-", 24),
        ("sbp_", 24),
        ("hf_", 24),
    ];
    let bytes = slice.as_bytes();
    for (prefix, min_len) in PREFIXES {
        if slice.starts_with(prefix) {
            let mut end = prefix.len();
            while end < bytes.len()
                && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'-'))
            {
                end += 1;
            }
            if end >= min_len {
                let candidate = &slice[..end];
                let body = &candidate[prefix.len()..];
                if !is_placeholder_value(body)
                    && body.bytes().any(|b| b.is_ascii_digit())
                    && body.bytes().any(|b| b.is_ascii_alphabetic())
                {
                    return Some(end);
                }
            }
        }
    }
    // SendGrid API keys: SG.<id>.<secret>
    if slice.starts_with("SG.") {
        let mut end = 3usize;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'-' | b'.'))
        {
            end += 1;
        }
        let candidate = &slice[..end];
        if candidate.len() >= 30 && candidate.matches('.').count() == 2 {
            return Some(end);
        }
    }
    // AWS access key IDs: AKIA/ASIA + 16 uppercase alphanumeric chars.
    if (slice.starts_with("AKIA") || slice.starts_with("ASIA")) && bytes.len() >= 20 {
        let end = bytes[4..]
            .iter()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            .count()
            + 4;
        if end == 20 && (bytes.len() == 20 || !is_token_char(bytes[20])) {
            return Some(20);
        }
    }
    // JWT tokens: eyJ<header>.eyJ<payload>.<sig>
    if slice.starts_with("eyJ") {
        let mut end = 0usize;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'-' | b'.'))
        {
            end += 1;
        }
        let candidate = &slice[..end];
        let mut parts = candidate.split('.');
        if let (Some(h), Some(p), Some(s), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            if h.len() >= 10 && p.starts_with("eyJ") && p.len() >= 10 && s.len() >= 10 {
                return Some(end);
            }
        }
    }
    None
}

fn redact_prefixed_tokens(input: &str) -> (String, usize) {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let mut count = 0usize;
    while i < bytes.len() {
        if is_boundary_before(bytes, i) && input.is_char_boundary(i) {
            if let Some(len) = match_prefixed_token(&input[i..]) {
                out.push_str("[REDACTED]");
                count += 1;
                i += len;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

/// Normalize camelCase, PascalCase, kebab-case, and snake_case keys into
/// `SCREAMING_SNAKE_CASE` so `apiKey`, `accessToken`, `clientSecret`, and
/// `x-api-key` match the same secret suffix table as `API_KEY`.
fn normalize_key_to_screaming_snake(key: &str) -> String {
    let bytes = key.as_bytes();
    let mut out = String::with_capacity(key.len() + 4);
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'-' {
            out.push('_');
            continue;
        }
        if b.is_ascii_uppercase() && idx > 0 {
            let prev = bytes[idx - 1];
            let next_is_lower = bytes.get(idx + 1).is_some_and(u8::is_ascii_lowercase);
            if prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_is_lower)
            {
                out.push('_');
            }
        }
        out.push(b.to_ascii_uppercase() as char);
    }
    out
}

fn is_secret_key_name(key: &str) -> bool {
    let upper = normalize_key_to_screaming_snake(key);
    const SUFFIXES: [&str; 15] = [
        "API_KEY",
        "API_SECRET",
        "SECRET_KEY",
        "SECRET_ACCESS_KEY",
        "ACCESS_KEY",
        "PRIVATE_KEY",
        "SIGNING_KEY",
        "ENCRYPTION_KEY",
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "CREDENTIALS",
        "PASSPHRASE",
    ];
    SUFFIXES.iter().any(|suffix| {
        upper == *suffix
            || (upper.len() > suffix.len()
                && upper.ends_with(suffix)
                && upper.as_bytes()[upper.len() - suffix.len() - 1] == b'_')
    })
}

fn redact_secret_assignments(input: &str) -> (String, usize) {
    let mut out = String::with_capacity(input.len());
    let mut count = 0usize;
    for (line_idx, line) in input.split('\n').enumerate() {
        if line_idx > 0 {
            out.push('\n');
        }
        let (redacted_line, line_hits) = redact_secret_assignment_line(line);
        count += line_hits;
        out.push_str(&redacted_line);
    }
    (out, count)
}

#[derive(Clone, Copy)]
enum ValueQuote {
    None,
    Plain(u8),
    Escaped(u8),
}

fn skip_inline_ws(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        if matches!(bytes[pos], b' ' | b'\t') {
            pos += 1;
        } else if pos + 1 < bytes.len() && bytes[pos] == b'\\' && bytes[pos + 1] == b't' {
            pos += 2;
        } else {
            break;
        }
    }
    pos
}

fn redact_secret_assignment_line(line: &str) -> (String, usize) {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0usize;
    let mut count = 0usize;
    while i < bytes.len() {
        // Consume JSON escape pairs (`\n`, `\r`, `\t`, `\\`) as separators so
        // `user: x\npassword: secret` reads key `password` instead of `npassword`,
        // while keeping an escaped backslash before `n` (`\\n...`) intact.
        if bytes[i] == b'\\'
            && i + 1 < bytes.len()
            && matches!(bytes[i + 1], b'\\' | b'n' | b'r' | b't')
        {
            out.push_str(&line[i..i + 2]);
            i += 2;
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let key_start = i;
            let mut key_end = i;
            while key_end < bytes.len()
                && (bytes[key_end].is_ascii_alphanumeric() || matches!(bytes[key_end], b'_' | b'-'))
            {
                key_end += 1;
            }
            let key = &line[key_start..key_end];
            if is_secret_key_name(key) {
                let mut sep = key_end;
                // Optional closing quote for JSON keys (`"api_key": "..."`) or
                // escaped JSON keys inside tool payloads (`\"api_key\":\"...\"`).
                if sep + 1 < bytes.len()
                    && bytes[sep] == b'\\'
                    && matches!(bytes[sep + 1], b'"' | b'\'')
                {
                    sep += 2;
                } else if sep < bytes.len() && matches!(bytes[sep], b'"' | b'\'') {
                    sep += 1;
                }
                sep = skip_inline_ws(bytes, sep);
                if sep < bytes.len() && matches!(bytes[sep], b'=' | b':') {
                    let val_start = skip_inline_ws(bytes, sep + 1);
                    if val_start < bytes.len() {
                        let (quote, content_start) = if val_start + 1 < bytes.len()
                            && bytes[val_start] == b'\\'
                            && matches!(bytes[val_start + 1], b'"' | b'\'')
                        {
                            (ValueQuote::Escaped(bytes[val_start + 1]), val_start + 2)
                        } else if matches!(bytes[val_start], b'"' | b'\'') {
                            (ValueQuote::Plain(bytes[val_start]), val_start + 1)
                        } else {
                            (ValueQuote::None, val_start)
                        };
                        let mut content_end = content_start;
                        match quote {
                            ValueQuote::Escaped(q) => {
                                let mut found_close = false;
                                let mut first_escaped_break: Option<usize> = None;
                                while content_end < bytes.len() {
                                    if bytes[content_end] == b'\\' {
                                        if content_end + 1 < bytes.len()
                                            && bytes[content_end + 1] == q
                                        {
                                            found_close = true;
                                            break;
                                        }
                                        if first_escaped_break.is_none()
                                            && content_end + 1 < bytes.len()
                                            && matches!(bytes[content_end + 1], b'n' | b'r')
                                        {
                                            first_escaped_break = Some(content_end);
                                        }
                                        content_end +=
                                            if content_end + 1 < bytes.len() { 2 } else { 1 };
                                        continue;
                                    }
                                    if bytes[content_end] == q {
                                        // Unescaped outer quote reached before matching `\"`.
                                        break;
                                    }
                                    content_end += 1;
                                }
                                if !found_close {
                                    if let Some(pos) = first_escaped_break {
                                        content_end = pos;
                                    }
                                }
                            }
                            ValueQuote::Plain(q) => {
                                let mut found_close = false;
                                let mut first_escaped_break: Option<usize> = None;
                                while content_end < bytes.len() {
                                    if bytes[content_end] == b'\\' && content_end + 1 < bytes.len()
                                    {
                                        if first_escaped_break.is_none()
                                            && matches!(bytes[content_end + 1], b'n' | b'r')
                                        {
                                            first_escaped_break = Some(content_end);
                                        }
                                        content_end += 2;
                                        continue;
                                    }
                                    if bytes[content_end] == q {
                                        found_close = true;
                                        break;
                                    }
                                    content_end += 1;
                                }
                                if !found_close {
                                    if let Some(pos) = first_escaped_break {
                                        content_end = pos;
                                    }
                                }
                            }
                            ValueQuote::None => {
                                while content_end < bytes.len()
                                    && !bytes[content_end].is_ascii_whitespace()
                                    && !matches!(
                                        bytes[content_end],
                                        b',' | b';' | b')' | b'}' | b']' | b'"' | b'\'' | b'\\'
                                    )
                                {
                                    content_end += 1;
                                }
                            }
                        }
                        if line.is_char_boundary(content_start)
                            && line.is_char_boundary(content_end)
                        {
                            let raw_val = &line[content_start..content_end];
                            if raw_val.len() >= 8
                                && !is_placeholder_value(raw_val)
                                && !raw_val.starts_with('$')
                                && !raw_val.contains(' ')
                            {
                                out.push_str(&line[key_start..content_start]);
                                out.push_str("[REDACTED]");
                                count += 1;
                                i = content_end;
                                continue;
                            }
                        }
                    }
                }
            }
            out.push_str(key);
            i = key_end;
            continue;
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_common_secret_patterns_without_false_positives() {
        let sample = concat!(
            "OPENAI_API_KEY=sk-proj-1234567890abcdefghijklmnop\n",
            "GITHUB_TOKEN=ghp_1234567890abcdefghijklmnop1234\n",
            "Authorization: Bearer abcdef1234567890ghijklmnop\n",
            "DATABASE_URL=postgres://admin:S3cr3tP4ss!@db.example.com:5432/app\n",
            "AWS_KEY=AKIAIOSFODNN7EXAMPLE\n",
            "\"client_secret\": \"my_super_secret_98765\"\n",
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAtest\n-----END RSA PRIVATE KEY-----\n",
            "SAFE_PLACEHOLDER_API_KEY=<YOUR_API_KEY>\n",
            "PASSWORD=null\n",
            "normal url https://example.com/docs and identifier sk-short\n",
        );

        let (redacted, hits) = redact_secrets(sample);
        assert!(hits >= 7, "expected >= 7 redactions, got {hits}: {redacted}");
        assert!(!redacted.contains("sk-proj-1234567890"));
        assert!(!redacted.contains("ghp_1234567890"));
        assert!(!redacted.contains("abcdef1234567890ghijklmnop"));
        assert!(!redacted.contains("S3cr3tP4ss!"));
        assert!(!redacted.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(!redacted.contains("my_super_secret_98765"));
        assert!(!redacted.contains("MIIEpAIBAAKCAQEAtest"));
        assert!(redacted.contains("[REDACTED_PRIVATE_KEY]"));
        assert!(redacted.contains("postgres://admin:[REDACTED]@db.example.com:5432/app"));
        // Placeholders and normal prose remain untouched.
        assert!(redacted.contains("<YOUR_API_KEY>"));
        assert!(redacted.contains("PASSWORD=null"));
        assert!(redacted.contains("https://example.com/docs"));
        assert!(redacted.contains("sk-short"));
    }

    #[test]
    fn slimming_strips_wrappers_noise_and_duplicate_errors() {
        let messages = vec![
            DisplayMessage {
                uuid: Some("1".into()),
                parent_uuid: None,
                role: "user".into(),
                timestamp: None,
                model: None,
                content: vec![DisplayContentBlock::Text {
                    text: "<USER_REQUEST>\n实现 handoff 提取\n</USER_REQUEST>\n<ADDITIONAL_METADATA>ignored</ADDITIONAL_METADATA>".into(),
                }],
            },
            DisplayMessage {
                uuid: Some("2".into()),
                parent_uuid: None,
                role: "assistant".into(),
                timestamp: None,
                model: Some("gemini-4".into()),
                content: vec![
                    DisplayContentBlock::Thinking {
                        thinking: "verbose internal thought".into(),
                    },
                    DisplayContentBlock::Text {
                        text: "已完成方案设计".into(),
                    },
                    DisplayContentBlock::FunctionCall {
                        name: "run_command".into(),
                        arguments: "{\"CommandLine\":\"cargo test\"}".into(),
                        call_id: "c1".into(),
                    },
                ],
            },
            DisplayMessage {
                uuid: Some("3".into()),
                parent_uuid: None,
                role: "tool".into(),
                timestamp: None,
                model: None,
                content: vec![
                    DisplayContentBlock::FunctionCallOutput {
                        call_id: "c1".into(),
                        output: "huge ok stdout...".into(),
                    },
                    DisplayContentBlock::ToolResult {
                        tool_use_id: "c2".into(),
                        content: "compile error: missing field".into(),
                        is_error: true,
                    },
                    DisplayContentBlock::ToolResult {
                        tool_use_id: "c3".into(),
                        content: "compile error: missing field".into(),
                        is_error: true,
                    },
                ],
            },
            DisplayMessage {
                uuid: Some("4".into()),
                parent_uuid: None,
                role: "system".into(),
                timestamp: None,
                model: None,
                content: vec![DisplayContentBlock::Text {
                    text: "subagent report".into(),
                }],
            },
        ];

        let (slimmed, omitted) = slim_messages(messages);
        assert_eq!(omitted, 3); // thinking + ok output + duplicate error
        assert_eq!(slimmed.len(), 4);
        assert_eq!(slimmed[3].content.len(), 1);
        assert!(matches!(
            &slimmed[0].content[0],
            DisplayContentBlock::Text { text } if text == "实现 handoff 提取"
        ));
        assert_eq!(slimmed[1].content.len(), 2);
        assert!(matches!(
            &slimmed[1].content[1],
            DisplayContentBlock::FunctionCall { arguments, .. } if arguments == "cargo test"
        ));
        assert_eq!(slimmed[2].content.len(), 1);
    }

    #[test]
    fn redacts_camel_case_aws_jwt_npm_stripe_and_escaped_json_secrets() {
        let npm_tok = ["npm_", "1234567890abcdefghijklmno"].concat();
        let stripe_live = ["sk_", "live_", "51AbCdEfGhIjKlMnOpQrStUv1234"].concat();
        let stripe_test = ["sk_", "test_", "51AbCdEfGhIjKlMnOpQrStUv5678"].concat();
        let sample = [
            "{\"apiKey\": \"my_camel_api_key_98765\", \"accessToken\": \"my_access_tok_54321\", \"clientSecret\": \"my_client_sec_11223\"}".to_string(),
            "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
            "JWT_SECRET=super_jwt_signing_secret_999".to_string(),
            format!("NPM_TOKEN={npm_tok}"),
            format!("STRIPE_LIVE={stripe_live}"),
            format!("STRIPE_TEST={stripe_test}"),
            "raw tool payload: {\\\"api_key\\\":\\\"escaped_secret_val_42\\\",\\\"clientSecret\\\":\\\"escaped_client_9999\\\"}".to_string(),
            "safe counters: max_tokens=12345678, tokenCount=99999999".to_string(),
        ]
        .join("\n");

        let (redacted, hits) = redact_secrets(&sample);
        assert!(hits >= 10, "expected >= 10 redactions, got {hits}: {redacted}");
        for leaked in [
            "my_camel_api_key_98765",
            "my_access_tok_54321",
            "my_client_sec_11223",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "super_jwt_signing_secret_999",
            npm_tok.as_str(),
            stripe_live.as_str(),
            stripe_test.as_str(),
            "escaped_secret_val_42",
            "escaped_client_9999",
        ] {
            assert!(!redacted.contains(leaked), "leaked `{leaked}` in:\n{redacted}");
        }
        assert!(redacted.contains(r#"{\"api_key\":\"[REDACTED]\",\"clientSecret\":\"[REDACTED]\"}"#));
        assert!(redacted.contains("max_tokens=12345678"));
        assert!(redacted.contains("tokenCount=99999999"));
    }

    #[test]
    fn redacts_secrets_after_json_escaped_newlines_and_tabs() {
        let ghp_tok = ["ghp_", "1234567890abcdefghijklmnop1234"].concat();
        let aws_id = ["AKIA", "IOSFODNN7EXAMPLE"].concat();
        let sample = [
            r#"{"content":"user: x\npassword: hunter2secret\ntoken=env_tok_987654321\r\napi_key:\tmy_tab_key_556677"}"#.to_string(),
            format!(r#"{{"keys":"header:\n{ghp_tok}\n\t{aws_id}\nBearer abcdef1234567890ghijklmnop"}}"#),
            r#"{"db":"postgres://admin:S3cr3tP4ss!@db.example.com\ncontact=ops@example.com"}"#.to_string(),
            r#"{"win_path":"C:\\new_folder\\npassword_file"}"#.to_string(),
        ]
        .join("\n");

        let (redacted, hits) = redact_secrets(&sample);
        assert!(hits >= 7, "expected >= 7 redactions, got {hits}:\n{redacted}");
        for leaked in [
            "hunter2secret",
            "env_tok_987654321",
            "my_tab_key_556677",
            ghp_tok.as_str(),
            aws_id.as_str(),
            "abcdef1234567890ghijklmnop",
            "S3cr3tP4ss!",
        ] {
            assert!(!redacted.contains(leaked), "leaked `{leaked}` in:\n{redacted}");
        }
        assert!(redacted.contains(r#"\npassword: [REDACTED]\ntoken=[REDACTED]\r\napi_key:\t[REDACTED]"#));
        assert!(redacted.contains(r#"\n[REDACTED]\n\t[REDACTED]\nBearer [REDACTED]"#));
        assert!(redacted.contains(r#"postgres://admin:[REDACTED]@db.example.com\ncontact=ops@example.com"#));
        assert!(redacted.contains(r#"C:\\new_folder\\npassword_file"#));
    }

    #[test]
    fn redacts_quoted_secrets_containing_escaped_newlines_and_nested_json_payloads() {
        // Standalone JSON strings with `\n` inside secret values.
        let (r1, h1) = redact_secrets(r#"{"password": "p@ss\nw0rd-very-secret"}"#);
        assert_eq!(h1, 1);
        assert_eq!(r1, r#"{"password": "[REDACTED]"}"#);

        let (r2, h2) = redact_secrets(r#"{"password": "abcdefgh\nijklmnop"}"#);
        assert_eq!(h2, 1);
        assert_eq!(r2, r#"{"password": "[REDACTED]"}"#);

        // Non-JSON text (prose / truncated JSON) exercises Plain and Escaped quote scanners directly.
        let prose = [
            r#"note: {"password": "p@ss\nw0rd-very-secret"}"#,
            r#"note: {"password": "abcdefgh\nijklmnop"}"#,
            r#"escaped: {\"password\":\"p@ss\nw0rd-very-secret\"}"#,
            r#"unclosed plain: {"content":"TOKEN='unclosed_secret_123\nOTHER=hello"}"#,
            r#"unclosed escaped: {"content":"TOKEN=\"unclosed_secret_456\nOTHER=hello"}"#,
        ]
        .join("\n");
        let (redacted_prose, prose_hits) = redact_secrets(&prose);
        assert_eq!(prose_hits, 5, "unexpected hits in:\n{redacted_prose}");
        for leaked in [
            "p@ss",
            "w0rd-very-secret",
            "abcdefgh",
            "ijklmnop",
            "unclosed_secret_123",
            "unclosed_secret_456",
        ] {
            assert!(
                !redacted_prose.contains(leaked),
                "leaked `{leaked}` in:\n{redacted_prose}"
            );
        }
        assert!(redacted_prose.contains(r#"note: {"password": "[REDACTED]"}"#));
        assert!(redacted_prose.contains(r#"escaped: {\"password\":\"[REDACTED]\"}"#));
        assert!(redacted_prose.contains(r#"TOKEN='[REDACTED]\nOTHER=hello"#));
        assert!(redacted_prose.contains(r#"TOKEN=\"[REDACTED]\nOTHER=hello"#));

        // Double-encoded JSON payload (e.g. Antigravity transcript tool args with `\\n`).
        let ghp_tok = ["ghp_", "1234567890abcdefghijklmnop1234"].concat();
        let inner = format!(
            r#"{{"content":"user: x\npassword: hunter2secret\n{ghp_tok}","win_path":"C:\\new_folder\\npassword_file"}}"#
        );
        let outer = serde_json::json!({ "args": inner }).to_string();
        let (redacted_nested, nested_hits) = redact_secrets(&outer);
        assert_eq!(nested_hits, 2, "unexpected hits in:\n{redacted_nested}");
        assert!(!redacted_nested.contains("hunter2secret"));
        assert!(!redacted_nested.contains(&ghp_tok));
        let parsed_outer: serde_json::Value = serde_json::from_str(&redacted_nested).unwrap();
        let parsed_inner: serde_json::Value =
            serde_json::from_str(parsed_outer["args"].as_str().unwrap()).unwrap();
        assert_eq!(
            parsed_inner["content"].as_str(),
            Some("user: x\npassword: [REDACTED]\n[REDACTED]")
        );
        assert_eq!(
            parsed_inner["win_path"].as_str(),
            Some(r"C:\new_folder\npassword_file")
        );
    }

    #[test]
    fn redacts_json_numbers_secret_keys_and_split_private_keys() {
        let (out, hits) = redact_secrets(r#"{"db":{"password":1357924680},"password":1234}"#);
        assert_eq!(hits, 1);
        assert_eq!(out, r#"{"db":{"password":"[REDACTED]"},"password":1234}"#);

        // Credentials used as keys are masked without dropping either entry.
        let first = ["ghp_", "1234567890abcdefghijklmnop1234"].concat();
        let second = ["ghp_", "abcdefghijklmnop12345678901234"].concat();
        let (out, hits) = redact_secrets(&format!(r#"{{"{first}":"alice","{second}":"bob"}}"#));
        assert_eq!(hits, 2);
        assert_eq!(out, r#"{"[REDACTED]":"alice","[REDACTED]_2":"bob"}"#);

        let (out, hits) = redact_secrets(
            r#"["a","-----BEGIN PRIVATE KEY-----","MIIEvQIBADAN","-----END PRIVATE KEY-----","b"]"#,
        );
        assert_eq!(hits, 1);
        assert_eq!(out, r#"["a","[REDACTED_PRIVATE_KEY]","b"]"#);

        // Without an END marker, ordinary entries after the key are kept.
        let (out, hits) =
            redact_secrets(r#"["-----BEGIN RSA PRIVATE KEY-----","MIIEpAIBAAKC","next step",3]"#);
        assert_eq!(hits, 1);
        assert_eq!(out, r#"["[REDACTED_PRIVATE_KEY]","next step",3]"#);

        let public = r#"["-----BEGIN PUBLIC KEY-----","MIIBIjANBg","-----END PUBLIC KEY-----"]"#;
        assert_eq!(redact_secrets(public), (public.to_string(), 0));
    }

    #[test]
    fn json_redaction_changes_nothing_but_the_secrets() {
        let nested = r#"{\"z\": 1.10, \"token\": \"nested_secret_1\", \"a\": 2}"#;
        let source = format!(
            r#" {{
  "zeta": 123456789012345678901234567890,
  "password": "abcdefgh12",
  "caf\u00e9": [1.50, 1E5, true, null, {{}}, []],
  "args": "{nested}",
  "password": "zyxwvuts98",
  "alpha": "\u4e2d\/x"
}}
"#
        );
        let (out, hits) = redact_secrets(&source);
        assert_eq!(hits, 3);
        let expected = source
            .replace("nested_secret_1", "[REDACTED]")
            .replace("abcdefgh12", "[REDACTED]")
            .replace("zyxwvuts98", "[REDACTED]");
        assert_eq!(out, expected);

        // A masked key never takes the name of another entry.
        let key = ["ghp_", "1234567890abcdefghijklmnop1234"].concat();
        let (out, _) = redact_secrets(&format!(r#"{{"{key}":1,"[REDACTED]":2}}"#));
        assert_eq!(out, r#"{"[REDACTED]_2":1,"[REDACTED]":2}"#);

        // Text around a key split over several entries stays in place.
        let (out, hits) = redact_secrets(
            r#"[1, "pre -----BEGIN PRIVATE KEY-----", "MIIEvQIBADAN", "-----END PRIVATE KEY----- post", 2.0]"#,
        );
        assert_eq!(hits, 1);
        assert_eq!(out, r#"[1, "pre [REDACTED_PRIVATE_KEY]", " post", 2.0]"#);
    }

    #[test]
    fn strip_wrapper_noise_keeps_text_when_xml_tags_are_unclosed() {
        let unclosed_reminder = "为什么 prompt 里会出现 <system-reminder>？帮我排查一下";
        assert_eq!(strip_wrapper_noise(unclosed_reminder), unclosed_reminder);

        let unclosed_req = "提问里提到了 <USER_REQUEST> 但没有闭合标签，后面的字不能丢";
        assert_eq!(strip_wrapper_noise(unclosed_req), unclosed_req);

        let mention_before_block = "为什么 prompt 里有 <system-reminder>？帮我看看\n<system-reminder>injected</system-reminder>结尾";
        assert_eq!(
            strip_wrapper_noise(mention_before_block),
            "为什么 prompt 里有 <system-reminder>？帮我看看\n结尾"
        );

        let closed = "前文<system-reminder>隐藏内容</system-reminder>后文";
        assert_eq!(strip_wrapper_noise(closed), "前文后文");
    }

    #[test]
    fn integrity_counter_skips_invalid_utf8_and_broken_json_without_stopping() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"{\"ok\":1}\n");
        raw.extend_from_slice(b"\xff\xfe\xfd broken utf8\n");
        raw.extend_from_slice(b"{not json\n");
        raw.extend_from_slice(b"   \n");
        raw.extend_from_slice(b"{\"ok\":2}\n");

        let malformed = count_malformed_jsonl_lines(std::io::Cursor::new(raw)).unwrap();
        assert_eq!(malformed, 2);
    }

    #[test]
    fn redaction_handles_multibyte_utf8_safely() {
        let text = "中文前缀：API_KEY=super_secret_123456 中文后缀 Bearer 中文不是token";
        let (out, hits) = redact_secrets(text);
        assert_eq!(hits, 1);
        assert!(out.contains("中文前缀：API_KEY=[REDACTED] 中文后缀 Bearer 中文不是token"));
    }
}
