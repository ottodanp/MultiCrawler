use tauri::State;

use crate::AppState;
use crate::error::CmdError;
use crate::manager::history::RunPage;

/// List run history newest-first with optional state/host filters and cursor paging.
#[allow(clippy::too_many_arguments)]
#[tauri::command(rename_all = "snake_case")]
pub async fn list_runs(
    app_state: State<'_, AppState>,
    state: Option<String>,
    host: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
) -> Result<RunPage, CmdError> {
    app_state
        .manager
        .list_runs(state.as_deref(), host.as_deref(), cursor.as_deref(), limit)
        .await
}
