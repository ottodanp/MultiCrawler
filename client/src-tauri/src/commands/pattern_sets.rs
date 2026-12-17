use tauri::State;

use crate::AppState;
use crate::db::{Pattern, PatternSet, PatternSetInput};
use crate::error::CmdError;

/// List saved pattern sets.
#[tauri::command(rename_all = "snake_case")]
pub async fn list_pattern_sets(state: State<'_, AppState>) -> Result<Vec<PatternSet>, CmdError> {
    state.manager.db().list_pattern_sets().await
}

/// Save a new pattern set or update an existing one after validation.
#[tauri::command(rename_all = "snake_case")]
pub async fn save_pattern_set(
    state: State<'_, AppState>,
    pattern_set_id: Option<String>,
    name: String,
    patterns: Vec<Pattern>,
) -> Result<PatternSet, CmdError> {
    let input = PatternSetInput {
        pattern_set_id,
        name,
        patterns,
    };
    state.manager.db().save_pattern_set(input).await
}

/// Delete a pattern set unless a saved site references it.
#[tauri::command(rename_all = "snake_case")]
pub async fn delete_pattern_set(
    state: State<'_, AppState>,
    pattern_set_id: String,
) -> Result<(), CmdError> {
    state.manager.delete_pattern_set(&pattern_set_id).await
}
