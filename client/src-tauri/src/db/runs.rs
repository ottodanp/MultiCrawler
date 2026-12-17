use multicrawler_crawler::{
    PauseReason, PendingVerification, RunConfigSnapshot, RunProgress, RunSnapshot, RunState,
    VerificationOutcome,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::db::settings::write_global_concurrency;
use crate::db::storage_error;
use crate::error::CmdError;

const TERMINAL_STATES_SQL: &str = "('cancelled', 'completed', 'completed_with_errors', 'failed')";

/// Parameters for creating a batch and its first queued run row.
#[derive(Debug, Clone)]
pub struct NewRunRecord {
    pub run_id: String,
    pub batch_id: String,
    pub site_id: String,
    pub site_name: String,
    pub root_url: String,
    pub registrable_domain: String,
    pub output_dir: String,
    pub config: RunConfigSnapshot,
    pub created_at: String,
    pub batch_global_concurrency: u32,
    pub update_global_concurrency: Option<u32>,
}

/// Parameters for creating a batch and its queued run rows atomically.
#[derive(Debug, Clone)]
pub struct NewBatchRecord {
    pub batch_id: String,
    pub created_at: String,
    pub global_concurrency: u32,
    pub update_global_concurrency: Option<u32>,
    pub runs: Vec<NewRunRecord>,
}

/// Persisted batch row with its member runs in launch order.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredBatch {
    pub batch_id: String,
    pub created_at: String,
    pub global_concurrency: u32,
    pub runs: Vec<StoredRun>,
}

/// Batch member counts shared by `get_batch` and `batch_progress` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatchCounts {
    pub total_runs: u64,
    pub active_runs: u64,
    pub queued_runs: u64,
    pub completed_runs: u64,
    pub failed_runs: u64,
}

/// Query parameters for `list_runs`.
#[derive(Debug, Clone, Default)]
pub struct RunListQuery {
    pub state: Option<RunState>,
    pub host: Option<String>,
    pub cursor: Option<(String, String)>,
    pub limit: usize,
}

/// Persisted app-DB row for one run, including its immutable config snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredRun {
    pub run_id: String,
    pub batch_id: String,
    pub site_id: String,
    pub site_name: String,
    pub root_url: String,
    pub registrable_domain: String,
    pub output_dir: String,
    pub state: RunState,
    pub pause_reason: Option<PauseReason>,
    pub error_summary: Option<String>,
    pub progress: RunProgress,
    pub pending_verification: Option<PendingVerification>,
    pub config: RunConfigSnapshot,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub last_event_seq: u64,
}

const RUN_COLUMNS: &str = "run_id, batch_id, site_id, site_name, root_url, registrable_domain, \
    output_dir, state, pause_reason, error_summary, queued, in_flight, done, failed, skipped, \
    excluded, pages_per_second, active_hosts, pending_verification_json, config_json, created_at, \
    started_at, finished_at, last_event_seq";

const RUN_COLUMNS_ALIASED: &str = "r.run_id, r.batch_id, r.site_id, r.site_name, r.root_url, \
    r.registrable_domain, r.output_dir, r.state, r.pause_reason, r.error_summary, r.queued, \
    r.in_flight, r.done, r.failed, r.skipped, r.excluded, r.pages_per_second, r.active_hosts, \
    r.pending_verification_json, r.config_json, r.created_at, r.started_at, r.finished_at, \
    r.last_event_seq";

fn storage_count(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn count_from_row(row: &Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(index)?;
    Ok(u64::try_from(value.max(0)).unwrap_or(0))
}

fn invalid_text_data(index: usize, message: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            message.into(),
        )),
    )
}

fn run_from_row(row: &Row<'_>) -> rusqlite::Result<StoredRun> {
    let run_id: String = row.get(0)?;
    let batch_id: String = row.get(1)?;
    let site_id: String = row.get(2)?;
    let site_name: String = row.get(3)?;
    let root_url: String = row.get(4)?;
    let registrable_domain: String = row.get(5)?;
    let output_dir: String = row.get(6)?;
    let state_raw: String = row.get(7)?;
    let pause_reason_raw: Option<String> = row.get(8)?;
    let error_summary: Option<String> = row.get(9)?;
    // Live telemetry counters are not persisted in the app-DB schema; inactive
    // and historical rows report 0 per contract while active overlays use the
    // crawler snapshot directly.
    let progress = RunProgress {
        queued: count_from_row(row, 10)?,
        in_flight: count_from_row(row, 11)?,
        done: count_from_row(row, 12)?,
        failed: count_from_row(row, 13)?,
        skipped: count_from_row(row, 14)?,
        excluded: count_from_row(row, 15)?,
        pages_per_second: row.get(16)?,
        active_hosts: count_from_row(row, 17)?,
        in_flight_requests: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
    };
    let pending_raw: Option<String> = row.get(18)?;
    let config_json: String = row.get(19)?;
    let created_at: String = row.get(20)?;
    let started_at: Option<String> = row.get(21)?;
    let finished_at: Option<String> = row.get(22)?;
    let last_event_seq: i64 = row.get(23)?;

    let state = RunState::parse(&state_raw)
        .ok_or_else(|| invalid_text_data(7, format!("invalid stored run state: {state_raw}")))?;
    let pause_reason =
        match pause_reason_raw {
            Some(raw) => Some(PauseReason::parse(&raw).ok_or_else(|| {
                invalid_text_data(8, format!("invalid stored pause reason: {raw}"))
            })?),
            None => None,
        };
    let pending_verification = match pending_raw {
        Some(raw) => Some(
            serde_json::from_str::<PendingVerification>(&raw).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    18,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
        ),
        None => None,
    };
    let config: RunConfigSnapshot = serde_json::from_str(&config_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(19, rusqlite::types::Type::Text, Box::new(error))
    })?;

    Ok(StoredRun {
        run_id,
        batch_id,
        site_id,
        site_name,
        root_url,
        registrable_domain,
        output_dir,
        state,
        pause_reason,
        error_summary,
        progress,
        pending_verification,
        config,
        created_at,
        started_at,
        finished_at,
        last_event_seq: u64::try_from(last_event_seq.max(0)).unwrap_or(0),
    })
}

pub(crate) fn insert_batch_with_runs(
    conn: &mut Connection,
    record: &NewBatchRecord,
) -> Result<(), CmdError> {
    let mut serialized_configs = Vec::with_capacity(record.runs.len());
    for run in &record.runs {
        serialized_configs.push(
            serde_json::to_string(&run.config).map_err(|error| {
                storage_error(format!("failed to serialize run config: {error}"))
            })?,
        );
    }
    let transaction = conn.transaction().map_err(storage_error)?;
    if let Some(limit) = record.update_global_concurrency {
        write_global_concurrency(&transaction, limit)?;
    }
    transaction
        .execute(
            "INSERT INTO batches (batch_id, created_at, global_concurrency) VALUES (?1, ?2, ?3)",
            params![
                record.batch_id,
                record.created_at,
                record.global_concurrency
            ],
        )
        .map_err(storage_error)?;
    for (ordinal, (run, config_json)) in record.runs.iter().zip(serialized_configs).enumerate() {
        transaction
            .execute(
                "INSERT INTO runs (
                     run_id, batch_id, site_id, site_name, root_url, registrable_domain, output_dir,
                     state, config_json, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'queued', ?8, ?9)",
                params![
                    run.run_id,
                    run.batch_id,
                    run.site_id,
                    run.site_name,
                    run.root_url,
                    run.registrable_domain,
                    run.output_dir,
                    config_json,
                    run.created_at,
                ],
            )
            .map_err(storage_error)?;
        transaction
            .execute(
                "INSERT INTO batch_runs (batch_id, run_id, ordinal) VALUES (?1, ?2, ?3)",
                params![record.batch_id, run.run_id, ordinal as i64],
            )
            .map_err(storage_error)?;
    }
    transaction.commit().map_err(storage_error)?;
    Ok(())
}

pub(crate) fn rollback_started_batch(
    conn: &mut Connection,
    batch_id: &str,
    restore_global_concurrency: Option<u32>,
) -> Result<(), CmdError> {
    let transaction = conn.transaction().map_err(storage_error)?;
    transaction
        .execute(
            "DELETE FROM batch_runs WHERE batch_id = ?1",
            params![batch_id],
        )
        .map_err(storage_error)?;
    transaction
        .execute("DELETE FROM runs WHERE batch_id = ?1", params![batch_id])
        .map_err(storage_error)?;
    transaction
        .execute("DELETE FROM batches WHERE batch_id = ?1", params![batch_id])
        .map_err(storage_error)?;
    if let Some(limit) = restore_global_concurrency {
        write_global_concurrency(&transaction, limit)?;
    }
    transaction.commit().map_err(storage_error)?;
    Ok(())
}

pub(crate) fn get_batch(
    conn: &Connection,
    batch_id: &str,
) -> Result<Option<StoredBatch>, CmdError> {
    let batch_row: Option<(String, i64)> = conn
        .query_row(
            "SELECT created_at, global_concurrency FROM batches WHERE batch_id = ?1",
            params![batch_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(storage_error)?;
    let Some((created_at, global_concurrency)) = batch_row else {
        return Ok(None);
    };
    let mut statement = conn
        .prepare(&format!(
            "SELECT {RUN_COLUMNS_ALIASED}
             FROM batch_runs br
             JOIN runs r ON r.run_id = br.run_id
             WHERE br.batch_id = ?1
             ORDER BY br.ordinal ASC, r.run_id ASC"
        ))
        .map_err(storage_error)?;
    let rows = statement
        .query_map(params![batch_id], run_from_row)
        .map_err(storage_error)?;
    let mut runs = Vec::new();
    for row in rows {
        runs.push(row.map_err(storage_error)?);
    }
    Ok(Some(StoredBatch {
        batch_id: batch_id.to_owned(),
        created_at,
        global_concurrency: u32::try_from(global_concurrency.max(0)).unwrap_or(0),
        runs,
    }))
}

pub(crate) fn batch_counts(
    conn: &Connection,
    batch_id: &str,
) -> Result<Option<BatchCounts>, CmdError> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM batches WHERE batch_id = ?1)",
            params![batch_id],
            |row| row.get::<_, i64>(0),
        )
        .map(|value| value != 0)
        .map_err(storage_error)?;
    if !exists {
        return Ok(None);
    }
    conn.query_row(
        "SELECT
             COUNT(*),
             COALESCE(SUM(CASE WHEN state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed')
                                AND state <> 'queued' THEN 1 ELSE 0 END), 0),
             COALESCE(SUM(CASE WHEN state = 'queued' THEN 1 ELSE 0 END), 0),
             COALESCE(SUM(CASE WHEN state IN ('completed', 'completed_with_errors') THEN 1 ELSE 0 END), 0),
             COALESCE(SUM(CASE WHEN state IN ('failed', 'cancelled') THEN 1 ELSE 0 END), 0)
         FROM runs WHERE batch_id = ?1",
        params![batch_id],
        |row| {
            Ok(BatchCounts {
                total_runs: u64::try_from(row.get::<_, i64>(0)?.max(0)).unwrap_or(0),
                active_runs: u64::try_from(row.get::<_, i64>(1)?.max(0)).unwrap_or(0),
                queued_runs: u64::try_from(row.get::<_, i64>(2)?.max(0)).unwrap_or(0),
                completed_runs: u64::try_from(row.get::<_, i64>(3)?.max(0)).unwrap_or(0),
                failed_runs: u64::try_from(row.get::<_, i64>(4)?.max(0)).unwrap_or(0),
            })
        },
    )
    .map(Some)
    .map_err(storage_error)
}

pub(crate) fn run_batch_id(conn: &Connection, run_id: &str) -> Result<Option<String>, CmdError> {
    conn.query_row(
        "SELECT batch_id FROM runs WHERE run_id = ?1",
        params![run_id],
        |row| row.get(0),
    )
    .optional()
    .map_err(storage_error)
}

pub(crate) fn list_non_terminal_runs(conn: &Connection) -> Result<Vec<StoredRun>, CmdError> {
    let mut statement = conn
        .prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM runs
             WHERE state NOT IN {TERMINAL_STATES_SQL}
             ORDER BY created_at ASC, run_id ASC"
        ))
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], run_from_row)
        .map_err(storage_error)?;
    let mut runs = Vec::new();
    for row in rows {
        runs.push(row.map_err(storage_error)?);
    }
    Ok(runs)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_run(
    conn: &Connection,
    run_id: &str,
    state: RunState,
    pause_reason: Option<PauseReason>,
    error_summary: Option<&str>,
    progress: &RunProgress,
    pending_verification: Option<&PendingVerification>,
    at: &str,
    mark_started: bool,
    mark_finished: bool,
) -> Result<(), CmdError> {
    let pending_json = match pending_verification {
        Some(pending) => Some(serde_json::to_string(pending).map_err(|error| {
            storage_error(format!("failed to serialize pending verification: {error}"))
        })?),
        None => None,
    };
    conn.execute(
        "UPDATE runs SET
             state = ?2,
             pause_reason = ?3,
             error_summary = ?4,
             queued = ?5, in_flight = ?6, done = ?7, failed = ?8, skipped = ?9,
             excluded = ?10, pages_per_second = ?11, active_hosts = ?12,
             pending_verification_json = ?13,
             started_at = CASE WHEN ?14 AND started_at IS NULL AND ?2 <> 'queued'
                               THEN ?15 ELSE started_at END,
             finished_at = CASE WHEN ?16 THEN COALESCE(finished_at, ?15) ELSE finished_at END
         WHERE run_id = ?1
           AND state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed')",
        params![
            run_id,
            state.as_str(),
            pause_reason.map(PauseReason::as_str),
            error_summary,
            storage_count(progress.queued),
            storage_count(progress.in_flight),
            storage_count(progress.done),
            storage_count(progress.failed),
            storage_count(progress.skipped),
            storage_count(progress.excluded),
            progress.pages_per_second,
            storage_count(progress.active_hosts),
            pending_json,
            i64::from(mark_started),
            at,
            i64::from(mark_finished),
        ],
    )
    .map_err(storage_error)?;
    Ok(())
}

/// Transition a paused/interrupted row to running.
///
/// `reset_event_seq` is the documented exception to the monotonic direct
/// transition fence: a fresh crawler store restarts event `seq` at 1, so the
/// app-DB fence is reset to 0 in the same atomic update.
pub(crate) fn mark_run_resumed(
    conn: &Connection,
    run_id: &str,
    at: &str,
    reset_event_seq: bool,
) -> Result<bool, CmdError> {
    let changed = conn
        .execute(
            "UPDATE runs SET
                 state = 'running',
                 pause_reason = NULL,
                 error_summary = NULL,
                 last_event_seq = CASE WHEN ?3 THEN 0 ELSE last_event_seq END,
                 started_at = COALESCE(started_at, ?2),
                 finished_at = NULL
             WHERE run_id = ?1
               AND state IN ('paused', 'interrupted')",
            params![run_id, at, i64::from(reset_event_seq)],
        )
        .map_err(storage_error)?;
    Ok(changed > 0)
}

/// Restore a paused/interrupted app-DB row after a failed resume attempt.
///
/// Restores the stored state, snapshot fields, and event fence so a failed
/// fresh-store resume cannot lose its prior fence.
pub(crate) fn restore_run_after_failed_resume(
    conn: &Connection,
    stored: &StoredRun,
) -> Result<(), CmdError> {
    let pending_json = match &stored.pending_verification {
        Some(pending) => Some(serde_json::to_string(pending).map_err(|error| {
            storage_error(format!("failed to serialize pending verification: {error}"))
        })?),
        None => None,
    };
    let progress = &stored.progress;
    conn.execute(
        "UPDATE runs SET
             state = ?2,
             pause_reason = ?3,
             error_summary = ?4,
             queued = ?5, in_flight = ?6, done = ?7, failed = ?8, skipped = ?9,
             excluded = ?10, pages_per_second = ?11, active_hosts = ?12,
             pending_verification_json = ?13,
             started_at = ?14,
             finished_at = ?15,
             last_event_seq = ?16
         WHERE run_id = ?1
           AND state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed')",
        params![
            stored.run_id,
            stored.state.as_str(),
            stored.pause_reason.map(PauseReason::as_str),
            stored.error_summary.as_deref(),
            storage_count(progress.queued),
            storage_count(progress.in_flight),
            storage_count(progress.done),
            storage_count(progress.failed),
            storage_count(progress.skipped),
            storage_count(progress.excluded),
            progress.pages_per_second,
            storage_count(progress.active_hosts),
            pending_json,
            stored.started_at.as_deref(),
            stored.finished_at.as_deref(),
            i64::try_from(stored.last_event_seq).unwrap_or(i64::MAX),
        ],
    )
    .map_err(storage_error)?;
    Ok(())
}

pub(crate) fn list_runs_page(
    conn: &Connection,
    query: &RunListQuery,
) -> Result<Vec<StoredRun>, CmdError> {
    let state_text = query.state.map(RunState::as_str);
    let (cursor_created, cursor_run) = match &query.cursor {
        Some((created, run_id)) => (Some(created.as_str()), Some(run_id.as_str())),
        None => (None, None),
    };
    let fetch_limit = i64::try_from(query.limit.saturating_add(1)).unwrap_or(i64::MAX);
    let mut statement = conn
        .prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM runs
             WHERE (?1 IS NULL OR state = ?1)
               AND (?2 IS NULL OR registrable_domain = ?2)
               AND (?3 IS NULL OR created_at < ?3 OR (created_at = ?3 AND run_id < ?4))
             ORDER BY created_at DESC, run_id DESC
             LIMIT ?5"
        ))
        .map_err(storage_error)?;
    let rows = statement
        .query_map(
            params![
                state_text,
                query.host.as_deref(),
                cursor_created,
                cursor_run,
                fetch_limit
            ],
            run_from_row,
        )
        .map_err(storage_error)?;
    let mut runs = Vec::new();
    for row in rows {
        runs.push(row.map_err(storage_error)?);
    }
    Ok(runs)
}

pub(crate) fn insert_run_with_batch(
    conn: &mut Connection,
    record: &NewRunRecord,
) -> Result<(), CmdError> {
    let config_json = serde_json::to_string(&record.config)
        .map_err(|error| storage_error(format!("failed to serialize run config: {error}")))?;
    let transaction = conn.transaction().map_err(storage_error)?;
    if let Some(limit) = record.update_global_concurrency {
        write_global_concurrency(&transaction, limit)?;
    }
    transaction
        .execute(
            "INSERT INTO batches (batch_id, created_at, global_concurrency) VALUES (?1, ?2, ?3)",
            params![
                record.batch_id,
                record.created_at,
                record.batch_global_concurrency
            ],
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "INSERT INTO runs (
                 run_id, batch_id, site_id, site_name, root_url, registrable_domain, output_dir,
                 state, config_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'queued', ?8, ?9)",
            params![
                record.run_id,
                record.batch_id,
                record.site_id,
                record.site_name,
                record.root_url,
                record.registrable_domain,
                record.output_dir,
                config_json,
                record.created_at
            ],
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "INSERT INTO batch_runs (batch_id, run_id, ordinal) VALUES (?1, ?2, 0)",
            params![record.batch_id, record.run_id],
        )
        .map_err(storage_error)?;
    transaction.commit().map_err(storage_error)?;
    Ok(())
}

pub(crate) fn get_run(conn: &Connection, run_id: &str) -> Result<Option<StoredRun>, CmdError> {
    conn.query_row(
        &format!("SELECT {RUN_COLUMNS} FROM runs WHERE run_id = ?1"),
        params![run_id],
        run_from_row,
    )
    .optional()
    .map_err(storage_error)
}

pub(crate) fn non_terminal_run_ids_for_domain(
    conn: &Connection,
    registrable_domain: &str,
) -> Result<Vec<String>, CmdError> {
    let mut statement = conn
        .prepare(&format!(
            "SELECT run_id FROM runs
             WHERE registrable_domain = ?1 AND state NOT IN {TERMINAL_STATES_SQL}
             ORDER BY created_at ASC, run_id ASC"
        ))
        .map_err(storage_error)?;
    let rows = statement
        .query_map(params![registrable_domain], |row| row.get::<_, String>(0))
        .map_err(storage_error)?;
    let mut run_ids = Vec::new();
    for row in rows {
        run_ids.push(row.map_err(storage_error)?);
    }
    Ok(run_ids)
}

pub(crate) fn has_non_terminal_run_for_site(
    conn: &Connection,
    site_id: &str,
) -> Result<bool, CmdError> {
    conn.query_row(
        &format!(
            "SELECT EXISTS(
                 SELECT 1 FROM runs
                 WHERE site_id = ?1 AND state NOT IN {TERMINAL_STATES_SQL}
             )"
        ),
        params![site_id],
        |row| row.get::<_, i64>(0),
    )
    .map(|value| value != 0)
    .map_err(storage_error)
}

fn current_event_fence(
    conn: &Connection,
    run_id: &str,
) -> Result<Option<(RunState, Option<PauseReason>, u64)>, CmdError> {
    let row: Option<(String, Option<String>, i64)> = conn
        .query_row(
            "SELECT state, pause_reason, last_event_seq FROM runs WHERE run_id = ?1",
            params![run_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(storage_error)?;
    let Some((state_raw, pause_raw, last_seq)) = row else {
        return Ok(None);
    };
    let state = RunState::parse(&state_raw).ok_or_else(|| {
        storage_error(format!(
            "invalid stored run state for {run_id}: {state_raw}"
        ))
    })?;
    let pause_reason = match pause_raw {
        Some(raw) => Some(PauseReason::parse(&raw).ok_or_else(|| {
            storage_error(format!("invalid stored pause reason for {run_id}: {raw}"))
        })?),
        None => None,
    };
    Ok(Some((
        state,
        pause_reason,
        u64::try_from(last_seq.max(0)).unwrap_or(0),
    )))
}

pub(crate) fn update_run_state_from_event(
    conn: &Connection,
    run_id: &str,
    seq: u64,
    state: RunState,
    pause_reason: Option<PauseReason>,
    error_summary: Option<&str>,
    at: &str,
) -> Result<bool, CmdError> {
    let Some((current_state, current_pause_reason, last_seq)) = current_event_fence(conn, run_id)?
    else {
        return Ok(false);
    };
    if current_state.is_terminal() || seq <= last_seq {
        return Ok(false);
    }
    let effective_pause_reason = if state == RunState::Paused {
        match pause_reason {
            Some(PauseReason::StorageError) => Some(PauseReason::StorageError),
            Some(_) | None => {
                if current_state == RunState::Paused && current_pause_reason.is_some() {
                    current_pause_reason
                } else {
                    pause_reason
                }
            }
        }
    } else {
        None
    };
    let seq = i64::try_from(seq).unwrap_or(i64::MAX);
    let changed = conn
        .execute(
            "UPDATE runs SET
                 state = ?2,
                 pause_reason = ?3,
                 error_summary = ?4,
                 last_event_seq = ?5,
                 pending_verification_json = CASE
                     WHEN ?2 IN ('cancelled', 'completed', 'completed_with_errors', 'failed')
                     THEN NULL ELSE pending_verification_json END,
                 started_at = CASE WHEN ?2 = 'running' AND started_at IS NULL THEN ?6 ELSE started_at END,
                 finished_at = CASE WHEN ?2 IN ('cancelled', 'completed', 'completed_with_errors', 'failed')
                                    THEN COALESCE(finished_at, ?6) ELSE finished_at END
             WHERE run_id = ?1
               AND ?5 > last_event_seq
               AND state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed')",
            params![
                run_id,
                state.as_str(),
                effective_pause_reason.map(PauseReason::as_str),
                error_summary,
                seq,
                at
            ],
        )
        .map_err(storage_error)?;
    Ok(changed > 0)
}

pub(crate) fn update_run_progress(
    conn: &Connection,
    run_id: &str,
    seq: u64,
    progress: &RunProgress,
) -> Result<bool, CmdError> {
    let seq = i64::try_from(seq).unwrap_or(i64::MAX);
    let changed = conn
        .execute(
            "UPDATE runs SET
                 queued = ?2, in_flight = ?3, done = ?4, failed = ?5, skipped = ?6,
                 excluded = ?7, pages_per_second = ?8, active_hosts = ?9,
                 last_event_seq = ?10
             WHERE run_id = ?1
               AND ?10 > last_event_seq
               AND state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed')
               AND state NOT IN ('paused', 'interrupted')",
            params![
                run_id,
                storage_count(progress.queued),
                storage_count(progress.in_flight),
                storage_count(progress.done),
                storage_count(progress.failed),
                storage_count(progress.skipped),
                storage_count(progress.excluded),
                progress.pages_per_second,
                storage_count(progress.active_hosts),
                seq,
            ],
        )
        .map_err(storage_error)?;
    Ok(changed > 0)
}

pub(crate) fn update_run_verification_required(
    conn: &Connection,
    run_id: &str,
    seq: u64,
    pending: &PendingVerification,
) -> Result<bool, CmdError> {
    let pending_json = serde_json::to_string(pending).map_err(|error| {
        storage_error(format!("failed to serialize pending verification: {error}"))
    })?;
    let seq = i64::try_from(seq).unwrap_or(i64::MAX);
    let changed = conn
        .execute(
            "UPDATE runs SET
                 state = 'awaiting_verification',
                 pause_reason = NULL,
                 finished_at = NULL,
                 pending_verification_json = ?2,
                 last_event_seq = ?3
             WHERE run_id = ?1
               AND ?3 > last_event_seq
               AND state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed')",
            params![run_id, pending_json, seq],
        )
        .map_err(storage_error)?;
    Ok(changed > 0)
}

pub(crate) fn update_run_verification_resolved(
    conn: &Connection,
    run_id: &str,
    seq: u64,
    host: &str,
    outcome: VerificationOutcome,
) -> Result<bool, CmdError> {
    // A run has at most one pending verification record. Non-failed
    // resolutions only clear that record when the event host matches it;
    // failed resolutions keep the record (and attempt) untouched while still
    // advancing the event fence.
    let clear_pending = if outcome == VerificationOutcome::Failed {
        false
    } else {
        let current: Option<(String, Option<String>, i64)> = conn
            .query_row(
                "SELECT state, pending_verification_json, last_event_seq
                 FROM runs WHERE run_id = ?1",
                params![run_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(storage_error)?;
        let Some((state_raw, pending_raw, last_seq)) = current else {
            return Ok(false);
        };
        let state = RunState::parse(&state_raw).ok_or_else(|| {
            storage_error(format!(
                "invalid stored run state for {run_id}: {state_raw}"
            ))
        })?;
        let last_seq = u64::try_from(last_seq.max(0)).unwrap_or(0);
        if seq <= last_seq {
            return Ok(false);
        }
        if state.is_terminal() {
            true
        } else {
            match pending_raw {
                None => true,
                Some(raw) => match serde_json::from_str::<PendingVerification>(&raw) {
                    Ok(pending) => {
                        normalized_pending_host(&pending.host) == normalized_pending_host(host)
                    }
                    Err(_) => false,
                },
            }
        }
    };
    let clear_pending = i64::from(clear_pending);
    let seq = i64::try_from(seq).unwrap_or(i64::MAX);
    let changed = conn
        .execute(
            "UPDATE runs SET
                 pending_verification_json = CASE
                     WHEN ?2 = 1 THEN NULL ELSE pending_verification_json END,
                 last_event_seq = ?3
             WHERE run_id = ?1
               AND ?3 > last_event_seq
               AND (?2 = 1
                    OR state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed'))",
            params![run_id, clear_pending, seq],
        )
        .map_err(storage_error)?;
    Ok(changed > 0)
}

fn normalized_pending_host(host: &str) -> String {
    let mut normalized = host.trim().to_ascii_lowercase();
    if let Some(stripped) = normalized.strip_suffix('.') {
        normalized = stripped.to_owned();
    }
    normalized
}

pub(crate) fn clear_pending_verification_for_host(
    conn: &Connection,
    run_id: &str,
    host: &str,
) -> Result<bool, CmdError> {
    let pending_raw: Option<String> = conn
        .query_row(
            "SELECT pending_verification_json FROM runs WHERE run_id = ?1",
            params![run_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(storage_error)?
        .flatten();
    let Some(raw) = pending_raw else {
        return Ok(false);
    };
    let Ok(pending) = serde_json::from_str::<PendingVerification>(&raw) else {
        return Ok(false);
    };
    if normalized_pending_host(&pending.host) != normalized_pending_host(host) {
        return Ok(false);
    }
    let changed = conn
        .execute(
            "UPDATE runs SET pending_verification_json = NULL
             WHERE run_id = ?1
               AND state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed')",
            params![run_id],
        )
        .map_err(storage_error)?;
    Ok(changed > 0)
}

pub(crate) fn finish_run_from_event(
    conn: &Connection,
    run_id: &str,
    seq: u64,
    state: RunState,
    progress: &RunProgress,
    at: &str,
) -> Result<bool, CmdError> {
    let seq = i64::try_from(seq).unwrap_or(i64::MAX);
    let changed = conn
        .execute(
            "UPDATE runs SET
                 state = ?2,
                 pause_reason = NULL,
                 queued = ?3, in_flight = ?4, done = ?5, failed = ?6, skipped = ?7,
                 excluded = ?8, pages_per_second = ?9, active_hosts = ?10,
                 pending_verification_json = NULL,
                 last_event_seq = ?11,
                 finished_at = COALESCE(finished_at, ?12)
             WHERE run_id = ?1
               AND ?11 > last_event_seq
               AND (state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed')
                    OR state = ?2)",
            params![
                run_id,
                state.as_str(),
                storage_count(progress.queued),
                storage_count(progress.in_flight),
                storage_count(progress.done),
                storage_count(progress.failed),
                storage_count(progress.skipped),
                storage_count(progress.excluded),
                progress.pages_per_second,
                storage_count(progress.active_hosts),
                seq,
                at,
            ],
        )
        .map_err(storage_error)?;
    Ok(changed > 0)
}

pub(crate) fn sync_run_snapshot(
    conn: &Connection,
    run_id: &str,
    snapshot: &RunSnapshot,
    at: &str,
) -> Result<(), CmdError> {
    let pending_json = match &snapshot.pending_verification {
        Some(pending) => Some(serde_json::to_string(pending).map_err(|error| {
            storage_error(format!("failed to serialize pending verification: {error}"))
        })?),
        None => None,
    };
    let progress = &snapshot.progress;
    conn.execute(
        "UPDATE runs SET
             state = ?2,
             pause_reason = ?3,
             error_summary = ?4,
             queued = ?5, in_flight = ?6, done = ?7, failed = ?8, skipped = ?9,
             excluded = ?10, pages_per_second = ?11, active_hosts = ?12,
             pending_verification_json = CASE
                 WHEN ?2 IN ('cancelled', 'completed', 'completed_with_errors', 'failed')
                 THEN NULL ELSE ?13 END,
             started_at = CASE WHEN ?2 <> 'queued' AND started_at IS NULL THEN ?14 ELSE started_at END,
             finished_at = CASE WHEN ?2 IN ('cancelled', 'completed', 'completed_with_errors', 'failed')
                                THEN COALESCE(finished_at, ?14) ELSE finished_at END
         WHERE run_id = ?1
           AND (state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed')
                OR state = ?2)",
        params![
            run_id,
            snapshot.state.as_str(),
            snapshot.pause_reason.map(PauseReason::as_str),
            snapshot.error_summary.as_deref(),
            storage_count(progress.queued),
            storage_count(progress.in_flight),
            storage_count(progress.done),
            storage_count(progress.failed),
            storage_count(progress.skipped),
            storage_count(progress.excluded),
            progress.pages_per_second,
            storage_count(progress.active_hosts),
            pending_json,
            at
        ],
    )
    .map_err(storage_error)?;
    Ok(())
}

pub(crate) fn mark_run_failed(
    conn: &Connection,
    run_id: &str,
    error_summary: &str,
    at: &str,
) -> Result<(), CmdError> {
    conn.execute(
        "UPDATE runs SET
             state = 'failed',
             pause_reason = NULL,
             error_summary = ?2,
             pending_verification_json = NULL,
             finished_at = COALESCE(finished_at, ?3)
         WHERE run_id = ?1
           AND state NOT IN ('cancelled', 'completed', 'completed_with_errors', 'failed')",
        params![run_id, error_summary, at],
    )
    .map_err(storage_error)?;
    Ok(())
}

pub(crate) fn rollback_started_run(
    conn: &mut Connection,
    run_id: &str,
    batch_id: &str,
    restore_global_concurrency: Option<u32>,
) -> Result<(), CmdError> {
    let transaction = conn.transaction().map_err(storage_error)?;
    transaction
        .execute(
            "DELETE FROM batch_runs WHERE batch_id = ?1",
            params![batch_id],
        )
        .map_err(storage_error)?;
    transaction
        .execute("DELETE FROM runs WHERE run_id = ?1", params![run_id])
        .map_err(storage_error)?;
    transaction
        .execute("DELETE FROM batches WHERE batch_id = ?1", params![batch_id])
        .map_err(storage_error)?;
    if let Some(limit) = restore_global_concurrency {
        write_global_concurrency(&transaction, limit)?;
    }
    transaction.commit().map_err(storage_error)?;
    Ok(())
}
