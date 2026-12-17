use multicrawler_crawler::MatchPage;
use tauri::State;

use crate::AppState;
use crate::error::CmdError;

/// Query flag matches for a saved run with filters, cursor pagination, and scan coverage.
#[allow(clippy::too_many_arguments)]
#[tauri::command(rename_all = "snake_case")]
pub async fn list_run_matches(
    state: State<'_, AppState>,
    run_id: String,
    pattern_set: Option<String>,
    search: Option<String>,
    cursor: Option<String>,
    limit: Option<u32>,
) -> Result<MatchPage, CmdError> {
    state
        .manager
        .list_run_matches(
            &run_id,
            pattern_set.as_deref(),
            search.as_deref(),
            cursor.as_deref(),
            limit,
        )
        .await
}
