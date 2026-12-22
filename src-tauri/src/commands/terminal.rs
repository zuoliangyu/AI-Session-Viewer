use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use session_core::fork::{ForkRequest, ForkResult};
use session_core::metadata::validate_session_id;
use session_core::models::session::SessionsIndexFileEntry;
use session_core::parser::jsonl as claude_parser;
use session_core::persistence::replace_file_preserving;
use session_core::sources::resume_command_for_session;
#[cfg(test)]
use session_core::sources::resume_command;

/// Quote a string for inclusion inside a single-quoted POSIX shell argument.
/// Each embedded `'` is replaced with `'\''` so the path can never break out
/// of the surrounding quotes (which would otherwise let an attacker-controlled
/// path inject shell commands). Only used on macOS / Linux.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn posix_single_quote(s: &str) -> String {
    s.replace('\'', "'\\''")
}

/// Real session ids are UUIDs / thread ids; anything outside `[A-Za-z0-9._-]`
/// could be interpreted by the shell that runs the resume command.
fn validate_shell_safe_session_id(session_id: &str) -> Result<(), String> {
    if session_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        Ok(())
    } else {
        Err(format!("invalid session_id: {session_id}"))
    }
}


#[cfg(target_os = "linux")]
fn linux_terminal_commands(cmd_str: &str) -> Vec<(&'static str, Vec<String>)> {
    let xfce_arg = format!("bash -c '{}'", posix_single_quote(cmd_str));
    vec![
        // GNOME Console (kgx) uses the same `-- COMMAND ...` form as
        // GNOME Terminal and is the default terminal on newer GNOME desktops.
        (
            "kgx",
            vec!["--".into(), "bash".into(), "-c".into(), cmd_str.into()],
        ),
        (
            "gnome-terminal",
            vec!["--".into(), "bash".into(), "-c".into(), cmd_str.into()],
        ),
        (
            "konsole",
            vec!["-e".into(), "bash".into(), "-c".into(), cmd_str.into()],
        ),
        ("xfce4-terminal", vec!["-e".into(), xfce_arg]),
        // xterm expects the executable and its arguments as separate argv
        // entries, not as one command string.
        (
            "xterm",
            vec!["-e".into(), "bash".into(), "-c".into(), cmd_str.into()],
        ),
    ]
}

#[tauri::command(async)]
pub fn resume_session(
    source: String,
    session_id: String,
    project_path: String,
    file_path: Option<String>,
    shell: Option<String>,
) -> Result<(), String> {
    // The session id ends up unquoted in a shell command line (e.g. `claude
    // --resume {id}` inside `bash -c '…'`, cmd, PowerShell or AppleScript).
    // `validate_session_id` only blocks path tricks, so additionally restrict
    // the id to a shell-inert charset to keep a doctored session file from
    // smuggling in metacharacters (`; & | $() \``).
    validate_session_id(&session_id)?;
    validate_shell_safe_session_id(&session_id)?;

    // Resolve the CLI command first so sessions without resume support
    // (e.g. Antigravity IDE conversations) report that clearly instead of a
    // path error.
    let cli_cmd = resume_command_for_session(&source, &session_id, file_path.as_deref())?;

    // Try to derive the correct project path from the session file location
    let project_path = resolve_project_path(&source, &project_path, file_path.as_deref());

    if !Path::new(&project_path).exists() {
        return Err(format!("项目路径不存在: {}", project_path));
    }

    // For Claude sessions, ensure the session is in sessions-index.json
    // so that `claude --resume` can find it
    if source == "claude" {
        if let Some(fp) = &file_path {
            let fp = normalize_path(fp);
            ensure_session_in_index(&session_id, &fp, &project_path);
        }
    }

    open_terminal(&project_path, &cli_cmd, shell.as_deref())
}

#[tauri::command]
pub async fn fork_session(
    source: String,
    original_file_path: String,
    user_msg_uuid: String,
) -> Result<ForkResult, String> {
    session_core::fork::fork_session(ForkRequest {
        source,
        original_file_path,
        user_msg_uuid,
    })
    .await
}

fn open_terminal(project_path: &str, cli_cmd: &str, _shell: Option<&str>) -> Result<(), String> {
    if !Path::new(project_path).exists() {
        return Err(format!("项目路径不存在: {}", project_path));
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // Spawn a new console window for the shell so we don't need
        // `cmd /c start`, which would re-parse our arguments through cmd.exe
        // and let metacharacters (`&`, `|`, `^`, etc.) in the project path
        // inject commands. Setting `current_dir` natively avoids splicing
        // the path into any shell command line at all.
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

        if _shell == Some("powershell") {
            // PowerShell parses `-Command` as a script block; `cli_cmd` only
            // contains the literal binary + a validated session id, so
            // there's nothing user-controlled left to escape here.
            Command::new("powershell")
                .args(["-NoExit", "-Command", cli_cmd])
                .current_dir(project_path)
                .creation_flags(CREATE_NEW_CONSOLE)
                .spawn()
                .map_err(|e| format!("Failed to open PowerShell: {}", e))?;
        } else {
            // `cmd /k <cli_cmd>` keeps the prompt open after the command
            // finishes. `cli_cmd` is `claude --resume <validated-id>` /
            // `codex resume <validated-id>` — no metacharacters can leak in.
            Command::new("cmd")
                .args(["/k", cli_cmd])
                .current_dir(project_path)
                .creation_flags(CREATE_NEW_CONSOLE)
                .spawn()
                .map_err(|e| format!("Failed to open terminal: {}", e))?;
        }
    }

    #[cfg(target_os = "macos")]
    {
        // Escape both the path and the cli command for inclusion inside
        // single quotes — and then for the *outer* AppleScript double-quoted
        // string. AppleScript treats `\` and `"` specially inside strings.
        let path_q = posix_single_quote(project_path);
        let inner = format!("cd '{}' && {}", path_q, cli_cmd);
        let applescript_inner = inner.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "tell application \"Terminal\" to do script \"{}\"",
            applescript_inner
        );
        Command::new("osascript")
            .args(["-e", &script])
            .spawn()
            .map_err(|e| format!("Failed to open terminal: {}", e))?;
    }

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;

        // Path is single-quoted in the bash command, so any embedded `'`
        // must be escaped as `'\''` to avoid breaking out of the quotes.
        let path_q = posix_single_quote(project_path);
        let cmd_str = format!("cd '{}' && {}", path_q, cli_cmd);

        let mut launched = false;
        for (terminal, args) in linux_terminal_commands(&cmd_str) {
            if Command::new(terminal)
                .args(args)
                .process_group(0)
                .spawn()
                .is_ok()
            {
                launched = true;
                break;
            }
        }

        if !launched {
            return Err("No supported terminal emulator found".to_string());
        }
    }

    Ok(())
}

/// Resolve the correct project path for resuming a session.
/// Priority: sessions-index.json original_path > provided project_path
fn resolve_project_path(source: &str, project_path: &str, file_path: Option<&str>) -> String {
    if source == "claude" {
        if let Some(fp) = file_path {
            let fp = normalize_path(fp);
            if let Some(parent) = Path::new(&fp).parent() {
                let index_path = parent.join("sessions-index.json");
                if index_path.exists() {
                    if let Ok(content) = fs::read_to_string(&index_path) {
                        if let Ok(index) = serde_json::from_str::<serde_json::Value>(&content) {
                            if let Some(original) =
                                index.get("originalPath").and_then(|v| v.as_str())
                            {
                                let resolved = normalize_path(original);
                                if Path::new(&resolved).exists() {
                                    return resolved;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    normalize_path(project_path)
}

/// Ensure a session entry exists in sessions-index.json so that
/// `claude --resume {id}` can discover it. Orphan sessions (e.g. from
/// Ctrl+C exits) exist on disk but are missing from the index.
///
/// Best effort: a failure is logged and the terminal opens anyway.
fn ensure_session_in_index(session_id: &str, file_path: &str, project_path: &str) {
    let session_file = Path::new(file_path);
    let Some(parent) = session_file.parent() else {
        return;
    };
    let result = add_to_index(
        &parent.join("sessions-index.json"),
        session_id,
        project_path,
        || build_index_entry(session_id, session_file, project_path),
    );
    if let Err(error) = result {
        eprintln!("[terminal] Failed to add session {session_id} to the Claude index: {error}");
    }
}

/// Add an entry unless the session is already listed. Claude Code rewrites
/// this file too, so it is only replaced if it still holds what was read here;
/// otherwise the new content is read and checked again.
fn add_to_index(
    index_path: &Path,
    session_id: &str,
    project_path: &str,
    build_entry: impl FnOnce() -> SessionsIndexFileEntry,
) -> Result<(), String> {
    const ATTEMPTS: u32 = 3;
    const RETRY_DELAY: Duration = Duration::from_millis(50);

    let mut build_entry = Some(build_entry);
    let mut entry = Value::Null;
    let mut last_error = String::new();
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(RETRY_DELAY);
        }
        let (original, mut index) = match fs::read(index_path) {
            Ok(bytes) => {
                // Edited as plain JSON to keep fields this app doesn't know.
                let index: Value = serde_json::from_slice(&bytes)
                    .map_err(|e| format!("unreadable index, left unchanged: {e}"))?;
                (bytes, index)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
                Vec::new(),
                serde_json::json!({ "version": 1, "entries": [], "originalPath": project_path }),
            ),
            Err(error) => return Err(error.to_string()),
        };
        let entries = index
            .get_mut("entries")
            .and_then(Value::as_array_mut)
            .ok_or("the index has no entries list, left unchanged")?;
        if entries
            .iter()
            .any(|e| e.get("sessionId").and_then(Value::as_str) == Some(session_id))
        {
            return Ok(());
        }
        if let Some(build) = build_entry.take() {
            entry = serde_json::to_value(build()).map_err(|e| e.to_string())?;
        }
        entries.push(entry.clone());

        let updated = serde_json::to_vec_pretty(&index).map_err(|e| e.to_string())?;
        match replace_file_preserving(index_path, &original, &updated) {
            Ok(()) => return Ok(()),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

/// Build an entry from the JSONL file metadata (one pass over the file).
fn build_index_entry(
    session_id: &str,
    session_file: &Path,
    project_path: &str,
) -> SessionsIndexFileEntry {
    let scan = claude_parser::scan_session_file_once(session_file);
    let (first_prompt, git_branch, cwd, message_count) = match scan {
        Some(scan) => (
            scan.first_prompt,
            scan.git_branch,
            scan.project_path,
            scan.message_count,
        ),
        None => (None, None, None, 0),
    };

    let file_meta = fs::metadata(session_file).ok();
    let mtime = file_meta.as_ref().and_then(|m| {
        m.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
    });
    let modified = file_meta.as_ref().and_then(|m| {
        m.modified().ok().map(|t| {
            let d = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            chrono::DateTime::from_timestamp(d.as_secs() as i64, 0)
                .map(|dt| dt.to_rfc3339())
                .unwrap_or_default()
        })
    });
    let created = file_meta.as_ref().and_then(|m| {
        m.created().ok().map(|t| {
            let d = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            chrono::DateTime::from_timestamp(d.as_secs() as i64, 0)
                .map(|dt| dt.to_rfc3339())
                .unwrap_or_default()
        })
    });

    SessionsIndexFileEntry {
        session_id: session_id.to_string(),
        full_path: Some(session_file.to_string_lossy().into_owned()),
        file_mtime: mtime,
        first_prompt,
        message_count: Some(message_count),
        created,
        modified,
        git_branch,
        project_path: cwd.or_else(|| Some(project_path.to_string())),
        is_sidechain: Some(false),
    }
}

fn normalize_path(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\")
    } else {
        path.replace('\\', "/")
    }
}

#[cfg(test)]
mod tests {
    use super::{
        add_to_index, build_index_entry, resume_command, validate_shell_safe_session_id, Value,
    };
    use std::fs;
    use std::path::{Path, PathBuf};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "ai-session-viewer-terminal-{}",
                uuid::Uuid::new_v4()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn listed_ids(index_path: &Path) -> Vec<String> {
        let index: Value = serde_json::from_slice(&fs::read(index_path).unwrap()).unwrap();
        let entries = index["entries"].as_array().unwrap();
        entries
            .iter()
            .map(|e| e["sessionId"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn index_entry_is_added_once_and_unknown_fields_survive() {
        let dir = TempDir::new();
        let index_path = dir.0.join("sessions-index.json");
        let entry = |id: &'static str| move || build_index_entry(id, Path::new("x.jsonl"), "/p");

        add_to_index(&index_path, "a", "/p", entry("a")).unwrap();
        assert_eq!(listed_ids(&index_path), ["a"]);

        fs::write(
            &index_path,
            r#"{"version":1,"future":true,"entries":[{"sessionId":"a","summary":"kept"}]}"#,
        )
        .unwrap();
        add_to_index(&index_path, "b", "/p", entry("b")).unwrap();
        assert_eq!(listed_ids(&index_path), ["a", "b"]);
        let index: Value = serde_json::from_slice(&fs::read(&index_path).unwrap()).unwrap();
        assert_eq!(index["future"], true);
        assert_eq!(index["entries"][0]["summary"], "kept");

        let before = fs::read(&index_path).unwrap();
        add_to_index(&index_path, "b", "/p", || panic!("already listed")).unwrap();
        assert_eq!(fs::read(&index_path).unwrap(), before);
    }

    #[test]
    fn index_changed_meanwhile_is_read_again() {
        let dir = TempDir::new();
        let index_path = dir.0.join("sessions-index.json");
        // The entry is built between reading and writing the index, so
        // changing the file there acts as a concurrent Claude Code.
        let changed_while_building = |content: &'static str| {
            let index_path = index_path.clone();
            move || {
                fs::write(&index_path, content).unwrap();
                build_index_entry("mine", Path::new("x.jsonl"), "/p")
            }
        };

        let other = r#"{"version":1,"entries":[{"sessionId":"other"}]}"#;
        add_to_index(&index_path, "mine", "/p", changed_while_building(other)).unwrap();
        assert_eq!(listed_ids(&index_path), ["other", "mine"]);

        fs::write(&index_path, other).unwrap();
        let registered = r#"{"version":1,"entries":[{"sessionId":"mine"}]}"#;
        add_to_index(
            &index_path,
            "mine",
            "/p",
            changed_while_building(registered),
        )
        .unwrap();
        assert_eq!(listed_ids(&index_path), ["mine"]);
    }

    #[test]
    fn unreadable_index_is_left_unchanged() {
        let dir = TempDir::new();
        let index_path = dir.0.join("sessions-index.json");
        for content in ["", "{broken", "[]", r#"{"version":1}"#] {
            fs::write(&index_path, content).unwrap();
            assert!(add_to_index(&index_path, "a", "/p", || panic!("not needed")).is_err());
            assert_eq!(fs::read_to_string(&index_path).unwrap(), content);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_terminal_arguments_support_xterm_and_kgx() {
        let commands = super::linux_terminal_commands("cd '/tmp/project' && codex resume id");
        let xterm = commands.iter().find(|(name, _)| *name == "xterm").unwrap();
        let kgx = commands.iter().find(|(name, _)| *name == "kgx").unwrap();

        assert_eq!(
            xterm.1,
            ["-e", "bash", "-c", "cd '/tmp/project' && codex resume id"]
        );
        assert_eq!(
            kgx.1,
            ["--", "bash", "-c", "cd '/tmp/project' && codex resume id"]
        );
    }

    #[test]
    fn shell_safe_session_id_rejects_metacharacters() {
        assert!(validate_shell_safe_session_id("019f5569-e530-7ea3-8525-9e87d451a788").is_ok());
        assert!(validate_shell_safe_session_id("thread_abc.1").is_ok());
        for bad in [
            "a;rm -rf ~",
            "a&calc",
            "a|b",
            "$(id)",
            "`id`",
            "a b",
            "a'b",
            "a\"b",
        ] {
            assert!(validate_shell_safe_session_id(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn builds_omp_resume_command() {
        assert_eq!(
            resume_command("omp", "01a066c5-490b-77e1-be17-dd879255a46f").unwrap(),
            "omp --resume 01a066c5-490b-77e1-be17-dd879255a46f"
        );
    }
}
