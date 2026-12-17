pub mod batches;
pub mod events;
pub mod files;
pub mod findings;
pub mod folders;
pub mod history;
pub mod links;
pub mod logs;
pub mod pattern_sets;
pub mod runs;
pub mod session;
pub mod settings;
pub mod sites;
pub mod subdomains;
pub mod verification;

use crate::app_info::{AppInfo, app_info};

/// Returns application version and contract/schema version metadata.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_app_info() -> AppInfo {
    app_info()
}
