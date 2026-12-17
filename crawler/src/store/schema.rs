//! SQLite pragmas and versioned schema migrations for `run.db`.

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

use crate::error::CrawlError;

/// Current schema version stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: i64 = 6;

const SCHEMA_V1: &str = r#"
CREATE TABLE run (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    run_id TEXT NOT NULL,
    site_id TEXT,
    batch_id TEXT,
    root_url TEXT NOT NULL,
    registrable_domain TEXT NOT NULL,
    scope TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN (
        'queued', 'running', 'awaiting_verification', 'paused', 'interrupted',
        'cancelled', 'completed', 'completed_with_errors', 'failed'
    )),
    pause_reason TEXT CHECK (pause_reason IS NULL OR pause_reason IN ('user', 'storage_error', 'app_close')),
    error_summary TEXT,
    config_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    updated_at TEXT NOT NULL,
    export_generation INTEGER NOT NULL DEFAULT 0,
    pending_verification_json TEXT,
    browser_version TEXT
) STRICT;

CREATE TABLE urls (
    url_key TEXT PRIMARY KEY,
    original_url TEXT NOT NULL,
    canonical_url TEXT NOT NULL,
    host TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'page' CHECK (kind IN ('page', 'asset')),
    depth INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN (
        'queued', 'in_flight', 'done', 'failed', 'skipped', 'excluded'
    )),
    lease_token TEXT,
    lease_expires_at TEXT,
    attempt_count INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT,
    http_status INTEGER,
    content_type TEXT,
    body_size INTEGER,
    final_url TEXT,
    error TEXT,
    skip_reason TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    completed_at TEXT
) STRICT;

CREATE INDEX urls_claim_idx ON urls (state, depth, next_attempt_at);

CREATE TABLE attempts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    url_key TEXT NOT NULL REFERENCES urls(url_key) ON DELETE CASCADE,
    attempt_no INTEGER NOT NULL,
    started_at TEXT NOT NULL,
    finished_at TEXT NOT NULL,
    outcome TEXT NOT NULL,
    http_status INTEGER,
    error TEXT,
    retry_after_ms INTEGER,
    next_attempt_at TEXT,
    UNIQUE (url_key, attempt_no)
) STRICT;

CREATE INDEX attempts_url_idx ON attempts (url_key, attempt_no);

CREATE TABLE artifacts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    artifact_id TEXT NOT NULL UNIQUE,
    url_key TEXT NOT NULL REFERENCES urls(url_key) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('raw', 'mirror', 'asset')),
    relative_path TEXT NOT NULL,
    temp_path TEXT,
    sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'committed', 'removed')),
    host TEXT,
    excluded INTEGER NOT NULL DEFAULT 0 CHECK (excluded IN (0, 1)),
    created_at TEXT NOT NULL,
    committed_at TEXT
) STRICT;

CREATE INDEX artifacts_state_idx ON artifacts (state, kind);

CREATE TABLE links (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_url TEXT NOT NULL,
    target_url TEXT NOT NULL,
    anchor_text TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('link', 'redirect')),
    source_host TEXT NOT NULL,
    target_host TEXT NOT NULL,
    source_depth INTEGER NOT NULL,
    exclusion_reason TEXT CHECK (exclusion_reason IS NULL OR exclusion_reason IN (
        'source_host_excluded', 'target_host_excluded', 'both_hosts_excluded'
    )),
    UNIQUE (source_url, target_url)
) STRICT;

CREATE TABLE run_events (
    seq INTEGER PRIMARY KEY,
    at TEXT NOT NULL,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL
) STRICT;

CREATE TABLE run_logs (
    seq INTEGER PRIMARY KEY,
    at TEXT NOT NULL,
    level TEXT NOT NULL CHECK (level IN ('debug', 'info', 'warn', 'error')),
    message TEXT NOT NULL
) STRICT;
"#;

const SCHEMA_V2: &str = r#"
ALTER TABLE urls ADD COLUMN excluded_at TEXT;

CREATE TABLE excluded_hosts (
    host TEXT PRIMARY KEY,
    excluded_at TEXT NOT NULL
) STRICT;

CREATE TABLE robots_cache (
    origin TEXT PRIMARY KEY,
    outcome TEXT NOT NULL CHECK (outcome IN ('rules', 'allow_all', 'disallow_all')),
    body TEXT,
    crawl_delay_ms INTEGER,
    fetched_at TEXT NOT NULL
) STRICT;
"#;

const SCHEMA_V3: &str = r#"
ALTER TABLE urls ADD COLUMN redirect_hops INTEGER NOT NULL DEFAULT 0;
"#;

const SCHEMA_V4: &str = r#"
ALTER TABLE urls ADD COLUMN raw_skipped INTEGER NOT NULL DEFAULT 0 CHECK (raw_skipped IN (0, 1));
ALTER TABLE urls ADD COLUMN css_depth INTEGER NOT NULL DEFAULT 0;
ALTER TABLE artifacts ADD COLUMN content_type TEXT;

CREATE TABLE matches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    url_key TEXT NOT NULL REFERENCES urls(url_key) ON DELETE CASCADE,
    pattern_set TEXT NOT NULL,
    pattern TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('literal', 'regex')),
    url TEXT NOT NULL,
    host TEXT NOT NULL,
    match_text TEXT NOT NULL,
    context TEXT NOT NULL
) STRICT;

CREATE INDEX matches_host_idx ON matches (host, id);

CREATE TABLE scan_results (
    url_key TEXT PRIMARY KEY REFERENCES urls(url_key) ON DELETE CASCADE,
    url TEXT NOT NULL,
    host TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('scanned', 'partial', 'non_text', 'failed')),
    truncated INTEGER NOT NULL DEFAULT 0 CHECK (truncated IN (0, 1)),
    encoding TEXT,
    replacement_chars INTEGER NOT NULL DEFAULT 0 CHECK (replacement_chars IN (0, 1)),
    scanned_at TEXT NOT NULL
) STRICT;

CREATE INDEX scan_results_host_idx ON scan_results (host);

CREATE TABLE mirror_paths (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path_key TEXT NOT NULL UNIQUE,
    relative_path TEXT NOT NULL UNIQUE,
    url_key TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('mirror', 'asset')),
    url TEXT NOT NULL,
    host TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (url_key, kind)
) STRICT;
"#;

const SCHEMA_V5: &str = r#"
CREATE TABLE origin_verification (
    origin TEXT PRIMARY KEY,
    host TEXT NOT NULL,
    consecutive_attempts INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_attempts >= 0),
    browser_only INTEGER NOT NULL DEFAULT 0 CHECK (browser_only IN (0, 1)),
    blocked_challenge INTEGER NOT NULL DEFAULT 0 CHECK (blocked_challenge IN (0, 1)),
    updated_at TEXT NOT NULL
) STRICT;

CREATE INDEX origin_verification_host_idx ON origin_verification (host);

CREATE TABLE session_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    harvested_at TEXT,
    user_agent TEXT
) STRICT;

INSERT INTO session_state (id, harvested_at, user_agent) VALUES (1, NULL, NULL);
"#;

/// Configure every writer connection with the contract pragmas.
pub(crate) fn configure_writer(conn: &Connection, db_path: &Path) -> Result<(), CrawlError> {
    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(|error| storage_error(db_path, error))?;
    if !journal_mode.eq_ignore_ascii_case("wal") {
        return Err(CrawlError::Storage {
            path: Some(db_path.to_path_buf()),
            message: format!("failed to enable WAL journal mode (got {journal_mode})"),
        });
    }
    conn.execute_batch(
        "PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;",
    )
    .map_err(|error| storage_error(db_path, error))?;
    // Detect a read-only database file or directory during open rather than
    // letting a later write fail unexpectedly.
    conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK;")
        .map_err(|error| storage_error(db_path, error))?;
    Ok(())
}

/// Configure a short-lived read connection.
pub(crate) fn configure_reader(conn: &Connection, db_path: &Path) -> Result<(), CrawlError> {
    conn.busy_timeout(Duration::from_millis(5000))
        .map_err(|error| storage_error(db_path, error))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|error| storage_error(db_path, error))?;
    Ok(())
}

/// Apply versioned migrations using `PRAGMA user_version`.
pub(crate) fn migrate(conn: &mut Connection, db_path: &Path) -> Result<(), CrawlError> {
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|error| storage_error(db_path, error))?;
    if version == SCHEMA_VERSION {
        return Ok(());
    }
    if version > SCHEMA_VERSION {
        return Err(CrawlError::Storage {
            path: Some(db_path.to_path_buf()),
            message: format!(
                "run database schema version {version} is newer than supported version {SCHEMA_VERSION}"
            ),
        });
    }
    let transaction = conn
        .transaction()
        .map_err(|error| storage_error(db_path, error))?;
    if version < 1 {
        transaction
            .execute_batch(SCHEMA_V1)
            .map_err(|error| storage_error(db_path, error))?;
    }
    if version < 2 {
        transaction
            .execute_batch(SCHEMA_V2)
            .map_err(|error| storage_error(db_path, error))?;
    }
    if version < 3 {
        transaction
            .execute_batch(SCHEMA_V3)
            .map_err(|error| storage_error(db_path, error))?;
    }
    if version < 4 {
        transaction
            .execute_batch(SCHEMA_V4)
            .map_err(|error| storage_error(db_path, error))?;
    }
    if version < 5 {
        transaction
            .execute_batch(SCHEMA_V5)
            .map_err(|error| storage_error(db_path, error))?;
    }
    if version < 6 {
        // Migration is idempotent for databases whose user_version was
        // downgraded after the columns were already present.
        if !column_exists(&transaction, "run", "pending_trigger_url_key")
            .map_err(|error| storage_error(db_path, error))?
        {
            transaction
                .execute_batch("ALTER TABLE run ADD COLUMN pending_trigger_url_key TEXT;")
                .map_err(|error| storage_error(db_path, error))?;
        }
        if !column_exists(&transaction, "run", "pending_trigger_url")
            .map_err(|error| storage_error(db_path, error))?
        {
            transaction
                .execute_batch("ALTER TABLE run ADD COLUMN pending_trigger_url TEXT;")
                .map_err(|error| storage_error(db_path, error))?;
        }
    }
    transaction
        .pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(|error| storage_error(db_path, error))?;
    transaction
        .commit()
        .map_err(|error| storage_error(db_path, error))?;
    Ok(())
}

pub(crate) fn column_exists(
    conn: &Connection,
    table: &str,
    column: &str,
) -> Result<bool, rusqlite::Error> {
    let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    for row in rows {
        if row? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn storage_error(db_path: &Path, error: impl std::fmt::Display) -> CrawlError {
    CrawlError::Storage {
        path: Some(db_path.to_path_buf()),
        message: error.to_string(),
    }
}
