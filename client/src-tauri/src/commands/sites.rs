use multicrawler_crawler::JsMode;
use tauri::State;

use crate::AppState;
use crate::db::{SiteInput, SiteSummary};
use crate::error::CmdError;

/// List saved sites.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_sites(state: State<'_, AppState>) -> Result<Vec<SiteSummary>, CmdError> {
    state.manager.db().list_sites().await
}

/// Save a new site or update an existing saved site.
#[allow(clippy::too_many_arguments)]
#[tauri::command(rename_all = "snake_case")]
pub async fn save_site(
    state: State<'_, AppState>,
    site_id: Option<String>,
    name: String,
    root_url: String,
    per_site_concurrency: u32,
    request_delay_ms: u64,
    max_depth: u32,
    max_pages: u32,
    url_include_patterns: Vec<String>,
    url_exclude_patterns: Vec<String>,
    respect_robots_txt: bool,
    js_mode: JsMode,
    save_raw_responses: bool,
    mirror_site: bool,
    browser_fallback_enabled: bool,
    pattern_set_ids: Vec<String>,
) -> Result<SiteSummary, CmdError> {
    let input = SiteInput {
        site_id,
        name,
        root_url,
        per_site_concurrency,
        request_delay_ms,
        max_depth,
        max_pages,
        url_include_patterns,
        url_exclude_patterns,
        respect_robots_txt,
        js_mode,
        save_raw_responses,
        mirror_site,
        browser_fallback_enabled,
        pattern_set_ids,
    };
    state.manager.db().save_site(input).await
}

/// Delete a saved site unless a non-terminal run references it.
#[tauri::command(rename_all = "snake_case")]
pub async fn delete_site(state: State<'_, AppState>, site_id: String) -> Result<(), CmdError> {
    state.manager.db().delete_site(&site_id).await
}
