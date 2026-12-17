use tauri::State;

use crate::AppState;
use crate::error::CmdError;
pub use crate::secrets::SessionStatus;

/// Encrypt and store a saved site's imported Cookie header.
#[tauri::command(rename_all = "snake_case")]
pub async fn set_cookie_header(
    state: State<'_, AppState>,
    site_id: String,
    cookie_header: String,
) -> Result<SessionStatus, CmdError> {
    state
        .manager
        .set_cookie_header(&site_id, &cookie_header)
        .await
}

/// Delete a saved site's imported Cookie header blob.
#[tauri::command(rename_all = "snake_case")]
pub async fn clear_cookie_header(
    state: State<'_, AppState>,
    site_id: String,
) -> Result<SessionStatus, CmdError> {
    state.manager.clear_cookie_header(&site_id).await
}

/// Report whether a saved site has an imported Cookie header and browser profile.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_session_status(
    state: State<'_, AppState>,
    site_id: String,
) -> Result<SessionStatus, CmdError> {
    state.manager.get_session_status(&site_id).await
}
