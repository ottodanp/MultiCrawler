use tauri::State;

use crate::AppState;
use crate::error::CmdError;
use crate::manager::batch::{BatchSummary, StartBatchRequest, StartBatchResult};

/// Start one or more saved sites as one concurrent batch.
#[tauri::command(rename_all = "snake_case")]
pub async fn start_batch(
    state: State<'_, AppState>,
    site_ids: Vec<String>,
    global_concurrency: Option<u32>,
    output_root: Option<String>,
) -> Result<StartBatchResult, CmdError> {
    state
        .manager
        .start_batch(StartBatchRequest {
            site_ids,
            global_concurrency,
            output_root,
        })
        .await
}

/// Return a reload-safe batch overview with member run summaries.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_batch(
    state: State<'_, AppState>,
    batch_id: String,
) -> Result<BatchSummary, CmdError> {
    state.manager.get_batch(&batch_id).await
}
