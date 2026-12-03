//! Repair Claude Code transcripts whose thinking blocks are rejected after a
//! provider switch.
//!
//! The official API returns "omitted" thinking (`"thinking": ""` plus a
//! signature) for newer models. Many relays reject such blocks with
//! `each thinking block must contain thinking`; a block signed by another
//! provider fails with `Invalid signature in thinking block`. Thinking blocks
//! of earlier turns are not part of the model's context, so removing them keeps
//! the conversation intact.
//!
//! The transcript is rewritten in place after a backup copy is stored under
//! `<app dir>/repair-backups/`. Untouched lines are written back byte for byte;
//! a line left with no content block is dropped and its children are relinked
//! to its parent so the `parentUuid` chain stays continuous.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::paths::validate_session_file;
use crate::provider::claude;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ThinkingRepairMode {
    /// Only thinking blocks without any thinking text (the 400 trigger).
    #[default]
    Empty,
    /// Every `thinking` / `redacted_thinking` block (cross-provider signatures).
    All,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingRepairRequest {
    pub source: String,
    pub file_path: String,
    #[serde(default)]
    pub mode: ThinkingRepairMode,
    /// `false` only reports what would change.
    #[serde(default)]
    pub apply: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingRepairReport {
    pub mode: ThinkingRepairMode,
    /// Empty thinking blocks in the transcript (independent of `mode`).
    pub empty_thinking_blocks: usize,
    /// Thinking blocks with content, plus redacted thinking blocks.
    pub other_thinking_blocks: usize,
    pub blocks_removed: usize,
    pub lines_modified: usize,
    pub lines_removed: usize,
    pub links_updated: usize,
    pub applied: bool,
    pub backup_path: Option<String>,
}

/// Keys that reference another record's `uuid`.
const LINK_KEYS: [&str; 3] = ["parentUuid", "logicalParentUuid", "leafUuid"];

fn is_empty_thinking(block: &Value) -> bool {
    block.get("type").and_then(Value::as_str) == Some("thinking")
        && block
            .get("thinking")
            .and_then(Value::as_str)
            .is_none_or(|text| text.trim().is_empty())
}

fn is_any_thinking(block: &Value) -> bool {
    matches!(
        block.get("type").and_then(Value::as_str),
        Some("thinking" | "redacted_thinking")
    )
}

fn assistant_blocks_mut(row: &mut Value) -> Option<&mut Vec<Value>> {
    if row.get("type").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    row.pointer_mut("/message/content")?.as_array_mut()
}

enum Line<'a> {
    Raw(&'a str),
    Rewritten(Value),
    Removed,
}

/// Pure transformation. Returns the report and, when something changed, the
/// new transcript text.
pub(crate) fn repair_text(
    text: &str,
    mode: ThinkingRepairMode,
) -> Result<(ThinkingRepairReport, Option<String>), String> {
    let mut report = ThinkingRepairReport { mode, ..Default::default() };
    // Fast path: transcripts without any thinking block are never parsed.
    if !text.contains("thinking\"") {
        return Ok((report, None));
    }

    let ends_with_newline = text.ends_with('\n');
    let raw_lines: Vec<&str> = text.split('\n').collect();
    let raw_lines = if ends_with_newline {
        &raw_lines[..raw_lines.len() - 1]
    } else {
        &raw_lines[..]
    };
    let last_content = raw_lines.iter().rposition(|line| !line.trim().is_empty());

    let mut lines: Vec<Line> = Vec::with_capacity(raw_lines.len());
    // uuid of a removed line -> its parentUuid (None = root).
    let mut removed: HashMap<String, Option<String>> = HashMap::new();
    let mut rewritten_values = 0usize;

    for (index, raw) in raw_lines.iter().copied().enumerate() {
        if raw.trim().is_empty() || !raw.contains("thinking") {
            lines.push(Line::Raw(raw));
            continue;
        }
        let mut row: Value = match serde_json::from_str(raw.trim_end_matches('\r')) {
            Ok(row) => row,
            Err(_) if Some(index) == last_content && !ends_with_newline => {
                return Err("会话末尾有未写完的记录，请先退出正在使用此会话的 Claude Code 再修复".to_string());
            }
            Err(_) => return Err(format!("会话第 {} 行不是合法 JSON，无法安全修复", index + 1)),
        };
        let Some(blocks) = assistant_blocks_mut(&mut row) else {
            lines.push(Line::Raw(raw));
            continue;
        };
        let empty = blocks.iter().filter(|b| is_empty_thinking(b)).count();
        report.empty_thinking_blocks += empty;
        report.other_thinking_blocks += blocks.iter().filter(|b| is_any_thinking(b)).count() - empty;

        let before = blocks.len();
        match mode {
            ThinkingRepairMode::Empty => blocks.retain(|b| !is_empty_thinking(b)),
            ThinkingRepairMode::All => blocks.retain(|b| !is_any_thinking(b)),
        }
        let dropped = before - blocks.len();
        if dropped == 0 {
            lines.push(Line::Raw(raw));
            continue;
        }
        report.blocks_removed += dropped;
        if blocks.is_empty() {
            if let Some(uuid) = row.get("uuid").and_then(Value::as_str) {
                let parent = row.get("parentUuid").and_then(Value::as_str).map(str::to_owned);
                removed.insert(uuid.to_owned(), parent);
            }
            report.lines_removed += 1;
            lines.push(Line::Removed);
        } else {
            report.lines_modified += 1;
            rewritten_values += 1;
            lines.push(Line::Rewritten(row));
        }
    }

    if report.blocks_removed == 0 {
        return Ok((report, None));
    }

    // Follow chains of removed records up to the first surviving ancestor.
    let resolve = |start: &str| -> Option<String> {
        let mut current = start.to_owned();
        for _ in 0..=removed.len() {
            match removed.get(&current) {
                Some(Some(parent)) => current = parent.clone(),
                Some(None) => return None,
                None => return Some(current),
            }
        }
        None // cycle among removed records: detach rather than loop
    };

    if !removed.is_empty() {
        let needs_relink = |row: &Value| {
            LINK_KEYS.iter().any(|key| {
                row.get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|id| removed.contains_key(id))
            })
        };
        for (index, line) in lines.iter_mut().enumerate() {
            match line {
                Line::Removed => {}
                Line::Rewritten(row) => {
                    if needs_relink(row) {
                        report.links_updated += relink(row, &resolve);
                    }
                }
                Line::Raw(raw) => {
                    let raw: &str = *raw;
                    // Cheap substring test before parsing untouched lines.
                    if !removed.keys().any(|id| raw.contains(id.as_str())) {
                        continue;
                    }
                    let Ok(mut row) = serde_json::from_str::<Value>(raw.trim_end_matches('\r')) else {
                        return Err(format!("会话第 {} 行不是合法 JSON，无法安全修复", index + 1));
                    };
                    if needs_relink(&row) {
                        report.links_updated += relink(&mut row, &resolve);
                        rewritten_values += 1;
                        *line = Line::Rewritten(row);
                    }
                }
            }
        }
    }

    let mut output = String::with_capacity(text.len() + rewritten_values * 16);
    let mut first = true;
    for line in &lines {
        let content = match line {
            Line::Removed => continue,
            Line::Raw(raw) => (*raw).to_owned(),
            Line::Rewritten(row) => row.to_string(),
        };
        if !first {
            output.push('\n');
        }
        output.push_str(&content);
        first = false;
    }
    if ends_with_newline && !first {
        output.push('\n');
    }
    Ok((report, Some(output)))
}

fn relink(row: &mut Value, resolve: &impl Fn(&str) -> Option<String>) -> usize {
    let mut changed = 0;
    for key in LINK_KEYS {
        let Some(id) = row.get(key).and_then(Value::as_str) else {
            continue;
        };
        let target = resolve(id);
        if target.as_deref() != Some(id) {
            row[key] = target.map_or(Value::Null, Value::String);
            changed += 1;
        }
    }
    changed
}

fn file_stamp(path: &Path) -> Result<(u64, Option<SystemTime>), String> {
    let metadata = fs::metadata(path).map_err(|e| format!("读取会话失败：{e}"))?;
    Ok((metadata.len(), metadata.modified().ok()))
}

fn backup_destination(path: &Path) -> Result<PathBuf, String> {
    let app_dir = crate::app_dir::get_app_dir().ok_or("无法定位应用数据目录，未能备份")?;
    let project = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .ok_or("会话所在目录无效")?;
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or("会话文件名无效")?;
    let dir = app_dir.join("repair-backups").join(project);
    fs::create_dir_all(&dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    Ok(dir.join(format!("{stem}.{stamp}.jsonl")))
}

fn write_replacement(path: &Path, contents: &str, stamp: (u64, Option<SystemTime>)) -> Result<PathBuf, String> {
    let temporary = path.with_extension("repair-tmp");
    let _ = fs::remove_file(&temporary); // leftover of an interrupted repair
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|e| format!("创建临时文件失败：{e}"))?;
    let result = (|| {
        file.write_all(contents.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("写入临时文件失败：{e}"))?;
        drop(file);
        if file_stamp(path)? != stamp {
            return Err("会话在修复期间被修改，请先退出正在使用此会话的 Claude Code 再重试".to_string());
        }
        let backup = backup_destination(path)?;
        fs::copy(path, &backup).map_err(|e| format!("备份会话失败：{e}"))?;
        fs::rename(&temporary, path).map_err(|e| {
            format!("替换会话文件失败（可能仍被 Claude Code 占用，请退出后重试）：{e}")
        })?;
        Ok(backup)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn repair_blocking(request: ThinkingRepairRequest) -> Result<ThinkingRepairReport, String> {
    if request.source != "claude" {
        return Err("只有 Claude 会话支持修复 thinking 块".to_string());
    }
    let path = validate_session_file(&request.source, &request.file_path)?;
    let stamp = file_stamp(&path)?;
    let bytes = fs::read(&path).map_err(|e| format!("读取会话失败：{e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| "会话文件不是有效的 UTF-8，无法安全修复".to_string())?;
    let (mut report, output) = repair_text(&text, request.mode)?;
    if !request.apply {
        return Ok(report);
    }
    if let Some(output) = output {
        let backup = write_replacement(&path, &output, stamp)?;
        report.applied = true;
        report.backup_path = Some(backup.to_string_lossy().into_owned());
        claude::invalidate_paths(&[path]);
    }
    Ok(report)
}

/// Preview (`apply: false`) or apply a thinking-block repair.
pub async fn repair_thinking(request: ThinkingRepairRequest) -> Result<ThinkingRepairReport, String> {
    tokio::task::spawn_blocking(move || repair_blocking(request))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests;
