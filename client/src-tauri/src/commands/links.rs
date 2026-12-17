use multicrawler_crawler::LinkPage;
use tauri::State;

use crate::AppState;
use crate::error::CmdError;

/// Query classified link rows for a saved run with cursor pagination and search.
#[allow(clippy::too_many_arguments)]
#[tauri::command(rename_all = "snake_case")]
pub async fn list_run_links(
    state: State<'_, AppState>,
    run_id: String,
    classification: String,
    search: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
) -> Result<LinkPage, CmdError> {
    state
        .manager
        .list_run_links(
            &run_id,
            &classification,
            search.as_deref(),
            cursor.as_deref(),
            limit,
        )
        .await
}
