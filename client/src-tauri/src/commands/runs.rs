use multicrawler_crawler::RunConfigSnapshot;
use tauri::State;

use crate::AppState;
use crate::error::CmdError;
use crate::manager::run_handle::{RunSummary, StartRunRequest, StartRunResult};

/// Start one run from a saved site.
#[tauri::command(rename_all = "snake_case")]
pub async fn start_run(
    state: State<'_, AppState>,
    site_id: String,
    per_site_concurrency: Option<u32>,
    global_concurrency: Option<u32>,
    output_root: Option<String>,
) -> Result<StartRunResult, CmdError> {
    state
        .manager
        .start_run(StartRunRequest {
            site_id,
            per_site_concurrency,
            global_concurrency,
            output_root,
        })
        .await
}

/// Return the current run summary, including live progress when active.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_run(state: State<'_, AppState>, run_id: String) -> Result<RunSummary, CmdError> {
    state.manager.get_run(&run_id).await
}

/// Return the immutable config snapshot stored for a run.
#[tauri::command(rename_all = "snake_case")]
pub async fn get_run_config(
    state: State<'_, AppState>,
    run_id: String,
) -> Result<RunConfigSnapshot, CmdError> {
    state.manager.get_run_config(&run_id).await
}

/// Pause an active run and persist its paused state.
#[tauri::command(rename_all = "snake_case")]
pub async fn pause_run(state: State<'_, AppState>, run_id: String) -> Result<RunSummary, CmdError> {
    state.manager.pause_run(&run_id).await
}

/// Resume a paused or interrupted run from durable state.
#[tauri::command(rename_all = "snake_case")]
pub async fn resume_run(
    state: State<'_, AppState>,
    run_id: String,
) -> Result<RunSummary, CmdError> {
    state.manager.resume_run(&run_id).await
}

/// Cancel an active run, finalize partial outputs, and return the run summary.
#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_run(
    state: State<'_, AppState>,
    run_id: String,
) -> Result<RunSummary, CmdError> {
    state.manager.cancel_run(&run_id).await
}
