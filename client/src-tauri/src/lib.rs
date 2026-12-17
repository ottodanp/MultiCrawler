//! Thin Tauri shell for the MultiCrawler desktop application.

#![forbid(unsafe_code)]

pub mod app_info;
pub mod commands;

/// Builds and runs the MultiCrawler application.
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|_app, _args, _cwd| {}))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![commands::get_app_info])
        .run(tauri::generate_context!())
        .expect("error while running MultiCrawler");
}
