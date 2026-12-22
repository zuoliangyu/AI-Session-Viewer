use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::backup::{Backup, StepResult};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OpenFlags, OptionalExtension};

/// Codex's thread database, directly under the Codex home.
pub const DB_FILE: &str = "state_5.sqlite";
/// Its write-ahead log, present in backups made by older versions.
pub const WAL_FILE: &str = "state_5.sqlite-wal";
/// The WAL's shared-memory index; SQLite rebuilds it, so it is never restored.
pub const SHM_FILE: &str = "state_5.sqlite-shm";

const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub fn db_path(codex_home: &Path) -> PathBuf {
    codex_home.join(DB_FILE)
}

fn describe_error(action: &str, error: rusqlite::Error) -> String {
    use rusqlite::ErrorCode;
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => format!(
            "{action}失败：{DB_FILE} 正被其他程序使用。请完全退出 Codex（桌面端、终端会话、编辑器扩展，以及本应用中正在进行的 Codex 对话）后重试"
        ),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => {
            format!("{action}失败：{DB_FILE} 已损坏（{error}），操作已中止")
        }
        _ => format!("{action}失败：{error}"),
    }
}

fn check_integrity(conn: &Connection, action: &str) -> Result<(), String> {
    let report: String = conn
        .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
        .map_err(|e| describe_error(action, e))?;
    if report == "ok" {
        Ok(())
    } else {
        Err(format!("{action}失败：{DB_FILE} 已损坏（{report}），操作已中止"))
    }
}

/// Write a consistent single-file copy of the database behind `conn`,
/// including everything still in its WAL. `destination` must not exist yet;
/// a damaged database is refused rather than copied.
pub fn snapshot(conn: &Connection, destination: &Path) -> Result<(), String> {
    const ACTION: &str = "备份数据库";
    check_integrity(conn, ACTION)?;
    let target = destination
        .to_str()
        .ok_or_else(|| format!("{ACTION}失败：备份路径不是有效的 UTF-8"))?;
    conn.execute("VACUUM INTO ?1", params![target])
        .map_err(|e| describe_error(ACTION, e))?;
    Ok(())
}

/// [`snapshot`] of a database file, through a read-only connection.
pub fn snapshot_file(path: &Path, destination: &Path) -> Result<(), String> {
    snapshot(&open_read(path)?, destination)
}

/// Open the database with an exclusive lock held until the connection is
/// closed. In WAL mode (what Codex uses) this fails while *any* other
/// connection is open, even an idle one, so it doubles as a "Codex is still
/// running" check. Creates the file when it does not exist.
pub fn open_exclusive(path: &Path) -> Result<Connection, String> {
    const ACTION: &str = "锁定数据库";
    let conn = Connection::open(path).map_err(|e| describe_error(ACTION, e))?;
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|e| describe_error(ACTION, e))?;
    conn.execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT;")
        .map_err(|e| describe_error(ACTION, e))?;
    Ok(conn)
}

/// Replace the content of `live` with the single-file database `source`.
/// SQLite's backup API writes it as one transaction *through* the live
/// database, so a leftover WAL can never be paired with the new content and a
/// failure leaves the previous content in place.
pub fn restore_from(live: &mut Connection, source: &Path) -> Result<(), String> {
    const ACTION: &str = "恢复数据库";
    let from = open_read(source)?;
    let step = {
        let backup = Backup::new(&from, live).map_err(|e| describe_error(ACTION, e))?;
        backup.step(-1).map_err(|e| describe_error(ACTION, e))?
    };
    if step != StepResult::Done {
        return Err(format!(
            "{ACTION}失败：{DB_FILE} 正被其他程序使用，请完全退出 Codex 后重试"
        ));
    }
    check_integrity(live, "检查恢复后的数据库")
}

/// Fold a copied `-wal` into the main file next to it and verify the result,
/// leaving one self-contained database. Only for private copies.
pub fn merge_wal(path: &Path) -> Result<(), String> {
    const ACTION: &str = "读取备份数据库";
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| describe_error(ACTION, e))?;
    let mode: String = conn
        .query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))
        .map_err(|e| describe_error(ACTION, e))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(format!("{ACTION}失败：无法合并 WAL"));
    }
    check_integrity(&conn, ACTION)
}

pub fn read_provider_counts(path: &Path) -> Vec<(String, bool, u32)> {
    let Ok(conn) = open_read(path) else {
        return Vec::new();
    };
    if !table_exists(&conn, "threads") {
        return Vec::new();
    }
    let has_archived = column_exists(&conn, "threads", "archived");
    let sql = if has_archived {
        "SELECT COALESCE(model_provider,''), COALESCE(archived,0), COUNT(*) \
         FROM threads GROUP BY model_provider, archived"
    } else {
        "SELECT COALESCE(model_provider,''), 0, COUNT(*) \
         FROM threads GROUP BY model_provider"
    };
    let Ok(mut stmt) = conn.prepare(sql) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)? != 0,
            row.get::<_, i64>(2)? as u32,
        ))
    }) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

pub fn count_mismatched_threads(path: &Path, target: &str) -> u32 {
    let Ok(conn) = open_read(path) else { return 0 };
    if !table_exists(&conn, "threads") {
        return 0;
    }
    conn.query_row(
        "SELECT COUNT(*) FROM threads WHERE COALESCE(model_provider,'') <> ?1",
        params![target],
        |row| row.get::<_, i64>(0),
    )
    .map(|n| n as u32)
    .unwrap_or(0)
}

pub fn update_threads(
    path: &Path,
    target: &str,
    thread_ids_with_user_event: &[String],
    cwd_updates: &HashMap<String, String>,
) -> Result<u32, String> {
    let conn = open_write(path)?;
    if !table_exists(&conn, "threads") {
        return Ok(0);
    }
    let has_user_event = column_exists(&conn, "threads", "has_user_event");
    let has_cwd = column_exists(&conn, "threads", "cwd");

    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("begin tx: {}", e))?;

    let provider_updated = match conn.execute(
        "UPDATE threads SET model_provider = ?1 WHERE COALESCE(model_provider,'') <> ?1",
        params![target],
    ) {
        Ok(n) => n as u32,
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK;");
            return Err(format!("update model_provider: {}", e));
        }
    };

    if has_user_event {
        for tid in thread_ids_with_user_event {
            if let Err(e) = conn.execute(
                "UPDATE threads SET has_user_event = 1 \
                 WHERE id = ?1 AND COALESCE(has_user_event,0) <> 1",
                params![tid],
            ) {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(format!("update has_user_event: {}", e));
            }
        }
    }

    if has_cwd {
        for (tid, cwd) in cwd_updates {
            if let Err(e) = conn.execute(
                "UPDATE threads SET cwd = ?1 \
                 WHERE id = ?2 AND COALESCE(cwd,'') <> ?1",
                params![cwd, tid],
            ) {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(format!("update cwd: {}", e));
            }
        }
    }

    conn.execute_batch("COMMIT;")
        .map_err(|e| format!("commit: {}", e))?;
    Ok(provider_updated)
}

/// Rewrite `threads.cwd` through `remap` after a project directory moved;
/// rows `remap` does not match keep their value. With `dry_run` nothing is
/// written. Returns how many rows were (or would be) changed.
pub fn remap_thread_cwds(
    path: &Path,
    remap: impl Fn(&str) -> Option<String>,
    dry_run: bool,
) -> Result<u32, String> {
    let conn = if dry_run {
        open_read(path)?
    } else {
        open_write(path)?
    };
    if !table_exists(&conn, "threads") || !column_exists(&conn, "threads", "cwd") {
        return Ok(0);
    }
    let updates: Vec<(SqlValue, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, cwd FROM threads WHERE cwd IS NOT NULL AND cwd <> ''")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, SqlValue>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        rows.flatten()
            .filter_map(|(id, cwd)| {
                let next = remap(&cwd)?;
                (next != cwd).then_some((id, next))
            })
            .collect()
    };
    if dry_run || updates.is_empty() {
        return Ok(updates.len() as u32);
    }
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| format!("begin tx: {}", e))?;
    for (id, cwd) in &updates {
        if let Err(e) = conn.execute("UPDATE threads SET cwd = ?1 WHERE id = ?2", params![cwd, id]) {
            let _ = conn.execute_batch("ROLLBACK;");
            return Err(format!("update cwd: {}", e));
        }
    }
    conn.execute_batch("COMMIT;")
        .map_err(|e| format!("commit: {}", e))?;
    Ok(updates.len() as u32)
}

/// Duplicate the `threads` row identified by `old_id` into a new row with
/// `new_id`, `new_rollout_path` and `provider`, marked un-archived. Reads the
/// source row's columns generically (`SELECT *`) so it survives schema changes,
/// then re-inserts with the three overridden fields. Returns `Ok(false)` when
/// the source row doesn't exist (caller treats as skip). The cloned rollout
/// file is the actual conversation; this row just makes Codex Desktop list it.
pub fn clone_thread(
    path: &Path,
    old_id: &str,
    new_id: &str,
    new_rollout_path: &str,
    provider: &str,
) -> Result<bool, String> {
    let conn = open_write(path)?;
    if !table_exists(&conn, "threads") {
        return Ok(false);
    }

    // Column names in declared order.
    let cols: Vec<String> = {
        let mut stmt = conn
            .prepare("PRAGMA table_info(\"threads\")")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|e| e.to_string())?;
        rows.flatten().collect()
    };
    if cols.is_empty() {
        return Ok(false);
    }

    // Read the source row's values as generic SQL values.
    let col_count = cols.len();
    let row_vals: Option<Vec<SqlValue>> = conn
        .query_row(
            "SELECT * FROM threads WHERE id = ?1",
            params![old_id],
            |row| {
                let mut vals = Vec::with_capacity(col_count);
                for i in 0..col_count {
                    vals.push(row.get::<_, SqlValue>(i)?);
                }
                Ok(vals)
            },
        )
        .optional()
        .map_err(|e| format!("read source thread: {}", e))?;

    let Some(mut vals) = row_vals else {
        return Ok(false);
    };

    // Override the cloned identity / provider / location, and force it active.
    for (i, col) in cols.iter().enumerate() {
        match col.as_str() {
            "id" => vals[i] = SqlValue::Text(new_id.to_string()),
            "model_provider" => vals[i] = SqlValue::Text(provider.to_string()),
            "rollout_path" => vals[i] = SqlValue::Text(new_rollout_path.to_string()),
            "archived" => vals[i] = SqlValue::Integer(0),
            "archived_at" => vals[i] = SqlValue::Null,
            _ => {}
        }
    }

    let col_list = cols
        .iter()
        .map(|c| format!("\"{}\"", c))
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = (1..=col_count)
        .map(|i| format!("?{}", i))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "INSERT INTO threads ({}) VALUES ({})",
        col_list, placeholders
    );
    conn.execute(&sql, params_from_iter(vals.iter()))
        .map_err(|e| format!("insert cloned thread: {}", e))?;
    Ok(true)
}

fn thread_columns(conn: &Connection) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(\"threads\")")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

fn sql_to_json(value: SqlValue) -> serde_json::Value {
    match value {
        SqlValue::Null => serde_json::Value::Null,
        SqlValue::Integer(n) => n.into(),
        SqlValue::Real(f) => f.into(),
        SqlValue::Text(s) => s.into(),
        SqlValue::Blob(bytes) => {
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            serde_json::json!({ "$blob": hex })
        }
    }
}

fn json_to_sql(value: &serde_json::Value) -> SqlValue {
    match value {
        serde_json::Value::Null => SqlValue::Null,
        serde_json::Value::Bool(b) => SqlValue::Integer(i64::from(*b)),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map(SqlValue::Integer)
            .or_else(|| n.as_f64().map(SqlValue::Real))
            .unwrap_or(SqlValue::Null),
        serde_json::Value::String(s) => SqlValue::Text(s.clone()),
        serde_json::Value::Object(map) => match map.get("$blob").and_then(|v| v.as_str()) {
            Some(hex) => SqlValue::Blob(
                (0..hex.len() / 2)
                    .filter_map(|i| u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok())
                    .collect(),
            ),
            None => SqlValue::Text(value.to_string()),
        },
        serde_json::Value::Array(_) => SqlValue::Text(value.to_string()),
    }
}

/// Read the `threads` rows of `ids` as column → JSON maps, for session
/// export. Missing ids are skipped; blobs become `{"$blob": "<hex>"}`.
pub fn export_thread_rows(
    path: &Path,
    ids: &[String],
) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, String> {
    let conn = open_read(path)?;
    if !table_exists(&conn, "threads") {
        return Ok(Vec::new());
    }
    let cols = thread_columns(&conn)?;
    let mut stmt = conn
        .prepare("SELECT * FROM threads WHERE id = ?1")
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for id in ids {
        let row = stmt
            .query_row(params![id], |row| {
                let mut map = serde_json::Map::new();
                for (i, col) in cols.iter().enumerate() {
                    map.insert(col.clone(), sql_to_json(row.get::<_, SqlValue>(i)?));
                }
                Ok(map)
            })
            .optional()
            .map_err(|e| format!("read thread {id}: {e}"))?;
        out.extend(row);
    }
    Ok(out)
}

/// A `threads` row from an archive plus the location it gets on this machine.
pub struct ImportedThread {
    pub row: serde_json::Map<String, serde_json::Value>,
    pub rollout_path: String,
    pub cwd: Option<String>,
}

/// Insert archived `threads` rows in one transaction so Codex lists the
/// imported rollouts. Only columns the local schema knows are written; with
/// `replace`, a row with the same id is overwritten, otherwise kept. Returns
/// `(written, failures)`; `(0, [])` if Codex has no state database yet. A row
/// the local schema rejects (e.g. a newer NOT NULL column) only fails itself.
///
/// Foreign keys (Codex Desktop projects / sections) point at rows of the
/// exporting machine; references that do not exist here are cleared so the
/// thread is still listed, just unfiled. Overwrites use an upsert rather than
/// `REPLACE`, which would delete the row and fire `ON DELETE` actions.
pub fn import_thread_rows(
    path: &Path,
    threads: &[ImportedThread],
    replace: bool,
) -> Result<(usize, Vec<String>), String> {
    if threads.is_empty() || !path.is_file() {
        return Ok((0, Vec::new()));
    }
    let mut conn = open_write(path)?;
    if !table_exists(&conn, "threads") {
        return Ok((0, Vec::new()));
    }
    let cols = thread_columns(&conn)?;
    let foreign_keys = thread_foreign_keys(&conn);
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let (mut written, mut failures) = (0, Vec::new());
    for thread in threads {
        let mut names = Vec::new();
        let mut values = Vec::new();
        for col in &cols {
            let mut value = match col.as_str() {
                "rollout_path" => SqlValue::Text(thread.rollout_path.clone()),
                "cwd" if thread.cwd.is_some() => SqlValue::Text(thread.cwd.clone().unwrap_or_default()),
                _ => match thread.row.get(col) {
                    Some(value) => json_to_sql(value),
                    None => continue, // let the local default apply
                },
            };
            if let Some((table, to)) = foreign_keys.get(col) {
                if value != SqlValue::Null && !row_exists(&tx, table, to, &value) {
                    value = SqlValue::Null;
                }
            }
            names.push(format!("\"{}\"", col));
            values.push(value);
        }
        if !names.iter().any(|name| name == "\"id\"") {
            continue;
        }
        let placeholders = (1..=values.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = if replace {
            let updates = names
                .iter()
                .filter(|name| *name != "\"id\"")
                .map(|name| format!("{name} = excluded.{name}"))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "INSERT INTO threads ({}) VALUES ({placeholders}) ON CONFLICT(id) DO UPDATE SET {updates}",
                names.join(", ")
            )
        } else {
            format!(
                "INSERT OR IGNORE INTO threads ({}) VALUES ({placeholders})",
                names.join(", ")
            )
        };
        match tx.execute(&sql, params_from_iter(values.iter())) {
            Ok(rows) => written += rows,
            Err(e) => failures.push(e.to_string()),
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok((written, failures))
}

/// `column → (parent table, parent column)` for the foreign keys of `threads`.
fn thread_foreign_keys(conn: &Connection) -> HashMap<String, (String, String)> {
    let Ok(mut stmt) = conn.prepare("PRAGMA foreign_key_list(\"threads\")") else {
        return HashMap::new();
    };
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(3)?,
            (row.get::<_, String>(2)?, row.get::<_, Option<String>>(4)?),
        ))
    });
    let Ok(rows) = rows else {
        return HashMap::new();
    };
    rows.flatten()
        .map(|(from, (table, to))| (from, (table, to.unwrap_or_else(|| "rowid".to_string()))))
        .collect()
}

fn row_exists(conn: &Connection, table: &str, column: &str, value: &SqlValue) -> bool {
    if !table_exists(conn, table) {
        return false;
    }
    let sql = format!(
        "SELECT 1 FROM \"{}\" WHERE \"{}\" = ?1 LIMIT 1",
        table.replace('"', "\"\""),
        column.replace('"', "\"\"")
    );
    conn.query_row(&sql, params![value], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

fn open_read(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| e.to_string())?;
    let _ = conn.busy_timeout(BUSY_TIMEOUT);
    Ok(conn)
}

fn open_write(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    let _ = conn.busy_timeout(BUSY_TIMEOUT);
    Ok(conn)
}

fn table_exists(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name = ?1",
        params![table],
        |_| Ok(true),
    )
    .unwrap_or(false)
}

fn column_exists(conn: &Connection, table: &str, col: &str) -> bool {
    let sql = format!("PRAGMA table_info(\"{}\")", table);
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return false;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return false;
    };
    while let Ok(Some(row)) = rows.next() {
        if let Ok(name) = row.get::<_, String>(1) {
            if name == col {
                return true;
            }
        }
    }
    false
}
