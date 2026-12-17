use multicrawler_crawler::FileListing;
use tauri::State;

use crate::AppState;
use crate::error::CmdError;

/// List committed files under `saved/` or `mirror/` for a saved run.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_run_files(
    state: State<'_, AppState>,
    run_id: String,
    directory: Option<String>,
) -> Result<FileListing, CmdError> {
    state
        .manager
        .list_run_files(&run_id, directory.as_deref())
        .await
}
