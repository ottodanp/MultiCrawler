use crate::app_info::{AppInfo, app_info};

/// Returns application version and contract/schema version metadata.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_app_info() -> AppInfo {
    app_info()
}
