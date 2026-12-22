//! Fork persisted conversations without ever modifying the source transcript.
//! Both HTTP and Tauri use this service; launching a terminal is a separate action.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::paths::{validate_session_file, SessionSourceKind};
use crate::provider::{claude, codex, grok, omp};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkRequest {
    pub source: String,
    pub original_file_path: String,
    pub user_msg_uuid: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkResult {
    pub new_session_id: String,
    pub new_file_path: String,
    pub project_path: String,
    pub project_id: String,
}

/// Physical line + content digest: independent of pagination, and rejects a
/// stale selection when another process rewrites the same line in place.
pub(crate) fn line_message_id(line: usize, row: &Value) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in row.to_string().bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    format!("line-{line}-{hash:016x}")
}

struct Record {
    line: usize,
    value: Value,
}

fn read_records(path: &Path) -> Result<Vec<Record>, String> {
    // Only Codex has compressed transcripts; everything else opens as is.
    let mut lines = codex::open_rollout(path)?.lines().enumerate().peekable();
    let mut rows = Vec::new();
    while let Some((line, text)) = lines.next() {
        let text = text.map_err(|e| format!("读取会话失败：{e}"))?;
        if text.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) {
            Ok(value) if value.is_object() => rows.push(Record { line, value }),
            Err(_) if lines.peek().is_none() => break, // interrupted final write
            _ => return Err(format!("会话第 {} 行损坏，无法可靠分叉", line + 1)),
        }
    }
    Ok(rows)
}

fn string<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

fn is_user(kind: SessionSourceKind, row: &Value) -> bool {
    match kind {
        SessionSourceKind::Claude => {
            string(row, "type") == Some("user")
                && row.get("isMeta").and_then(Value::as_bool) != Some(true)
                && row.pointer("/message/content").is_some_and(|content| {
                    content.is_string()
                        || content.as_array().is_some_and(|blocks| {
                            blocks
                                .iter()
                                .any(|b| string(b, "type") != Some("tool_result"))
                        })
                })
        }
        SessionSourceKind::Codex => {
            string(row, "type") == Some("response_item")
                && row.pointer("/payload/type").and_then(Value::as_str) == Some("message")
                && row.pointer("/payload/role").and_then(Value::as_str) == Some("user")
        }
        SessionSourceKind::Grok => {
            string(row, "type") == Some("user")
                && row.get("synthetic_reason").is_none_or(Value::is_null)
        }
        SessionSourceKind::Omp => {
            string(row, "type") == Some("message")
                && row.pointer("/message/role").and_then(Value::as_str) == Some("user")
        }
        // Not forkable: `SessionSourceKind::parse` never yields them.
        SessionSourceKind::Gemini | SessionSourceKind::Antigravity => false,
    }
}

fn target_index(kind: SessionSourceKind, rows: &[Record], target: &str) -> Result<usize, String> {
    rows.iter()
        .position(|record| {
            let id = match kind {
                SessionSourceKind::Claude => string(&record.value, "uuid").map(str::to_owned),
                SessionSourceKind::Omp => string(&record.value, "id").map(str::to_owned),
                _ => Some(line_message_id(record.line, &record.value)),
            };
            id.as_deref() == Some(target) && is_user(kind, &record.value)
        })
        .ok_or_else(|| "找不到分叉提问，会话可能已更新，请刷新后重试".to_string())
}

/// Include the whole selected round, including tool results. Tree-backed
/// formats retain only the selected ancestry, never sibling conversations.
fn history_through_round(
    kind: SessionSourceKind,
    rows: &[Record],
    target: usize,
) -> Result<Vec<Value>, String> {
    let end = rows
        .iter()
        .enumerate()
        .skip(target + 1)
        .find(|(_, row)| is_user(kind, &row.value))
        .map_or(rows.len(), |(index, _)| index);
    let (id_key, parent_key) = match kind {
        SessionSourceKind::Claude => ("uuid", "parentUuid"),
        SessionSourceKind::Omp => ("id", "parentId"),
        _ => return Ok(rows[..end].iter().map(|r| r.value.clone()).collect()),
    };
    let mut leaf = target;
    let mut descendants = HashSet::new();
    if let Some(id) = string(&rows[target].value, id_key) {
        descendants.insert(id);
    }
    for (index, row) in rows.iter().enumerate().take(end).skip(target + 1) {
        if string(&row.value, parent_key).is_some_and(|id| descendants.contains(id)) {
            if let Some(id) = string(&row.value, id_key) {
                descendants.insert(id);
                leaf = index;
            }
        }
    }
    let by_id: HashMap<_, _> = rows[..end]
        .iter()
        .enumerate()
        .filter_map(|(i, row)| string(&row.value, id_key).map(|id| (id, i)))
        .collect();
    let mut keep = HashSet::new();
    let mut cursor = Some(leaf);
    while let Some(index) = cursor {
        if !keep.insert(index) {
            return Err("会话父子关系存在循环，无法分叉".to_string());
        }
        cursor = string(&rows[index].value, parent_key)
            .filter(|id| !id.is_empty())
            .map(|id| {
                by_id
                    .get(id)
                    .copied()
                    .ok_or_else(|| "会话缺少祖先记录，无法完整分叉".to_string())
            })
            .transpose()?;
    }
    // Older linear Claude logs may omit parentUuid entirely.
    if kind == SessionSourceKind::Claude
        && !rows[..end]
            .iter()
            .any(|r| r.value.get(parent_key).is_some())
    {
        return Ok(rows[..end].iter().map(|r| r.value.clone()).collect());
    }
    Ok(rows[..=leaf]
        .iter()
        .enumerate()
        .filter(|(i, row)| {
            keep.contains(i)
                || string(&row.value, id_key).is_none()
                || (kind == SessionSourceKind::Omp && string(&row.value, "type") == Some("session"))
        })
        .map(|(_, row)| row.value.clone())
        .collect())
}

fn write_new(path: &Path, contents: &[u8]) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("创建分叉文件失败：{e}"))?;
    let result = file.write_all(contents).and_then(|_| file.sync_all());
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(path); // this call successfully claimed the file
        return Err(format!("写入分叉文件失败：{error}"));
    }
    Ok(())
}

fn jsonl(rows: &[Value]) -> Vec<u8> {
    let mut output = String::new();
    for row in rows {
        output.push_str(&row.to_string());
        output.push('\n');
    }
    output.into_bytes()
}

// Only copy regular files and directories. Never follow links out of a session.
fn copy_directory(source: &Path, destination: &Path) -> Result<(), String> {
    if !source.exists() {
        return Ok(());
    }
    if !fs::symlink_metadata(source)
        .map_err(|e| e.to_string())?
        .is_dir()
    {
        return Err("会话附件目录不是普通目录".to_string());
    }
    fs::create_dir(destination).map_err(|e| e.to_string())?;
    let result = (|| {
        for entry in fs::read_dir(source).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let ty = entry.file_type().map_err(|e| e.to_string())?;
            let dest = destination.join(entry.file_name());
            if ty.is_dir() {
                copy_directory(&entry.path(), &dest)?;
            } else if ty.is_file() {
                fs::copy(entry.path(), dest).map_err(|e| e.to_string())?;
            } else {
                return Err("会话附件包含链接，无法安全复制".to_string());
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(destination);
    }
    result
}

/// List the fork in `sessions-index.json`. Claude Code rewrites this file
/// too: it is only replaced while it still holds what was read here, else the
/// new content is read and merged again. Fields this app doesn't know stay.
fn register_claude_fork(
    path: &Path,
    id: &str,
    project: &str,
    history: &[Value],
) -> Result<(), String> {
    const ATTEMPTS: u32 = 3;
    const RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(50);

    let parent = path.parent().ok_or("Claude 会话目录不存在")?;
    let index_path = parent.join("sessions-index.json");
    let first_prompt = history
        .iter()
        .find(|r| is_user(SessionSourceKind::Claude, r))
        .and_then(|r| r.pointer("/message/content"))
        .map(input_text)
        .unwrap_or_default();
    let now = chrono::Utc::now().to_rfc3339();
    let entry = json!({
        "sessionId": id, "fullPath": crate::paths::strip_verbatim(path).to_string_lossy(),
        "firstPrompt": first_prompt.chars().take(200).collect::<String>(),
        "messageCount": history.iter().filter(|r| matches!(string(r, "type"), Some("user" | "assistant"))).count(),
        "created": now, "modified": now, "projectPath": project, "isSidechain": false,
    });

    let mut last_error = String::new();
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(RETRY_DELAY);
        }
        let (original, mut index) = match fs::read(&index_path) {
            Ok(bytes) => {
                let index: Value = serde_json::from_slice(&bytes)
                    .map_err(|e| format!("Claude 会话索引损坏：{e}"))?;
                (bytes, index)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
                Vec::new(),
                json!({ "version": 1, "entries": [], "originalPath": project }),
            ),
            Err(error) => return Err(format!("读取 Claude 会话索引失败：{error}")),
        };
        let entries = index
            .get_mut("entries")
            .and_then(Value::as_array_mut)
            .ok_or("Claude 会话索引缺少 entries")?;
        if entries.iter().any(|e| string(e, "sessionId") == Some(id)) {
            return Ok(());
        }
        entries.push(entry.clone());
        let updated = serde_json::to_vec_pretty(&index).map_err(|e| e.to_string())?;
        match crate::persistence::replace_file_preserving(&index_path, &original, &updated) {
            Ok(()) => return Ok(()),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

fn fork_files(
    kind: SessionSourceKind,
    path: &Path,
    rows: &[Record],
    target: usize,
) -> Result<ForkResult, String> {
    let mut history = history_through_round(kind, rows, target)?;
    let id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    let parent = path.parent().ok_or("会话目录不存在")?;
    let (project, new_path) = match kind {
        SessionSourceKind::Claude => {
            let project = rows
                .iter()
                .find_map(|r| string(&r.value, "cwd"))
                .map(str::to_owned)
                .or_else(|| {
                    let index: Value =
                        serde_json::from_slice(&fs::read(parent.join("sessions-index.json")).ok()?)
                            .ok()?;
                    string(&index, "originalPath").map(str::to_owned)
                })
                .or_else(|| {
                    let name = parent.file_name()?.to_str()?;
                    let decoded = crate::parser::path_encoder::decode_project_path_validated(name);
                    decoded.path_exists.then_some(decoded.display_path)
                })
                .ok_or("会话中缺少项目路径")?;
            for row in &mut history {
                if row.get("sessionId").is_some() {
                    row["sessionId"] = json!(id);
                }
            }
            (project, parent.join(format!("{id}.jsonl")))
        }
        SessionSourceKind::Omp => {
            let header = history
                .iter_mut()
                .find(|r| string(r, "type") == Some("session"))
                .ok_or("OMP 会话头缺失")?;
            let project = string(header, "cwd").ok_or("OMP 会话缺少 cwd")?.to_string();
            let old_id = string(header, "id").ok_or("OMP 会话缺少 id")?.to_string();
            header["id"] = json!(id);
            header["timestamp"] = json!(now);
            header["parentSession"] = json!(old_id);
            if header.get("providerPromptCacheKey").is_none() {
                header["providerPromptCacheKey"] = json!(old_id);
            }
            (
                project,
                parent.join(format!("{}_{id}.jsonl", now.replace([':', '.'], "-"))),
            )
        }
        SessionSourceKind::Grok => {
            let mut summary: Value = serde_json::from_slice(
                &fs::read(parent.join("summary.json")).map_err(|e| e.to_string())?,
            )
            .map_err(|e| format!("Grok 会话摘要损坏：{e}"))?;
            if summary
                .pointer("/info/id")
                .and_then(Value::as_str)
                .is_none()
            {
                return Err("Grok 会话摘要缺少有效的 info.id".to_string());
            }
            let project = summary
                .pointer("/info/cwd")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            summary["info"]["id"] = json!(id);
            summary["created_at"] = json!(now);
            summary["updated_at"] = json!(now);
            summary["last_active_at"] = json!(now);
            summary["num_messages"] = json!(history.len());
            summary["num_chat_messages"] = json!(history
                .iter()
                .filter(|r| matches!(string(r, "type"), Some("user" | "assistant")))
                .count());
            // These describe the *old endpoint*, not the selected history.
            summary["session_summary"] = json!("");
            summary["request_id"] = json!(uuid::Uuid::new_v4().to_string());
            summary["next_trace_turn"] = json!(1);
            let destination = parent.parent().ok_or("Grok 项目目录不存在")?.join(&id);
            fs::create_dir(&destination).map_err(|e| e.to_string())?;
            let result = (|| {
                for name in ["prompt_context.json", "system_prompt.txt"] {
                    let file = parent.join(name);
                    if file.exists() {
                        if !fs::symlink_metadata(&file)
                            .map_err(|e| e.to_string())?
                            .is_file()
                        {
                            return Err("Grok 上下文文件不是普通文件".to_string());
                        }
                        fs::copy(file, destination.join(name)).map_err(|e| e.to_string())?;
                    }
                }
                write_new(&destination.join("chat_history.jsonl"), &jsonl(&history))?;
                // Publish summary last: the provider cannot discover partial forks.
                write_new(
                    &destination.join("summary.json"),
                    summary.to_string().as_bytes(),
                )
            })();
            if let Err(error) = result {
                let _ = fs::remove_dir_all(&destination); // newly allocated UUID directory only
                return Err(error);
            }
            return Ok(ForkResult {
                new_session_id: id,
                new_file_path: destination
                    .join("chat_history.jsonl")
                    .to_string_lossy()
                    .into_owned(),
                project_id: if project.is_empty() {
                    "<grok-unrooted>".to_string()
                } else {
                    project.clone()
                },
                project_path: project,
            });
        }
        SessionSourceKind::Codex => return Err("Codex 分叉必须通过原生协议创建".to_string()),
        SessionSourceKind::Gemini | SessionSourceKind::Antigravity => {
            return Err("该来源不支持分叉".to_string())
        }
    };
    let staging = new_path.with_extension("fork-tmp");
    let artifacts = new_path.with_extension("");
    let mut staging_created = false;
    let mut artifacts_created = false;
    let result = (|| {
        write_new(&staging, &jsonl(&history))?;
        staging_created = true;
        if kind == SessionSourceKind::Omp {
            copy_directory(&path.with_extension(""), &artifacts)?;
            artifacts_created = true;
        }
        // UUID destination and create_new staging prevent overwriting sessions.
        fs::rename(&staging, &new_path).map_err(|e| e.to_string())
    })();
    if let Err(error) = result {
        if staging_created {
            let _ = fs::remove_file(&staging);
        }
        if artifacts_created {
            let _ = fs::remove_dir_all(&artifacts);
        }
        return Err(error);
    }
    if kind == SessionSourceKind::Claude {
        // The fork itself is complete and listed by its file; a missing index
        // entry is no reason to throw it away.
        if let Err(error) = register_claude_fork(&new_path, &id, &project, &history) {
            eprintln!("[fork] 分叉会话 {id} 未登记到 Claude 索引：{error}");
        }
    }
    Ok(ForkResult {
        new_session_id: id,
        new_file_path: new_path.to_string_lossy().into_owned(),
        project_id: if kind == SessionSourceKind::Claude {
            parent
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("Claude 项目目录名称无效")?
                .to_string()
        } else {
            project.clone()
        },
        project_path: project,
    })
}

/// Codex reads archived threads but refuses to fork or resume them.
fn ensure_not_archived(kind: SessionSourceKind, path: &Path) -> Result<(), String> {
    if kind == SessionSourceKind::Codex && codex::is_archived_rollout(path) {
        return Err(
            "已归档的 Codex 会话不能分叉，请先执行 codex unarchive <会话 ID> 取消归档".to_string(),
        );
    }
    Ok(())
}

pub async fn fork_session(request: ForkRequest) -> Result<ForkResult, String> {
    let kind = SessionSourceKind::parse(&request.source)?;
    let (path, rows, target) = tokio::task::spawn_blocking(move || {
        let path = validate_session_file(&request.source, &request.original_file_path)?;
        ensure_not_archived(kind, &path)?;
        let rows = read_records(&path)?;
        let target = target_index(kind, &rows, &request.user_msg_uuid)?;
        Ok::<_, String>((path, rows, target))
    })
    .await
    .map_err(|e| e.to_string())??;
    let mut result = if kind == SessionSourceKind::Codex {
        fork_codex(&path, &rows, target).await?
    } else {
        tokio::task::spawn_blocking(move || fork_files(kind, &path, &rows, target))
            .await
            .map_err(|e| e.to_string())??
    };
    tokio::task::spawn_blocking(move || {
        // Paths are canonicalized for validation; lists, bookmarks and the
        // index use the plain spelling, or the fork would appear twice.
        let plain = crate::paths::strip_verbatim(Path::new(&result.new_file_path));
        let changed = [match kind {
            SessionSourceKind::Codex => codex::indexed_path(&plain),
            _ => plain,
        }];
        result.new_file_path = changed[0].to_string_lossy().into_owned();
        match kind {
            SessionSourceKind::Claude => claude::invalidate_project(&result.project_id),
            SessionSourceKind::Codex => codex::invalidate_paths(&changed),
            SessionSourceKind::Grok => grok::invalidate_paths(&changed),
            SessionSourceKind::Omp => omp::invalidate_paths(&changed),
            SessionSourceKind::Gemini | SessionSourceKind::Antigravity => {}
        }
        result
    })
    .await
    .map_err(|e| e.to_string())
}

async fn fork_codex(path: &Path, rows: &[Record], target: usize) -> Result<ForkResult, String> {
    let meta = codex::extract_session_meta(path).ok_or("Codex 会话元数据缺失")?;
    let creds = crate::cli_config::resolve_credentials("codex", None, None)?;
    let server = crate::codex_app_server::CodexAppServer::global();
    let thread = server.read_thread(&creds, &meta.id).await?;
    let turns = thread
        .pointer("/thread/turns")
        .and_then(Value::as_array)
        .ok_or("Codex 未返回会话轮次")?;
    let turn_index = codex_turn_index(rows, target, turns)?;
    let turn = &turns[turn_index];
    let turn_id = string(turn, "id").ok_or("Codex 轮次缺少 id")?;
    if string(turn, "status") == Some("inProgress") {
        return Err("该轮回复尚未结束，请等待完成后分叉".to_string());
    }
    let fork = server.fork_thread(&creds, &meta.id, turn_id).await?;
    let id = fork
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .ok_or("Codex 未返回新会话 ID")?
        .to_string();
    if id == meta.id {
        return Err("Codex 未创建独立会话".to_string());
    }
    let checked = server
        .read_thread(&creds, &id)
        .await
        .map_err(|e| format!("已创建 Codex 分叉 {id}，但无法验证历史：{e}"))?;
    let actual = checked
        .pointer("/thread/turns")
        .and_then(Value::as_array)
        .ok_or("Codex 分叉未返回轮次")?;
    let expected: Vec<_> = turns[..=turn_index]
        .iter()
        .map(|t| string(t, "id"))
        .collect();
    let actual_ids: Vec<_> = actual.iter().map(|t| string(t, "id")).collect();
    if !actual_ids.starts_with(&expected) {
        return Err(format!("已创建 Codex 分叉 {id}，但历史边界验证失败"));
    }
    // Older app-server versions ignore lastTurnId. Roll back ONLY the new fork
    // and verify the persisted result; never silently include later turns.
    let checked = if actual.len() > expected.len() {
        server
            .rollback_thread(&creds, &id, actual.len() - expected.len())
            .await
            .map_err(|e| format!("已创建 Codex 分叉 {id}，但截断后续轮次失败：{e}"))?;
        let trimmed = server.read_thread(&creds, &id).await?;
        let ids: Vec<_> = trimmed
            .pointer("/thread/turns")
            .and_then(Value::as_array)
            .ok_or("Codex 分叉缺少轮次")?
            .iter()
            .map(|t| string(t, "id"))
            .collect();
        if ids != expected {
            return Err(format!("Codex 分叉 {id} 的历史边界不符"));
        }
        trimmed
    } else {
        checked
    };
    let file = checked
        .pointer("/thread/path")
        .and_then(Value::as_str)
        .or_else(|| fork.pointer("/thread/path").and_then(Value::as_str))
        .ok_or_else(|| format!("已创建 Codex 分叉 {id}，但未返回存储路径"))?;
    let new_path = validate_session_file("codex", file)?;
    let new_meta = codex::extract_session_meta(&new_path).ok_or("Codex 分叉元数据缺失")?;
    if new_path == path || new_meta.id != id {
        return Err("Codex 返回的分叉文件与新会话 ID 不一致".to_string());
    }
    Ok(ForkResult {
        new_session_id: id,
        new_file_path: new_path.to_string_lossy().into_owned(),
        project_id: codex::project_id_for_session(&new_path)
            .ok_or("无法确定 Codex 分叉所属项目")?,
        project_path: new_meta.cwd,
    })
}

fn codex_turn_index(rows: &[Record], target: usize, turns: &[Value]) -> Result<usize, String> {
    let row = &rows[target].value;
    let content = row
        .pointer("/payload/content")
        .ok_or("Codex 提问内容缺失")?;
    let text = input_text(content);
    let matches_text = |turn: &Value| {
        turn.get("items")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|item| {
                    string(item, "type") == Some("userMessage")
                        && item.get("content").is_some_and(|c| input_text(c) == text)
                })
            })
    };
    // A persisted turn id disambiguates repeated prompts, steering inputs and
    // rollbacks. Text matching is only a fallback for old files without ids.
    let native_id = rows[..=target].iter().rev().find_map(|record| {
        let row = &record.value;
        let is_context = string(row, "type") == Some("turn_context");
        let is_start = string(row, "type") == Some("event_msg")
            && matches!(
                row.pointer("/payload/type").and_then(Value::as_str),
                Some("task_started" | "turn_started")
            );
        (is_context || is_start)
            .then(|| row.pointer("/payload/turn_id").and_then(Value::as_str))
            .flatten()
    });
    if let Some(id) = native_id {
        return turns
            .iter()
            .position(|turn| string(turn, "id") == Some(id) && matches_text(turn))
            .ok_or_else(|| "所选 Codex 轮次已更新或已被回退，请刷新后重试".to_string());
    }
    if text.is_empty() {
        return Err("该消息缺少可定位的 Codex 轮次信息".to_string());
    }
    let occurrence = rows[..=target]
        .iter()
        .filter(|r| {
            is_user(SessionSourceKind::Codex, &r.value)
                && r.value
                    .pointer("/payload/content")
                    .is_some_and(|c| input_text(c) == text)
        })
        .count();
    let matching: Vec<_> = turns
        .iter()
        .enumerate()
        .filter(|(_, turn)| matches_text(turn))
        .collect();
    let (turn_index, _) = matching
        .get(occurrence.saturating_sub(1))
        .copied()
        .ok_or("无法将所选消息对应到 Codex 原生轮次，请刷新会话或升级 Codex CLI")?;
    Ok(turn_index)
}

fn input_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.trim().to_string();
    }
    content
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| string(item, "text"))
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
