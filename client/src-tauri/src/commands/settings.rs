use tauri::State;

use crate::AppState;
use crate::db::AppSettings;
use crate::error::CmdError;

/// Return app settings, using contract defaults for missing rows.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_app_settings(state: State<'_, AppState>) -> Result<AppSettings, CmdError> {
    state.manager.db().get_app_settings().await
}
