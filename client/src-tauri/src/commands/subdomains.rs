use multicrawler_crawler::{SubdomainList, SubdomainRecord};
use tauri::State;

use crate::AppState;
use crate::error::CmdError;

/// List active and excluded subdomains for a saved run.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_run_subdomains(
    state: State<'_, AppState>,
    run_id: String,
) -> Result<SubdomainList, CmdError> {
    state.manager.list_run_subdomains(&run_id).await
}

/// Exclude one exact non-root host from an active run.
#[tauri::command(rename_all = "snake_case")]
pub async fn exclude_subdomain(
    state: State<'_, AppState>,
    run_id: String,
    host: String,
) -> Result<SubdomainRecord, CmdError> {
    state.manager.exclude_subdomain(&run_id, &host).await
}
