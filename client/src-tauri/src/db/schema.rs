use std::path::Path;

use rusqlite::{Connection, params};

use crate::db::settings::{DEFAULT_GLOBAL_CONCURRENCY, default_output_root};
use crate::error::CmdError;

/// Current app database schema version stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: i64 = 3;

const SCHEMA_V1: &str = r#"
CREATE TABLE saved_sites (
    site_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_url TEXT NOT NULL,
    registrable_domain TEXT NOT NULL,
    slug TEXT NOT NULL,
    config_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE app_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

CREATE TABLE batches (
    batch_id TEXT PRIMARY KEY,
    created_at TEXT NOT NULL,
    global_concurrency INTEGER NOT NULL CHECK (global_concurrency BETWEEN 1 AND 128)
) STRICT;

CREATE TABLE runs (
    run_id TEXT PRIMARY KEY,
    batch_id TEXT NOT NULL REFERENCES batches(batch_id),
    site_id TEXT NOT NULL,
    site_name TEXT NOT NULL,
    root_url TEXT NOT NULL,
    registrable_domain TEXT NOT NULL,
    output_dir TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN (
        'queued', 'running', 'awaiting_verification', 'paused', 'interrupted',
        'cancelled', 'completed', 'completed_with_errors', 'failed'
    )),
    pause_reason TEXT CHECK (pause_reason IS NULL OR pause_reason IN ('user', 'storage_error', 'app_close')),
    error_summary TEXT,
    queued INTEGER NOT NULL DEFAULT 0,
    in_flight INTEGER NOT NULL DEFAULT 0,
    done INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    skipped INTEGER NOT NULL DEFAULT 0,
    excluded INTEGER NOT NULL DEFAULT 0,
    pages_per_second REAL,
    active_hosts INTEGER NOT NULL DEFAULT 0,
    pending_verification_json TEXT,
    config_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT
) STRICT;

CREATE INDEX runs_domain_state_idx ON runs (registrable_domain, state);
CREATE INDEX runs_site_state_idx ON runs (site_id, state);

CREATE TABLE batch_runs (
    batch_id TEXT NOT NULL REFERENCES batches(batch_id) ON DELETE CASCADE,
    run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    PRIMARY KEY (batch_id, run_id)
) STRICT;
"#;

const SCHEMA_V2: &str = r#"
CREATE TABLE pattern_sets (
    pattern_set_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    patterns_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;
"#;

const SCHEMA_V3: &str = r#"
ALTER TABLE runs ADD COLUMN last_event_seq INTEGER NOT NULL DEFAULT 0;
"#;

/// Configure every writer connection with the contract pragmas.
pub(crate) fn configure_writer(conn: &Connection, db_path: &Path) -> Result<(), CmdError> {
    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
    if !journal_mode.eq_ignore_ascii_case("wal") {
        return Err(CmdError::storage(
            Some(db_path),
            format!("failed to enable WAL journal mode (got {journal_mode})"),
        ));
    }
    conn.execute_batch(
        "PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;",
    )
    .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
    // Detect a read-only database file or directory during open rather than
    // letting a later write fail unexpectedly.
    conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK;")
        .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
    Ok(())
}

/// Apply versioned migrations using `PRAGMA user_version`.
pub(crate) fn migrate(conn: &mut Connection, db_path: &Path) -> Result<(), CmdError> {
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    if version > SCHEMA_VERSION {
        return Err(CmdError::storage(
            Some(db_path),
            format!(
                "app database schema version {version} is newer than supported version {SCHEMA_VERSION}"
            ),
        ));
    }

    let transaction = conn
        .transaction()
        .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
    if version < 1 {
        transaction
            .execute_batch(SCHEMA_V1)
            .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO app_settings (key, value) VALUES ('output_root', ?1), ('global_concurrency', ?2)",
                params![default_output_root(), DEFAULT_GLOBAL_CONCURRENCY.to_string()],
            )
            .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
    }
    if version < 2 {
        transaction
            .execute_batch(SCHEMA_V2)
            .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
    }
    if version < 3 {
        transaction
            .execute_batch(SCHEMA_V3)
            .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
    }
    transaction
        .pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
    transaction
        .commit()
        .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
    Ok(())
}
