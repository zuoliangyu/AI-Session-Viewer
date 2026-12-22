use notify::{
    event::ModifyKind, Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

use session_core::watcher_batch::{
    absorb_event, collect_until_quiet, dispatch_invalidation, provider_roots, sync_root_watches,
    RootWatchAction, RootWatchState, ROOT_COUNT,
};

/// Minimum interval between emitting fs-change events to the frontend.
const DEBOUNCE_DURATION: Duration = Duration::from_millis(300);
const MAX_BATCH_DURATION: Duration = Duration::from_secs(1);
const WATCH_REFRESH_INTERVAL: Duration = Duration::from_secs(5);
/// Pause before starting over when the watcher could not be created or died.
const RESPAWN_DELAY: Duration = Duration::from_secs(5);

/// Start watching every provider's session directory for changes.
/// Emits "fs-change" events to the frontend when files are modified.
/// Events are debounced to avoid flooding the frontend during batch operations.
///
/// Like the web server's watcher, this runs in a supervisor loop: a transient
/// failure (OS handle exhaustion, a network share unmounting) must not leave
/// the UI without automatic refresh until the app is restarted.
pub fn start_watcher(app_handle: AppHandle) {
    // Registered once, outside the retry loop, so it also works while no
    // watcher could be created. No path is reported: the UI then reloads its
    // lists only. A directory would count as a change to every session below
    // it and re-read the open one, although only list entries were updated.
    let counts_handle = app_handle.clone();
    session_core::provider::codex::on_counts_changed(move || {
        let _ = counts_handle.emit("fs-change", Vec::<String>::new());
    });

    std::thread::spawn(move || {
        // Files may have changed while no watcher was running.
        let mut missed_changes = false;
        loop {
            if let Err(error) = run_watcher_once(&app_handle, missed_changes) {
                eprintln!("Failed to create watcher: {error}");
            }
            missed_changes = true;
            eprintln!(
                "File watcher stopped; restarting in {}s",
                RESPAWN_DELAY.as_secs()
            );
            std::thread::sleep(RESPAWN_DELAY);
        }
    });
}

/// One pass of the watcher loop. Returns when the watcher cannot be created
/// or its event stream ends.
fn run_watcher_once(app_handle: &AppHandle, missed_changes: bool) -> notify::Result<()> {
    let directories = provider_roots();
    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher = RecommendedWatcher::new(tx, Config::default())?;

    let mut watched = [RootWatchState::default(); ROOT_COUNT];
    let mut changed = HashSet::new();
    let mut invalidated = HashSet::new();
    if missed_changes {
        // Marking every root as invalidated makes the first pass refresh it.
        invalidated.extend(directories.iter().flatten().cloned());
    }

    loop {
        // A provider may create its session root after the application
        // starts. Retry missing roots periodically instead of giving up
        // at startup when the user has no sessions yet.
        let changed_roots = sync_watches(&mut watcher, &directories, &mut watched, &invalidated);
        invalidated.clear();
        changed.extend(changed_roots.iter().cloned());

        if !changed.is_empty() {
            let paths: Vec<PathBuf> = changed.drain().collect();
            dispatch_invalidation(&directories, &paths, &changed_roots);

            let paths: Vec<String> = paths
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();

            let _ = app_handle.emit("fs-change", paths);
        }

        let first = match rx.recv_timeout(WATCH_REFRESH_INTERVAL) {
            Ok(event) => event,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
        };
        let events = collect_until_quiet(first, DEBOUNCE_DURATION, MAX_BATCH_DURATION, |timeout| {
            rx.recv_timeout(timeout)
        });
        for event in events {
            match event {
                Ok(event) => {
                    let resets = matches!(
                        event.kind,
                        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
                    );
                    absorb_event(event.paths, resets, &mut changed, &mut invalidated);
                }
                Err(error) => eprintln!("Watch error: {error}"),
            }
        }
    }
}

fn sync_watches(
    watcher: &mut RecommendedWatcher,
    directories: &[Option<PathBuf>; ROOT_COUNT],
    watched: &mut [RootWatchState; ROOT_COUNT],
    invalidated: &HashSet<PathBuf>,
) -> HashSet<PathBuf> {
    sync_root_watches(
        directories,
        watched,
        invalidated,
        |path, action| match action {
            RootWatchAction::Watch => match watcher.watch(path, RecursiveMode::Recursive) {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("Failed to watch {:?}: {}", path, error);
                    false
                }
            },
            RootWatchAction::Unwatch => watcher.unwatch(path).is_ok(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn watches_provider_root_created_after_startup() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "ai-session-viewer-watch-late-root-{}-{unique}",
            std::process::id()
        ));
        let mut directories: [Option<PathBuf>; ROOT_COUNT] = Default::default();
        directories[0] = Some(directory.clone());
        let mut watched = [RootWatchState::default(); ROOT_COUNT];
        let (tx, _rx) = mpsc::channel::<notify::Result<Event>>();
        let mut watcher = RecommendedWatcher::new(tx, Config::default()).unwrap();

        assert!(sync_watches(&mut watcher, &directories, &mut watched, &HashSet::new()).is_empty());

        fs::create_dir_all(&directory).unwrap();
        assert_eq!(
            sync_watches(&mut watcher, &directories, &mut watched, &HashSet::new()),
            HashSet::from([directory.clone()])
        );
        assert!(sync_watches(&mut watcher, &directories, &mut watched, &HashSet::new()).is_empty());

        drop(watcher);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rewatches_provider_root_recreated_before_refresh() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "ai-session-viewer-watch-recreated-root-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).unwrap();
        let mut directories: [Option<PathBuf>; ROOT_COUNT] = Default::default();
        directories[0] = Some(directory.clone());
        let mut watched = [RootWatchState::default(); ROOT_COUNT];
        let (tx, _rx) = mpsc::channel::<notify::Result<Event>>();
        let mut watcher = RecommendedWatcher::new(tx, Config::default()).unwrap();

        assert!(sync_watches(&mut watcher, &directories, &mut watched, &HashSet::new()).is_empty());

        fs::remove_dir_all(&directory).unwrap();
        fs::create_dir_all(&directory).unwrap();
        let changed = sync_watches(
            &mut watcher,
            &directories,
            &mut watched,
            &HashSet::from([directory.clone()]),
        );
        assert_eq!(changed, HashSet::from([directory.clone()]));
        assert!(sync_watches(&mut watcher, &directories, &mut watched, &HashSet::new()).is_empty());

        drop(watcher);
        fs::remove_dir_all(directory).unwrap();
    }
}
