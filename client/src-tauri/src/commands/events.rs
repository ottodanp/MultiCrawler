use tauri::State;
use tauri::ipc::Channel;

use crate::AppState;
use crate::error::CmdError;
use crate::events::AppEvent;

/// Replace the active event subscriber with the latest WebView channel.
#[tauri::command(rename_all = "snake_case")]
pub async fn subscribe_events(
    state: State<'_, AppState>,
    channel: Channel<AppEvent>,
) -> Result<(), CmdError> {
    state.manager.subscribe_events(channel);
    Ok(())
}
