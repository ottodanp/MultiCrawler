//! Thin Tauri shell for the MultiCrawler desktop application.

#![forbid(unsafe_code)]

pub mod app_info;
pub mod clock;
pub mod commands;
pub mod db;
pub mod error;
pub mod events;
pub mod manager;
pub mod slug;

use std::sync::Arc;

use tauri::Manager;

use crate::db::AppDb;
use crate::manager::{RunManager, SystemFolderOpener};

/// Managed Tauri state shared by every command handler.
pub struct AppState {
    pub manager: Arc<RunManager>,
}

/// Builds and runs the MultiCrawler application.
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let db_path = db::default_app_db_path()?;
            let db = AppDb::open(&db_path)?;
            let manager = RunManager::bootstrap(db, Arc::new(SystemFolderOpener))?;
            app.manage(AppState {
                manager: Arc::new(manager),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_app_info,
            commands::events::subscribe_events,
            commands::sites::list_sites,
            commands::sites::save_site,
            commands::sites::delete_site,
            commands::runs::start_run,
            commands::runs::get_run,
            commands::runs::get_run_config,
            commands::folders::open_run_folder,
            commands::settings::get_app_settings,
            commands::logs::list_run_logs,
            commands::subdomains::list_run_subdomains,
            commands::subdomains::exclude_subdomain,
            commands::links::list_run_links,
            commands::runs::cancel_run,
            commands::pattern_sets::list_pattern_sets,
            commands::pattern_sets::save_pattern_set,
            commands::pattern_sets::delete_pattern_set,
            commands::findings::list_run_matches,
            commands::files::list_run_files,
        ])
        .run(tauri::generate_context!())
        .expect("error while running MultiCrawler");
}
