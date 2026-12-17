use serde::{Deserialize, Serialize};

/// Version of the cross-branch command, event, and DTO contract implemented by the client.
pub const CONTRACT_VERSION: u32 = 1;

/// Version of the client-owned app database schema exposed to the WebView.
pub const SCHEMA_VERSION: u32 = crate::db::schema::SCHEMA_VERSION as u32;

/// Application metadata returned by the `get_app_info` command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppInfo {
    pub app_version: String,
    pub contract_version: u32,
    pub schema_version: u32,
}

/// Builds the current application info from compile-time package metadata and contract constants.
pub fn app_info() -> AppInfo {
    AppInfo {
        app_version: env!("CARGO_PKG_VERSION").to_owned(),
        contract_version: CONTRACT_VERSION,
        schema_version: SCHEMA_VERSION,
    }
}
