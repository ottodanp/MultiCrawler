use tauri::State;

use crate::AppState;
use crate::db::AppSettings;
use crate::error::CmdError;
pub use crate::manager::settings::OutputRootChoice;

/// Return app settings, using contract defaults for missing rows.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_app_settings(state: State<'_, AppState>) -> Result<AppSettings, CmdError> {
    state.manager.db().get_app_settings().await
}

/// Validate and persist app settings, updating the shared request gate.
#[tauri::command(rename_all = "snake_case")]
pub async fn save_app_settings(
    state: State<'_, AppState>,
    output_root: String,
    global_concurrency: u32,
) -> Result<AppSettings, CmdError> {
    state
        .manager
        .save_app_settings(AppSettings {
            output_root,
            global_concurrency,
        })
        .await
}

/// Open the native folder picker and retain the chosen output root.
#[tauri::command(rename_all = "snake_case")]
pub async fn pick_output_root(state: State<'_, AppState>) -> Result<OutputRootChoice, CmdError> {
    let manager = state.manager.clone();
    let picker = state.output_root_picker.clone();
    tauri::async_runtime::spawn_blocking(move || manager.pick_output_root(picker.as_ref()))
        .await
        .map_err(|error| {
            CmdError::new(
                "dialog_failed",
                format!("failed to pick output folder: {error}"),
            )
        })?
}
