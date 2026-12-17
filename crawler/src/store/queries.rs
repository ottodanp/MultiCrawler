//! Typed SQLite queries used by the store actor, readers, and exporters.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::api::{ExclusionReason, LinkKind, LinkRow};
use crate::config::RunConfigSnapshot;
use crate::error::CrawlError;
use crate::events::{
    LogEntry, LogLevel, LogPage, PauseReason, PendingVerification, RunProgress, RunSnapshot,
    RunState,
};
use crate::url_scope::Scope;
use crate::{RunId, Timestamp};

/// Stored run metadata and frozen configuration snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRun {
    /// Run identifier.
    pub run_id: RunId,
    /// Optional site identifier supplied by the client.
    pub site_id: Option<String>,
    /// Optional batch identifier supplied by the client.
    pub batch_id: Option<String>,
    /// Normalized root URL.
    pub root_url: String,
    /// Registrable domain or exact host.
    pub registrable_domain: String,
    /// Scope rule applied to the run.
    pub scope: Scope,
    /// Current lifecycle state.
    pub state: RunState,
    /// Pause reason when paused.
    pub pause_reason: Option<PauseReason>,
    /// Optional error summary.
    pub error_summary: Option<String>,
    /// Frozen configuration snapshot.
    pub config: RunConfigSnapshot,
    /// Creation timestamp.
    pub created_at: Timestamp,
    /// Start timestamp.
    pub started_at: Option<Timestamp>,
    /// Terminal timestamp.
    pub finished_at: Option<Timestamp>,
    /// Manifest export generation counter.
    pub export_generation: u64,
    /// Pending verification record, if any.
    pub pending_verification: Option<PendingVerification>,
    /// Detected browser version, if any.
    pub browser_version: Option<String>,
}

/// Input used to initialize the singleton `run` row and the seed URL.
#[derive(Debug, Clone)]
pub struct NewRun {
    /// Run identifier supplied by the client or generated at start.
    pub run_id: RunId,
    /// Optional site identifier.
    pub site_id: Option<String>,
    /// Optional batch identifier.
    pub batch_id: Option<String>,
    /// Original root URL as supplied.
    pub original_root_url: String,
    /// Frozen configuration snapshot.
    pub config: RunConfigSnapshot,
    /// Creation timestamp.
    pub created_at: Timestamp,
}

/// URL row claimed by a worker under a lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedUrl {
    /// SHA-256 hex key of the canonical URL.
    pub url_key: String,
    /// Original URL as discovered.
    pub original_url: String,
    /// Canonical URL.
    pub canonical_url: String,
    /// Host of the canonical URL.
    pub host: String,
    /// Link depth from the root.
    pub depth: u32,
    /// Number of recorded attempts so far.
    pub attempt_count: u32,
    /// Lease token held by the worker.
    pub lease_token: String,
    /// Lease expiry timestamp.
    pub lease_expires_at: Timestamp,
}

/// Result fields committed with a successful page fetch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UrlCompletion {
    /// Final HTTP status.
    pub http_status: Option<u16>,
    /// Final response content type.
    pub content_type: Option<String>,
    /// Response body size in bytes.
    pub body_size: Option<u64>,
    /// Final URL after redirects.
    pub final_url: Option<String>,
}

/// One recorded HTTP attempt for a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptRecord {
    /// URL key the attempt belongs to.
    pub url_key: String,
    /// Attempt start timestamp.
    pub started_at: Timestamp,
    /// Attempt finish timestamp.
    pub finished_at: Timestamp,
    /// Short outcome label.
    pub outcome: String,
    /// HTTP status when one was received.
    pub http_status: Option<u16>,
    /// Error text when the attempt failed.
    pub error: Option<String>,
    /// Delay honored before the next attempt.
    pub retry_after_ms: Option<u64>,
    /// Scheduled next attempt timestamp, when a retry is planned.
    pub next_attempt_at: Option<Timestamp>,
}

/// Compute the SHA-256 hex key for a canonical URL.
#[must_use]
pub fn url_key_for(canonical_url: &str) -> String {
    sha256_hex(canonical_url.as_bytes())
}

/// Load the singleton run row.
pub fn load_run(conn: &Connection) -> Result<StoredRun, CrawlError> {
    let row = conn
        .query_row(
            "SELECT run_id, site_id, batch_id, root_url, registrable_domain, scope, state,
                    pause_reason, error_summary, config_json, created_at, started_at,
                    finished_at, export_generation, pending_verification_json, browser_version
             FROM run WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, String>(9)?,
                    row.get::<_, String>(10)?,
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, Option<String>>(12)?,
                    row.get::<_, i64>(13)?,
                    row.get::<_, Option<String>>(14)?,
                    row.get::<_, Option<String>>(15)?,
                ))
            },
        )
        .optional()
        .map_err(storage_error)?;
    let Some((
        run_id,
        site_id,
        batch_id,
        root_url,
        registrable_domain,
        scope,
        state,
        pause_reason,
        error_summary,
        config_json,
        created_at,
        started_at,
        finished_at,
        export_generation,
        pending_verification_json,
        browser_version,
    )) = row
    else {
        return Err(CrawlError::NotFound {
            message: "run row is missing from run.db".to_owned(),
        });
    };
    let scope = Scope::parse(&scope).ok_or_else(|| corrupt(format!("unknown scope {scope}")))?;
    let state = RunState::parse(&state).ok_or_else(|| corrupt(format!("unknown state {state}")))?;
    let pause_reason = match pause_reason {
        Some(value) => Some(
            PauseReason::parse(&value)
                .ok_or_else(|| corrupt(format!("unknown pause reason {value}")))?,
        ),
        None => None,
    };
    let config: RunConfigSnapshot = serde_json::from_str(&config_json)
        .map_err(|error| corrupt(format!("invalid config snapshot JSON: {error}")))?;
    let pending_verification = match pending_verification_json {
        Some(value) => Some(
            serde_json::from_str(&value)
                .map_err(|error| corrupt(format!("invalid pending verification JSON: {error}")))?,
        ),
        None => None,
    };
    Ok(StoredRun {
        run_id,
        site_id,
        batch_id,
        root_url,
        registrable_domain,
        scope,
        state,
        pause_reason,
        error_summary,
        config,
        created_at,
        started_at,
        finished_at,
        export_generation: export_generation.max(0) as u64,
        pending_verification,
        browser_version,
    })
}

/// Compute live progress counters from URL rows.
pub fn run_progress(conn: &Connection) -> Result<RunProgress, CrawlError> {
    let (queued, in_flight, done, failed, skipped, excluded, active_hosts): (
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
    ) = conn
        .query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN state = 'queued' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'in_flight' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'done' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'failed' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'skipped' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'excluded' THEN 1 ELSE 0 END), 0),
                COUNT(DISTINCT CASE WHEN state != 'excluded' THEN host END)
             FROM urls",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .map_err(storage_error)?;
    Ok(RunProgress {
        queued: queued.max(0) as u64,
        in_flight: in_flight.max(0) as u64,
        done: done.max(0) as u64,
        failed: failed.max(0) as u64,
        skipped: skipped.max(0) as u64,
        excluded: excluded.max(0) as u64,
        pages_per_second: None,
        active_hosts: active_hosts.max(0) as u64,
    })
}

/// Build a run snapshot from the stored run row and live URL counters.
pub fn load_run_snapshot(conn: &Connection) -> Result<RunSnapshot, CrawlError> {
    let run = load_run(conn)?;
    let progress = run_progress(conn)?;
    Ok(RunSnapshot {
        state: run.state,
        pause_reason: run.pause_reason,
        error_summary: run.error_summary,
        progress,
        pending_verification: run.pending_verification,
    })
}

/// Initialize the singleton run row and queue the root URL.
pub fn initialize_run(conn: &mut Connection, new: &NewRun) -> Result<(), CrawlError> {
    let root = url::Url::parse(&new.config.root_url)
        .map_err(|error| corrupt(format!("invalid snapshot root URL: {error}")))?;
    let host = root
        .host_str()
        .ok_or_else(|| corrupt("snapshot root URL has no host"))?
        .to_owned();
    let config_json = serde_json::to_string(&new.config)
        .map_err(|error| corrupt(format!("failed to serialize config snapshot: {error}")))?;
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    transaction
        .execute(
            "INSERT INTO run (
                id, run_id, site_id, batch_id, root_url, registrable_domain, scope,
                state, pause_reason, error_summary, config_json, created_at, started_at,
                finished_at, updated_at, export_generation
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, 'queued', NULL, NULL, ?7, ?8, NULL, NULL, ?8, 0)",
            params![
                new.run_id,
                new.site_id,
                new.batch_id,
                new.config.root_url,
                new.config.registrable_domain,
                new.config.scope.as_str(),
                config_json,
                new.created_at,
            ],
        )
        .map_err(storage_error)?;
    insert_url_in_transaction(
        &transaction,
        &new.original_root_url,
        &new.config.root_url,
        &host,
        0,
        &new.created_at,
    )?;
    transaction.commit().map_err(storage_error)?;
    Ok(())
}

/// Insert a queued URL row and return its key.
pub fn insert_url(
    conn: &Connection,
    original_url: &str,
    canonical_url: &str,
    host: &str,
    depth: u32,
    now: &str,
) -> Result<String, CrawlError> {
    let url_key = url_key_for(canonical_url);
    conn.execute(
        "INSERT OR IGNORE INTO urls (
            url_key, original_url, canonical_url, host, kind, depth, state,
            created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, 'page', ?5, 'queued', ?6, ?6)",
        params![
            url_key,
            original_url,
            canonical_url,
            host,
            i64::from(depth),
            now
        ],
    )
    .map_err(storage_error)?;
    Ok(url_key)
}

fn insert_url_in_transaction(
    transaction: &rusqlite::Transaction<'_>,
    original_url: &str,
    canonical_url: &str,
    host: &str,
    depth: u32,
    now: &str,
) -> Result<String, CrawlError> {
    let url_key = url_key_for(canonical_url);
    transaction
        .execute(
            "INSERT OR IGNORE INTO urls (
                url_key, original_url, canonical_url, host, kind, depth, state,
                created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, 'page', ?5, 'queued', ?6, ?6)",
            params![
                url_key,
                original_url,
                canonical_url,
                host,
                i64::from(depth),
                now
            ],
        )
        .map_err(storage_error)?;
    Ok(url_key)
}

/// Claim the next eligible queued or expired-lease URL under a new lease.
pub fn claim_next_url(
    conn: &mut Connection,
    lease_token: &str,
    now: &str,
    lease_expires_at: &str,
) -> Result<Option<ClaimedUrl>, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let row = transaction
        .query_row(
            "SELECT url_key, original_url, canonical_url, host, depth, attempt_count
             FROM urls
             WHERE (
                (state = 'queued' AND (next_attempt_at IS NULL OR next_attempt_at <= ?1))
                OR (state = 'in_flight' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?1)
             )
             ORDER BY depth ASC, rowid ASC
             LIMIT 1",
            params![now],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            },
        )
        .optional()
        .map_err(storage_error)?;
    let Some((url_key, original_url, canonical_url, host, depth, attempt_count)) = row else {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    };
    let changed = transaction
        .execute(
            "UPDATE urls
             SET state = 'in_flight', lease_token = ?1, lease_expires_at = ?2, updated_at = ?3
             WHERE url_key = ?4
               AND (
                    (state = 'queued' AND (next_attempt_at IS NULL OR next_attempt_at <= ?3))
                    OR (state = 'in_flight' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?3)
               )",
            params![lease_token, lease_expires_at, now, url_key],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    }
    transaction.commit().map_err(storage_error)?;
    Ok(Some(ClaimedUrl {
        url_key,
        original_url,
        canonical_url,
        host,
        depth: depth.max(0) as u32,
        attempt_count: attempt_count.max(0) as u32,
        lease_token: lease_token.to_owned(),
        lease_expires_at: lease_expires_at.to_owned(),
    }))
}

/// Commit a completed URL only when the lease token still matches.
pub fn complete_url_fenced(
    conn: &Connection,
    url_key: &str,
    lease_token: &str,
    completion: &UrlCompletion,
    now: &str,
) -> Result<bool, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE urls
             SET state = 'done', lease_token = NULL, lease_expires_at = NULL,
                 http_status = ?1, content_type = ?2, body_size = ?3, final_url = ?4,
                 error = NULL, next_attempt_at = NULL, completed_at = ?5, updated_at = ?5
             WHERE url_key = ?6 AND state = 'in_flight' AND lease_token = ?7",
            params![
                completion.http_status.map(i64::from),
                completion.content_type,
                completion.body_size.map(|value| value as i64),
                completion.final_url,
                now,
                url_key,
                lease_token,
            ],
        )
        .map_err(storage_error)?;
    Ok(changed == 1)
}

/// Mark a claimed URL failed only when the lease token still matches.
pub fn fail_url_fenced(
    conn: &Connection,
    url_key: &str,
    lease_token: &str,
    error: &str,
    http_status: Option<u16>,
    now: &str,
) -> Result<bool, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE urls
             SET state = 'failed', lease_token = NULL, lease_expires_at = NULL,
                 http_status = COALESCE(?1, http_status), error = ?2,
                 next_attempt_at = NULL, completed_at = ?3, updated_at = ?3
             WHERE url_key = ?4 AND state = 'in_flight' AND lease_token = ?5",
            params![http_status.map(i64::from), error, now, url_key, lease_token,],
        )
        .map_err(storage_error)?;
    Ok(changed == 1)
}

/// Mark a claimed URL skipped only when the lease token still matches.
pub fn skip_url_fenced(
    conn: &Connection,
    url_key: &str,
    lease_token: &str,
    reason: &str,
    now: &str,
) -> Result<bool, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE urls
             SET state = 'skipped', lease_token = NULL, lease_expires_at = NULL,
                 skip_reason = ?1, error = NULL, next_attempt_at = NULL,
                 completed_at = ?2, updated_at = ?2
             WHERE url_key = ?3 AND state = 'in_flight' AND lease_token = ?4",
            params![reason, now, url_key, lease_token],
        )
        .map_err(storage_error)?;
    Ok(changed == 1)
}

/// Persist one HTTP attempt and update the URL's attempt counter and retry time.
pub fn record_attempt(conn: &mut Connection, record: &AttemptRecord) -> Result<u32, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let exists: Option<i64> = transaction
        .query_row(
            "SELECT 1 FROM urls WHERE url_key = ?1",
            params![record.url_key],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)?;
    if exists.is_none() {
        return Err(corrupt(format!("unknown url_key {}", record.url_key)));
    }
    let attempt_no: i64 = transaction
        .query_row(
            "SELECT COALESCE(MAX(attempt_no), 0) + 1 FROM attempts WHERE url_key = ?1",
            params![record.url_key],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "INSERT INTO attempts (
                url_key, attempt_no, started_at, finished_at, outcome, http_status,
                error, retry_after_ms, next_attempt_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                record.url_key,
                attempt_no,
                record.started_at,
                record.finished_at,
                record.outcome,
                record.http_status.map(i64::from),
                record.error,
                record.retry_after_ms.map(|value| value as i64),
                record.next_attempt_at,
            ],
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "UPDATE urls
             SET attempt_count = ?1, updated_at = ?2, next_attempt_at = ?3
             WHERE url_key = ?4",
            params![
                attempt_no,
                record.finished_at,
                record.next_attempt_at,
                record.url_key,
            ],
        )
        .map_err(storage_error)?;
    transaction.commit().map_err(storage_error)?;
    Ok(attempt_no.max(0) as u32)
}

/// Insert a link edge, ignoring duplicates for the same source/target pair.
pub fn insert_link_row(conn: &Connection, link: &LinkRow) -> Result<(), CrawlError> {
    conn.execute(
        "INSERT INTO links (
            source_url, target_url, anchor_text, kind, source_host, target_host,
            source_depth, exclusion_reason
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (source_url, target_url) DO NOTHING",
        params![
            link.source_url,
            link.target_url,
            link.anchor_text,
            link.kind.as_str(),
            link.source_host,
            link.target_host,
            i64::from(link.source_depth),
            link.exclusion_reason.map(ExclusionReason::as_str),
        ],
    )
    .map_err(storage_error)?;
    Ok(())
}

/// Load all committed link rows in discovery order.
pub fn load_links(conn: &Connection) -> Result<Vec<LinkRow>, CrawlError> {
    let mut statement = conn
        .prepare(
            "SELECT source_url, target_url, anchor_text, kind, source_host,
                    target_host, source_depth, exclusion_reason
             FROM links ORDER BY id ASC",
        )
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })
        .map_err(storage_error)?;
    let mut links = Vec::new();
    for row in rows {
        let (
            source_url,
            target_url,
            anchor_text,
            kind,
            source_host,
            target_host,
            source_depth,
            exclusion_reason,
        ) = row.map_err(storage_error)?;
        let kind =
            LinkKind::parse(&kind).ok_or_else(|| corrupt(format!("unknown link kind {kind}")))?;
        let exclusion_reason = match exclusion_reason {
            Some(value) => Some(
                ExclusionReason::parse(&value)
                    .ok_or_else(|| corrupt(format!("unknown exclusion reason {value}")))?,
            ),
            None => None,
        };
        links.push(LinkRow {
            source_url,
            target_url,
            anchor_text,
            kind,
            source_host,
            target_host,
            source_depth: source_depth.max(0) as u32,
            exclusion_reason,
        });
    }
    Ok(links)
}

/// Append one log entry with the next per-run sequence number.
pub fn append_log(
    conn: &mut Connection,
    level: LogLevel,
    message: &str,
    at: &str,
) -> Result<LogEntry, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let next_seq: i64 = transaction
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM run_logs",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "INSERT INTO run_logs (seq, at, level, message) VALUES (?1, ?2, ?3, ?4)",
            params![next_seq, at, level.as_str(), message],
        )
        .map_err(storage_error)?;
    transaction.commit().map_err(storage_error)?;
    Ok(LogEntry {
        seq: next_seq.max(0) as u64,
        at: at.to_owned(),
        level,
        message: message.to_owned(),
    })
}

/// Cursor-page run logs newest-first pages returned oldest-to-newest within each page.
pub fn list_logs(
    conn: &Connection,
    cursor: Option<&str>,
    limit: usize,
) -> Result<LogPage, CrawlError> {
    let limit = if limit == 0 { 100 } else { limit.min(1000) };
    let before: Option<i64> = match cursor {
        Some(value) => Some(
            value
                .parse::<i64>()
                .map_err(|_| CrawlError::InvalidConfig {
                    field: "cursor".to_owned(),
                    message: "invalid log cursor".to_owned(),
                })?,
        ),
        None => None,
    };
    let fetch_limit = (limit + 1) as i64;
    let mut items = Vec::new();
    if let Some(before) = before {
        let mut statement = conn
            .prepare(
                "SELECT seq, at, level, message FROM run_logs
                 WHERE seq < ?1 ORDER BY seq DESC LIMIT ?2",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(params![before, fetch_limit], log_entry_from_row)
            .map_err(storage_error)?;
        for row in rows {
            items.push(row.map_err(storage_error)?);
        }
    } else {
        let mut statement = conn
            .prepare(
                "SELECT seq, at, level, message FROM run_logs
                 ORDER BY seq DESC LIMIT ?1",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(params![fetch_limit], log_entry_from_row)
            .map_err(storage_error)?;
        for row in rows {
            items.push(row.map_err(storage_error)?);
        }
    }
    let has_more = items.len() > limit;
    if has_more {
        items.truncate(limit);
    }
    let next_cursor = if has_more {
        items.last().map(|entry| entry.seq.to_string())
    } else {
        None
    };
    items.reverse();
    Ok(LogPage { items, next_cursor })
}

/// Load every log entry in ascending sequence order for export.
pub fn load_all_logs(conn: &Connection) -> Result<Vec<LogEntry>, CrawlError> {
    let mut statement = conn
        .prepare("SELECT seq, at, level, message FROM run_logs ORDER BY seq ASC")
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], log_entry_from_row)
        .map_err(storage_error)?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(row.map_err(storage_error)?);
    }
    Ok(entries)
}

fn log_entry_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LogEntry> {
    let seq: i64 = row.get(0)?;
    let at: String = row.get(1)?;
    let level: String = row.get(2)?;
    let message: String = row.get(3)?;
    let level = LogLevel::parse(&level).unwrap_or(LogLevel::Info);
    Ok(LogEntry {
        seq: seq.max(0) as u64,
        at,
        level,
        message,
    })
}

/// Persist one run event by sequence number.
pub fn record_event(
    conn: &Connection,
    seq: u64,
    at: &str,
    kind: &str,
    payload: &str,
) -> Result<(), CrawlError> {
    conn.execute(
        "INSERT INTO run_events (seq, at, kind, payload) VALUES (?1, ?2, ?3, ?4)",
        params![seq as i64, at, kind, payload],
    )
    .map_err(storage_error)?;
    Ok(())
}

/// Highest persisted run event sequence number, or 0 when none exist.
pub fn max_event_seq(conn: &Connection) -> Result<u64, CrawlError> {
    let seq: i64 = conn
        .query_row("SELECT COALESCE(MAX(seq), 0) FROM run_events", [], |row| {
            row.get(0)
        })
        .map_err(storage_error)?;
    Ok(seq.max(0) as u64)
}

/// Update the run lifecycle state and associated timestamps.
pub fn set_run_state(
    conn: &Connection,
    state: RunState,
    pause_reason: Option<PauseReason>,
    error_summary: Option<&str>,
    at: &str,
) -> Result<(), CrawlError> {
    let changed = conn
        .execute(
            "UPDATE run
             SET state = ?1,
                 pause_reason = ?2,
                 error_summary = ?3,
                 updated_at = ?4,
                 started_at = CASE
                     WHEN ?1 = 'running' AND started_at IS NULL THEN ?4
                     ELSE started_at
                 END,
                 finished_at = CASE
                     WHEN ?1 IN ('cancelled', 'completed', 'completed_with_errors', 'failed') THEN ?4
                     ELSE finished_at
                 END
             WHERE id = 1",
            params![
                state.as_str(),
                pause_reason.map(PauseReason::as_str),
                error_summary,
                at,
            ],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        return Err(CrawlError::NotFound {
            message: "run row is missing from run.db".to_owned(),
        });
    }
    Ok(())
}

/// Update the manifest export generation counter.
pub fn set_export_generation(conn: &Connection, generation: u64) -> Result<(), CrawlError> {
    conn.execute(
        "UPDATE run SET export_generation = ?1, updated_at = updated_at WHERE id = 1",
        params![generation as i64],
    )
    .map_err(storage_error)?;
    Ok(())
}

/// Count committed raw and mirror artifacts.
pub fn committed_artifact_counts(conn: &Connection) -> Result<(u64, u64), CrawlError> {
    let saved: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM artifacts WHERE state = 'committed' AND kind = 'raw'",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    let mirrored: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM artifacts
             WHERE state = 'committed' AND kind IN ('mirror', 'asset')",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    Ok((saved.max(0) as u64, mirrored.max(0) as u64))
}

/// Number of URLs skipped with reason `blocked_challenge`.
pub fn count_blocked_challenges(conn: &Connection) -> Result<u64, CrawlError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM urls WHERE state = 'skipped' AND skip_reason = 'blocked_challenge'",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    Ok(count.max(0) as u64)
}

pub(crate) fn storage_error(error: rusqlite::Error) -> CrawlError {
    CrawlError::Storage {
        path: None,
        message: error.to_string(),
    }
}

fn corrupt(message: impl Into<String>) -> CrawlError {
    CrawlError::Storage {
        path: None,
        message: message.into(),
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push(char::from(HEX[(byte >> 4) as usize]));
        output.push(char::from(HEX[(byte & 0x0f) as usize]));
    }
    output
}
