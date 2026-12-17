use std::env;
use std::path::PathBuf;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::db::storage_error;
use crate::error::CmdError;

/// Contract default app-wide concurrency.
pub const DEFAULT_GLOBAL_CONCURRENCY: u32 = 8;
/// Minimum accepted app-wide concurrency.
pub const MIN_GLOBAL_CONCURRENCY: u32 = 1;
/// Maximum accepted app-wide concurrency.
pub const MAX_GLOBAL_CONCURRENCY: u32 = 128;

/// App-wide settings exposed through `get_app_settings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    pub output_root: String,
    pub global_concurrency: u32,
}

/// Default output root: `%USERPROFILE%\Documents\MultiCrawler`.
#[must_use]
pub fn default_output_root() -> String {
    let home = env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from);
    match home {
        Some(home) => home
            .join("Documents")
            .join("MultiCrawler")
            .to_string_lossy()
            .into_owned(),
        None => PathBuf::from("Documents")
            .join("MultiCrawler")
            .to_string_lossy()
            .into_owned(),
    }
}

/// Contract setting defaults for a fresh or missing row.
#[must_use]
pub fn contract_default_settings() -> AppSettings {
    AppSettings {
        output_root: default_output_root(),
        global_concurrency: DEFAULT_GLOBAL_CONCURRENCY,
    }
}

/// Read settings from `app_settings`, falling back to contract defaults when rows are missing.
pub(crate) fn read_settings(conn: &Connection) -> Result<AppSettings, CmdError> {
    let output_root: Option<String> = conn
        .query_row(
            "SELECT value FROM app_settings WHERE key = 'output_root'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)?;
    let global_concurrency: Option<String> = conn
        .query_row(
            "SELECT value FROM app_settings WHERE key = 'global_concurrency'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)?;

    let output_root = output_root
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(default_output_root);
    let global_concurrency = match global_concurrency {
        Some(raw) => {
            let parsed: u32 = raw.trim().parse().map_err(|_| {
                CmdError::new(
                    "storage_error",
                    "stored global_concurrency is not a valid integer",
                )
            })?;
            if !(MIN_GLOBAL_CONCURRENCY..=MAX_GLOBAL_CONCURRENCY).contains(&parsed) {
                return Err(CmdError::new(
                    "storage_error",
                    format!(
                        "stored global_concurrency must be between {MIN_GLOBAL_CONCURRENCY} and {MAX_GLOBAL_CONCURRENCY}"
                    ),
                ));
            }
            parsed
        }
        None => DEFAULT_GLOBAL_CONCURRENCY,
    };

    Ok(AppSettings {
        output_root,
        global_concurrency,
    })
}

/// Persist both app settings rows atomically.
pub(crate) fn write_settings(conn: &Connection, settings: &AppSettings) -> Result<(), CmdError> {
    let output_root = settings.output_root.trim();
    if output_root.is_empty() {
        return Err(CmdError::validation(
            "output_root",
            "output_root is required",
        ));
    }
    let transaction = conn.unchecked_transaction().map_err(storage_error)?;
    write_global_concurrency(&transaction, settings.global_concurrency)?;
    transaction
        .execute(
            "INSERT INTO app_settings (key, value) VALUES ('output_root', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![output_root],
        )
        .map_err(storage_error)?;
    transaction.commit().map_err(storage_error)?;
    Ok(())
}

/// Persist the app-wide concurrency setting.
pub(crate) fn write_global_concurrency(conn: &Connection, limit: u32) -> Result<(), CmdError> {
    if !(MIN_GLOBAL_CONCURRENCY..=MAX_GLOBAL_CONCURRENCY).contains(&limit) {
        return Err(CmdError::validation(
            "global_concurrency",
            format!(
                "global_concurrency must be between {MIN_GLOBAL_CONCURRENCY} and {MAX_GLOBAL_CONCURRENCY}"
            ),
        ));
    }
    conn.execute(
        "INSERT INTO app_settings (key, value) VALUES ('global_concurrency', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![limit.to_string()],
    )
    .map_err(storage_error)?;
    Ok(())
}
