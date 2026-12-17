use tauri::State;

use crate::AppState;
use crate::error::CmdError;

/// Reveal a validated run folder (or whitelisted subfolder) in the file explorer.
#[tauri::command(rename_all = "snake_case")]
pub async fn open_run_folder(
    state: State<'_, AppState>,
    run_id: String,
    subpath: Option<String>,
) -> Result<(), CmdError> {
    state
        .manager
        .open_run_folder(&run_id, subpath.as_deref())
        .await
}
