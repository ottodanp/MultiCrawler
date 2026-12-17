//! Startup reconciliation of non-terminal app-DB run rows against crawler stores.

use std::fs;
use std::path::Path;

use multicrawler_crawler::{CrawlRunSpec, RunReader, RunState};

use crate::clock::now_timestamp;
use crate::db::{AppDb, StoredRun};
use crate::error::{CmdError, validation_from_crawl};

use super::RunManager;

/// Reconcile every non-terminal run row once during manager construction.
///
/// This reads files and the app DB only: zero crawler tasks start, no network
/// requests occur, and nothing resumes automatically.
pub(super) fn reconcile_startup(db: &AppDb) -> Result<(), CmdError> {
    let rows = db.list_non_terminal_runs_blocking()?;
    for row in rows {
        reconcile_row(db, row);
    }
    Ok(())
}

fn reconcile_row(db: &AppDb, row: StoredRun) {
    let at = now_timestamp();
    let run_dir = Path::new(&row.output_dir);
    let directory_ok = fs::metadata(run_dir)
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false);
    if !directory_ok {
        let message = format!("Run directory is missing or was moved: {}", row.output_dir);
        let paused = row.state == RunState::Paused;
        let state = if paused {
            RunState::Paused
        } else {
            RunState::Interrupted
        };
        let pause_reason = if paused { row.pause_reason } else { None };
        if let Err(error) = db.reconcile_run_blocking(
            &row.run_id,
            state,
            pause_reason,
            Some(&message),
            &row.progress,
            row.pending_verification.as_ref(),
            &at,
            !paused,
            false,
        ) {
            eprintln!(
                "failed to reconcile missing run directory for {}: {error}",
                row.run_id
            );
        }
        return;
    }

    // A run directory whose crawler store was never created stays resumable
    // by initializing a fresh store on resume.
    if !run_dir.join("run.db").is_file() {
        let (state, pause_reason) = if row.state == RunState::Paused {
            (RunState::Paused, row.pause_reason)
        } else {
            (RunState::Interrupted, None)
        };
        if let Err(error) = db.reconcile_run_blocking(
            &row.run_id,
            state,
            pause_reason,
            row.error_summary.as_deref(),
            &row.progress,
            row.pending_verification.as_ref(),
            &at,
            state != RunState::Paused,
            false,
        ) {
            eprintln!(
                "failed to reconcile uninitialized run store for {}: {error}",
                row.run_id
            );
        }
        return;
    }

    let snapshot = match RunReader::open(run_dir).and_then(|reader| reader.snapshot()) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            let message = format!("Run store could not be read: {error}");
            let paused = row.state == RunState::Paused;
            let state = if paused {
                RunState::Paused
            } else {
                RunState::Interrupted
            };
            let pause_reason = if paused { row.pause_reason } else { None };
            if let Err(sync_error) = db.reconcile_run_blocking(
                &row.run_id,
                state,
                pause_reason,
                Some(&message),
                &row.progress,
                row.pending_verification.as_ref(),
                &at,
                !paused,
                false,
            ) {
                eprintln!(
                    "failed to reconcile unreadable run store for {}: {sync_error}",
                    row.run_id
                );
            }
            return;
        }
    };

    let (state, pause_reason, error_summary, mark_started, mark_finished, pending_verification) =
        if snapshot.state.is_terminal() {
            (
                snapshot.state,
                snapshot.pause_reason,
                snapshot.error_summary.clone(),
                true,
                true,
                snapshot.pending_verification.clone(),
            )
        } else if snapshot.state == RunState::Paused || row.state == RunState::Paused {
            let pause_reason = if row.state == RunState::Paused {
                // Preserve a client-recorded reason such as `app_close` that
                // the crawler's reason-less pause cannot carry itself.
                row.pause_reason.or(snapshot.pause_reason)
            } else {
                snapshot.pause_reason
            };
            let error_summary = if row.state == RunState::Paused {
                snapshot
                    .error_summary
                    .clone()
                    .or_else(|| row.error_summary.clone())
            } else {
                snapshot.error_summary.clone()
            };
            let pending_verification = snapshot.pending_verification.clone().or_else(|| {
                if row.state == RunState::Paused {
                    row.pending_verification.clone()
                } else {
                    None
                }
            });
            (
                RunState::Paused,
                pause_reason,
                error_summary,
                true,
                false,
                pending_verification,
            )
        } else {
            (
                RunState::Interrupted,
                None,
                snapshot.error_summary.clone(),
                snapshot.state != RunState::Queued || row.started_at.is_some(),
                false,
                snapshot.pending_verification.clone(),
            )
        };

    if let Err(error) = db.reconcile_run_blocking(
        &row.run_id,
        state,
        pause_reason,
        error_summary.as_deref(),
        &snapshot.progress,
        pending_verification.as_ref(),
        &at,
        mark_started,
        mark_finished,
    ) {
        eprintln!("failed to reconcile run {}: {error}", row.run_id);
    }
}

impl RunManager {
    /// Build a validated crawler spec from the stored run snapshot.
    pub(super) fn spec_from_stored_run(stored: &StoredRun) -> Result<CrawlRunSpec, CmdError> {
        let config = &stored.config;
        let spec = CrawlRunSpec {
            run_id: Some(stored.run_id.clone()),
            site_id: Some(stored.site_id.clone()),
            batch_id: Some(stored.batch_id.clone()),
            root_url: config.root_url.clone(),
            per_site_concurrency: config.per_site_concurrency,
            request_delay_ms: config.request_delay_ms,
            max_depth: config.max_depth,
            max_pages: config.max_pages,
            url_include_patterns: config.url_include_patterns.clone(),
            url_exclude_patterns: config.url_exclude_patterns.clone(),
            respect_robots_txt: config.respect_robots_txt,
            js_mode: config.js_mode,
            save_raw_responses: config.save_raw_responses,
            mirror_site: config.mirror_site,
            browser_fallback_enabled: config.browser_fallback_enabled,
            pattern_sets: config.pattern_sets.clone(),
        };
        spec.validate().map_err(validation_from_crawl)?;
        Ok(spec)
    }
}

/// Return a typed missing-run error when a stored run directory is absent.
pub(super) fn ensure_run_directory(run_dir: &Path) -> Result<(), CmdError> {
    match fs::metadata(run_dir) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        _ => Err(CmdError::not_found(
            Some("run_id"),
            format!(
                "Run directory is missing or was moved: {}",
                run_dir.display()
            ),
        )),
    }
}
