mod commands;
mod navigation;
mod watcher;

use commands::chat::ChatProcessState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 先把改名前 ~/.claude-code-viewer 的数据搬进应用目录，之后的读写都只用新目录。
    if let Err(error) = session_core::legacy_migration::migrate_legacy_app_dir() {
        eprintln!("[migration] {error}");
    }

    // 给 UI 主线程留一个 CPU 核，避免冷启动并行扫描吃满 CPU 导致界面卡顿。
    session_core::scan_progress::configure_rayon_pool();

    tauri::Builder::default()
        .plugin(navigation::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(ChatProcessState::new())
        .invoke_handler(tauri::generate_handler![
            commands::projects::get_projects,
            commands::projects::get_source_locations,
            commands::projects::refresh_projects_cache,
            commands::projects::rebuild_projects_cache,
            commands::projects::delete_project,
            commands::projects::set_project_alias,
            commands::sessions::get_sessions,
            commands::sessions::refresh_sessions_cache,
            commands::sessions::get_invalid_sessions,
            commands::sessions::delete_session,
            commands::sessions::repair_session_thinking,
            commands::sessions::update_session_meta,
            commands::sessions::rename_chat_session,
            commands::sessions::get_all_tags,
            commands::sessions::get_cross_project_tags,
            commands::messages::get_messages,
            commands::messages::get_messages_range,
            commands::messages::get_question_index,
            commands::messages::find_in_session,
            commands::messages::get_message_location,
            commands::messages::get_message_image,
            commands::perf::report_perf_events,
            commands::trajectory::get_trajectory,
            commands::export::export_session,
            commands::export::extract_handoff_context,
            commands::export::write_export_file,
            commands::transfer::transfer_export_preview,
            commands::transfer::transfer_start_export,
            commands::transfer::transfer_inspect,
            commands::transfer::transfer_start_import,
            commands::transfer::transfer_job_status,
            commands::transfer::transfer_cancel,
            commands::transfer::transfer_relocate_preview,
            commands::transfer::transfer_start_relocate,
            commands::progress::get_scan_progress,
            commands::search::global_search,
            commands::search_index::get_search_index_status,
            commands::search_index::set_search_index_enabled,
            commands::search_index::rebuild_search_index,
            commands::search_index::clear_search_index,
            commands::skills::list_skills,
            commands::skills::get_skill_content,
            commands::skills::delete_skill,
            commands::skills::import_skills,
            commands::stats::get_stats,
            commands::stats::get_request_log,
            commands::stats::get_project_costs,
            commands::stats::get_session_cost,
            commands::usage_ledger::get_usage_ledger_status,
            commands::usage_ledger::set_usage_ledger_delete_with_session,
            commands::usage_ledger::clear_deleted_usage,
            commands::pricing::get_pricing_status,
            commands::pricing::set_pricing_auto_update,
            commands::pricing::refresh_pricing,
            commands::terminal::resume_session,
            commands::terminal::fork_session,
            commands::updater::get_install_type,
            commands::chat::detect_cli,
            commands::chat::get_cli_config,
            commands::chat::list_models,
            commands::chat::start_chat,
            commands::chat::continue_chat,
            commands::chat::cancel_chat,
            commands::chat::answer_chat_prompt,
            commands::bookmarks::list_bookmarks,
            commands::bookmarks::add_bookmark,
            commands::bookmarks::remove_bookmark,
            commands::recyclebin::list_recycled_items,
            commands::recyclebin::restore_recycled_item,
            commands::recyclebin::permanently_delete_recycled_item,
            commands::recyclebin::empty_recyclebin,
            commands::recyclebin::cleanup_orphan_dirs,
            commands::provider_sync::provider_sync_status,
            commands::provider_sync::provider_sync_run,
            commands::provider_sync::provider_sync_switch,
            commands::provider_sync::provider_sync_clone,
            commands::provider_sync::provider_sync_repair,
            commands::provider_sync::provider_sync_restore,
            commands::provider_sync::provider_sync_prune,
        ])
        .setup(|app| {
            #[cfg(desktop)]
            app.handle()
                .plugin(tauri_plugin_updater::Builder::new().build())?;

            watcher::fs_watcher::start_watcher(app.handle().clone());

            // Opt-in as well: the thread idles while the search index is off.
            session_core::search_index::start();

            // Keeps the usage of sessions that a CLI cleans up later.
            session_core::usage_ledger::start_background_recording();

            // Online price updates are opt-in; both calls are no-ops while off.
            tauri::async_runtime::spawn(async {
                let _ = tauri::async_runtime::spawn_blocking(session_core::pricing_sync::init).await;
                session_core::pricing_sync::auto_refresh_loop().await;
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
