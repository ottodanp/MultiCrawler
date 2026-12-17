use multicrawler_crawler::LogPage;
use tauri::State;

use crate::AppState;
use crate::error::CmdError;

/// Cursor-page persisted run logs, newest page first when no cursor is given.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_run_logs(
    state: State<'_, AppState>,
    run_id: String,
    cursor: Option<String>,
    limit: Option<u32>,
) -> Result<LogPage, CmdError> {
    state
        .manager
        .list_run_logs(&run_id, cursor.as_deref(), limit)
        .await
}
