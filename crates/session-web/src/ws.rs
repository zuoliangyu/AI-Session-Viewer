use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::Response;
use notify::{event::ModifyKind, Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;

use crate::{require_ws_auth, AppToken, WsTicketStore};

/// Minimum interval between sending file change events.
/// Docker volume mounts can produce frequent inotify events,
/// so use a longer debounce to avoid flooding clients.
const DEBOUNCE_DURATION: Duration = Duration::from_millis(1000);
const MAX_BATCH_DURATION: Duration = Duration::from_secs(2);
const WATCH_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

use session_core::watcher_batch::{
    absorb_event, collect_until_quiet, dispatch_invalidation, provider_roots, sync_root_watches,
    RootWatchAction, RootWatchState, ROOT_COUNT,
};

/// Shared broadcast sender for file change events
pub type FsChangeTx = Arc<broadcast::Sender<Vec<String>>>;

/// Create the broadcast channel and start the file watcher. The watcher
/// runs in a supervisor loop: if `notify` fails to start or its event
/// channel closes for any reason, we sleep briefly and respawn so a
/// transient failure (network share unmounting, OS resource exhaustion,
/// etc.) doesn't silently leave the server without change notifications
/// for the rest of its lifetime.
pub fn start_file_watcher() -> FsChangeTx {
    let (tx, _) = broadcast::channel::<Vec<String>>(64);
    let tx = Arc::new(tx);
    let tx_clone = tx.clone();

    // Registered once, outside the retry loop, so it also works while no
    // watcher could be created. No path is reported: the UI then reloads its
    // lists only. A directory would count as a change to every session below
    // it and re-read the open one, although only list entries were updated.
    let counts_tx = tx.clone();
    session_core::provider::codex::on_counts_changed(move || {
        let _ = counts_tx.send(Vec::new());
    });

    std::thread::spawn(move || {
        // Files may have changed while no watcher was running.
        let mut missed_changes = false;
        loop {
            run_file_watcher_once(&tx_clone, missed_changes);
            missed_changes = true;
            // The inner function only returns when the watcher dies. Pause
            // before respawning so a chronic failure can't pin a CPU core.
            tracing::warn!("file watcher exited; respawning in 5s");
            std::thread::sleep(Duration::from_secs(5));
        }
    });

    tx
}

/// One pass of the file watcher loop. Returns when the watcher fails or its
/// event stream ends.
fn run_file_watcher_once(tx_clone: &broadcast::Sender<Vec<String>>, missed_changes: bool) {
    let (notify_tx, notify_rx) = std::sync::mpsc::channel();

    let mut watcher = match RecommendedWatcher::new(notify_tx, Config::default()) {
        Ok(w) => w,
        Err(e) => {
            tracing::error!("Failed to create file watcher: {}", e);
            return;
        }
    };

    let directories = provider_roots();
    let mut watched = [RootWatchState::default(); ROOT_COUNT];
    let mut changed = HashSet::new();
    let mut invalidated = HashSet::new();
    if missed_changes {
        // Marking every root as invalidated makes the first pass refresh it.
        invalidated.extend(directories.iter().flatten().cloned());
    }

    loop {
        let changed_roots = sync_root_watches(
            &directories,
            &mut watched,
            &invalidated,
            |path, action| match action {
                RootWatchAction::Watch => match watcher.watch(path, RecursiveMode::Recursive) {
                    Ok(()) => true,
                    Err(error) => {
                        tracing::warn!("Failed to watch {:?}: {}", path, error);
                        false
                    }
                },
                RootWatchAction::Unwatch => watcher.unwatch(path).is_ok(),
            },
        );
        invalidated.clear();
        changed.extend(changed_roots.iter().cloned());

        if !changed.is_empty() {
            let paths: Vec<PathBuf> = changed.drain().collect();
            // Ordinary file events stay incremental. A changed root needs a
            // full provider refresh for files missed while it was unwatched.
            dispatch_invalidation(&directories, &paths, &changed_roots);

            let paths: Vec<String> = paths
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();

            let _ = tx_clone.send(paths);
        }

        // Missing roots and failed registrations produce no events. Retry
        // periodically without expanding the watch to the user's home.
        let first = match notify_rx.recv_timeout(WATCH_REFRESH_INTERVAL) {
            Ok(event) => event,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let events = collect_until_quiet(first, DEBOUNCE_DURATION, MAX_BATCH_DURATION, |timeout| {
            notify_rx.recv_timeout(timeout)
        });
        for event in events {
            match event {
                Ok(event) => {
                    // A root can be recreated before the next poll. Its
                    // old watch is still invalid even if the path exists.
                    let resets = matches!(
                        event.kind,
                        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
                    );
                    absorb_event(event.paths, resets, &mut changed, &mut invalidated);
                }
                Err(error) => tracing::warn!("Watch error: {error}"),
            }
        }
    }
}

/// WebSocket handler for file change events
pub async fn ws_handler(
    ws: WebSocketUpgrade,
    axum::extract::State(tx): axum::extract::State<FsChangeTx>,
    axum::extract::Extension(app_token): axum::extract::Extension<AppToken>,
    axum::extract::Extension(tickets): axum::extract::Extension<WsTicketStore>,
    headers: axum::http::HeaderMap,
    axum::extract::Query(query): axum::extract::Query<WsAuthQuery>,
) -> Result<Response, StatusCode> {
    require_ws_auth(&headers, query.ticket.as_deref(), &app_token, &tickets)?;
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, tx)))
}

#[derive(serde::Deserialize)]
pub struct WsAuthQuery {
    /// Single-use ticket from POST /api/auth/ws-ticket.
    pub ticket: Option<String>,
}

async fn handle_socket(mut socket: WebSocket, tx: FsChangeTx) {
    let mut rx = tx.subscribe();

    loop {
        tokio::select! {
            result = rx.recv() => {
                match result {
                    Ok(paths) => {
                        let json = serde_json::json!({
                            "type": "fs-change",
                            "paths": paths,
                        });
                        if socket.send(Message::Text(json.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            msg = socket.recv() => {
                match msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {} // ignore other messages
                }
            }
        }
    }
}
