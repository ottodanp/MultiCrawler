//! Thin Tauri shell for the MultiCrawler desktop application.

#![deny(unsafe_code)]
// Only `secrets::dpapi` (Windows DPAPI FFI) carries a narrowly scoped
// `#[allow(unsafe_code)]`; every other module keeps unsafe code denied.

pub mod app_info;
pub mod clock;
pub mod commands;
pub mod db;
pub mod error;
pub mod events;
pub mod manager;
pub mod secrets;
pub mod slug;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{Manager, WindowEvent};

use crate::db::AppDb;
use crate::manager::{NativeOutputRootPicker, OutputRootPicker, RunManager, SystemFolderOpener};

/// Managed Tauri state shared by every command handler.
pub struct AppState {
    pub manager: Arc<RunManager>,
    pub output_root_picker: Arc<dyn OutputRootPicker>,
}

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Builds and runs the MultiCrawler application.
pub fn run() {
    let mut builder = tauri::Builder::default();
    // Debug/test handle: lets an isolated automated instance run alongside a
    // user's open app. Release builds always enforce single-instance.
    let allow_test_instance =
        cfg!(debug_assertions) && std::env::var_os("MULTICRAWLER_TEST_INSTANCE").is_some();
    if !allow_test_instance {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }));
    }
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let db_path = db::default_app_db_path()?;
            let db = AppDb::open(&db_path)?;
            let manager = RunManager::bootstrap(db, Arc::new(SystemFolderOpener))?;
            let output_root_picker: Arc<dyn OutputRootPicker> =
                Arc::new(NativeOutputRootPicker::new(app.handle().clone()));
            app.manage(AppState {
                manager: Arc::new(manager),
                output_root_picker,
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
            commands::batches::start_batch,
            commands::batches::get_batch,
            commands::runs::pause_run,
            commands::runs::resume_run,
            commands::verification::begin_verification,
            commands::verification::complete_verification,
            commands::verification::skip_verification,
            commands::session::set_cookie_header,
            commands::session::clear_cookie_header,
            commands::session::get_session_status,
            commands::history::list_runs,
            commands::settings::save_app_settings,
            commands::settings::pick_output_root,
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() != "main" {
                    return;
                }
                api.prevent_close();
                if SHUTDOWN_REQUESTED.swap(true, Ordering::SeqCst) {
                    return;
                }
                let app = window.app_handle().clone();
                let manager = app
                    .try_state::<AppState>()
                    .map(|state| Arc::clone(&state.manager));
                tauri::async_runtime::spawn(async move {
                    if let Some(manager) = manager
                        && let Err(error) = manager.shutdown().await
                    {
                        eprintln!("clean shutdown completed with errors: {error}");
                    }
                    app.exit(0);
                });
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running MultiCrawler");
}
