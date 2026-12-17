use tauri::State;

use crate::AppState;
use crate::error::CmdError;

/// Open the visible browser for a pending verification challenge.
#[tauri::command(rename_all = "snake_case")]
pub async fn begin_verification(
    state: State<'_, AppState>,
    run_id: String,
) -> Result<(), CmdError> {
    state.manager.begin_verification(&run_id).await
}

/// Harvest the verified session, close the browser, and retry the challenge URL.
#[tauri::command(rename_all = "snake_case")]
pub async fn complete_verification(
    state: State<'_, AppState>,
    run_id: String,
) -> Result<(), CmdError> {
    state.manager.complete_verification(&run_id).await
}

/// Close the verification browser, block the pending origin, and continue the run.
#[tauri::command(rename_all = "snake_case")]
pub async fn skip_verification(state: State<'_, AppState>, run_id: String) -> Result<(), CmdError> {
    state.manager.skip_verification(&run_id).await
}
