use std::fs;
use std::path::Path;
use std::process::Command;

use session_core::fork::{ForkRequest, ForkResult};
use session_core::metadata::validate_session_id;
use session_core::models::session::{SessionsIndex, SessionsIndexFileEntry};
use session_core::parser::jsonl as claude_parser;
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
fn ensure_session_in_index(session_id: &str, file_path: &str, project_path: &str) {
    let session_file = Path::new(file_path);
    let parent = match session_file.parent() {
        Some(p) => p,
        None => return,
    };

    let index_path = parent.join("sessions-index.json");

    // Read existing index or create a new one
    let mut index: SessionsIndex = if index_path.exists() {
        match fs::read_to_string(&index_path)
            .ok()
            .and_then(|c| serde_json::from_str(&c).ok())
        {
            Some(idx) => idx,
            None => return, // Can't parse existing index, don't risk corrupting it
        }
    } else {
        SessionsIndex {
            version: Some(1),
            entries: Vec::new(),
            original_path: Some(project_path.to_string()),
        }
    };

    // Already in index — nothing to do
    if index.entries.iter().any(|e| e.session_id == session_id) {
        return;
    }

    // Build an entry from the JSONL file metadata (one pass over the file).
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

    index.entries.push(SessionsIndexFileEntry {
        session_id: session_id.to_string(),
        full_path: Some(file_path.to_string()),
        file_mtime: mtime,
        first_prompt,
        message_count: Some(message_count),
        created,
        modified,
        git_branch,
        project_path: cwd.or_else(|| Some(project_path.to_string())),
        is_sidechain: Some(false),
    });

    // Write back (atomic: tmp + rename)
    if let Ok(json) = serde_json::to_string_pretty(&index) {
        let tmp_path = index_path.with_extension("json.tmp");
        if fs::write(&tmp_path, &json).is_ok() {
            let _ = fs::rename(&tmp_path, &index_path);
        }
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
    use super::{resume_command, validate_shell_safe_session_id};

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
