//! Run lifecycle commands: pause, resume, cancel, and clean shutdown.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use multicrawler_crawler::{
    CrawlError, CrawlHandle, CrawlRun, PauseReason, RunSecrets, RunSnapshot, RunState,
};
use tokio::task::JoinSet;

use crate::clock::now_timestamp;
use crate::db::StoredRun;
use crate::error::CmdError;

use super::run_handle::RunSummary;
use super::{RunManager, spawn_run_monitor};

/// Bounded grace period for clean-shutdown pause requests.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
/// Additional bounded time to persist snapshots returned by pause requests.
pub const SHUTDOWN_CHECKPOINT_GRACE: Duration = Duration::from_millis(500);

async fn cancel_unregistered_handle(handle: CrawlHandle) {
    match tokio::time::timeout(SHUTDOWN_GRACE, handle.cancel()).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => {
            eprintln!("failed to cancel unregistered run handle during cleanup: {error}");
        }
        Err(_) => {
            eprintln!("timed out cancelling unregistered run handle during cleanup");
        }
    }
}

impl RunManager {
    /// Pause an active run through its crawler handle and persist `paused`.
    pub async fn pause_run(&self, run_id: &str) -> Result<RunSummary, CmdError> {
        let _lifecycle_guard = self.inner.start_lock.lock().await;
        let stored = self.stored_run_or_not_found(run_id).await?;
        let run_id = stored.run_id.trim();
        if stored.state.is_terminal() {
            return Err(terminal_state_error(stored.state, "pause"));
        }
        let Some(handle) = self.active_handle(run_id) else {
            return Err(no_active_handle_error("pause", stored.state));
        };
        let current = handle
            .snapshot()
            .await
            .map_err(|error| CmdError::from(error).with_field("run_id"))?;
        if current.state.is_terminal() {
            let state = current.state;
            let at = now_timestamp();
            self.inner
                .db
                .sync_run_snapshot(run_id, current, &at)
                .await?;
            self.remove_active(run_id);
            self.notify_batch_progress(run_id);
            return Err(terminal_state_error(state, "pause"));
        }
        if current.state == RunState::Paused {
            return Err(CmdError {
                code: "invalid_state_transition".to_owned(),
                message: "cannot pause a run that is already paused".to_owned(),
                field: Some("run_id".to_owned()),
            });
        }
        let mut snapshot = handle
            .pause()
            .await
            .map_err(|error| CmdError::from(error).with_field("run_id"))?;
        if snapshot.state == RunState::Paused && snapshot.pause_reason.is_none() {
            snapshot.pause_reason = Some(PauseReason::User);
        }
        let at = now_timestamp();
        if let Err(error) = self.inner.db.sync_run_snapshot(run_id, snapshot, &at).await {
            // Do not leave a paused supervisor tracked as active when the
            // app DB could not record the pause; close it within a bound.
            self.remove_active(run_id);
            cancel_unregistered_handle(handle).await;
            return Err(error);
        }
        self.remove_active(run_id);
        self.notify_batch_progress(run_id);
        self.get_run(run_id).await
    }

    /// Resume a paused or interrupted run from durable state.
    pub async fn resume_run(&self, run_id: &str) -> Result<RunSummary, CmdError> {
        let _lifecycle_guard = self.inner.start_lock.lock().await;
        let stored = self.stored_run_or_not_found(run_id).await?;
        let run_id_owned = stored.run_id.clone();
        let run_id = run_id_owned.as_str();
        if stored.state.is_terminal() {
            return Err(terminal_state_error(stored.state, "resume"));
        }
        if !matches!(stored.state, RunState::Paused | RunState::Interrupted) {
            return Err(CmdError {
                code: "invalid_state_transition".to_owned(),
                message: format!(
                    "cannot resume a run while the stored state is {}",
                    stored.state.as_str()
                ),
                field: Some("run_id".to_owned()),
            });
        }
        if let Some(handle) = self.active_handle(run_id) {
            let snapshot = handle
                .snapshot()
                .await
                .map_err(|error| CmdError::from(error).with_field("run_id"))?;
            if snapshot.state.is_terminal() {
                let state = snapshot.state;
                let at = now_timestamp();
                self.inner
                    .db
                    .sync_run_snapshot(run_id, snapshot, &at)
                    .await?;
                self.remove_active(run_id);
                self.notify_batch_progress(run_id);
                return Err(terminal_state_error(state, "resume"));
            }
            return Err(CmdError {
                code: "invalid_state_transition".to_owned(),
                message: "cannot resume a run that already has an active handle".to_owned(),
                field: Some("run_id".to_owned()),
            });
        }

        let run_dir = PathBuf::from(&stored.output_dir);
        super::recovery::ensure_run_directory(&run_dir)?;
        let spec = Self::spec_from_stored_run(&stored)?;
        let secret = self.inner.secrets.read_cookie_header(&stored.site_id)?;
        let secrets = RunSecrets {
            imported_cookie_header: secret,
        };

        // Mark the run running before starting the supervisor so early resumed
        // events pass the seq fence instead of being dropped against a stale
        // paused/interrupted row. Roll back to the stored state on failure.
        let at = now_timestamp();
        let has_run_db = run_dir.join("run.db").is_file();
        let marked = if has_run_db {
            self.inner.db.mark_run_resumed(run_id, &at).await?
        } else {
            // Fresh crawler store restarts event seq at 1; reset the app-DB
            // fence so the restarted events pass the seq fence.
            self.inner.db.mark_run_resumed_fresh(run_id, &at).await?
        };
        if !marked {
            return Err(CmdError {
                code: "invalid_state_transition".to_owned(),
                message: "run state changed before resume could start".to_owned(),
                field: Some("run_id".to_owned()),
            });
        }
        self.notify_batch_progress(run_id);

        let handle_result = if has_run_db {
            CrawlRun::resume(
                &run_dir,
                spec,
                secrets,
                self.inner.gate.clone(),
                self.inner.event_tx.clone(),
            )
            .await
        } else {
            // A run directory whose store was never created is resumed by
            // initializing a fresh store.
            CrawlRun::start(
                &run_dir,
                spec,
                secrets,
                self.inner.gate.clone(),
                self.inner.event_tx.clone(),
            )
            .await
        };
        let handle = match handle_result {
            Ok(handle) => handle,
            Err(error) => {
                if let Err(restore_error) =
                    self.inner.db.restore_run_after_failed_resume(stored).await
                {
                    eprintln!(
                        "failed to restore run {run_id} after resume failure: {restore_error}"
                    );
                }
                self.notify_batch_progress(run_id);
                return Err(CmdError::from(error).with_field("run_id"));
            }
        };

        let generation = self.next_generation();
        {
            let mut active = self
                .inner
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.insert(
                run_id.to_owned(),
                super::ActiveRun {
                    handle: handle.clone(),
                    generation,
                },
            );
        }
        spawn_run_monitor(
            self.inner.db.clone(),
            self.inner.active.clone(),
            self.inner.batch_progress_tx.clone(),
            run_id.to_owned(),
            handle.clone(),
            generation,
        );
        match self.get_run(run_id).await {
            Ok(summary) => Ok(summary),
            Err(error) => {
                self.remove_active(run_id);
                cancel_unregistered_handle(handle).await;
                if let Err(restore_error) =
                    self.inner.db.restore_run_after_failed_resume(stored).await
                {
                    eprintln!(
                        "failed to restore run {run_id} after post-resume failure: {restore_error}"
                    );
                }
                self.notify_batch_progress(run_id);
                Err(error)
            }
        }
    }

    async fn finalize_app_db_cancel(
        &self,
        stored: &StoredRun,
        error_summary: Option<String>,
        at: &str,
    ) -> Result<(), CmdError> {
        let snapshot = RunSnapshot {
            state: RunState::Cancelled,
            pause_reason: None,
            error_summary,
            progress: stored.progress.clone(),
            pending_verification: None,
        };
        self.inner
            .db
            .sync_run_snapshot(&stored.run_id, snapshot, at)
            .await?;
        self.notify_batch_progress(&stored.run_id);
        Ok(())
    }

    /// Cancel a run, finalize partial outputs as cancelled, and reject resume later.
    pub async fn cancel_run(&self, run_id: &str) -> Result<RunSummary, CmdError> {
        let _lifecycle_guard = self.inner.start_lock.lock().await;
        let stored = self.stored_run_or_not_found(run_id).await?;
        let run_id = stored.run_id.trim();
        if stored.state.is_terminal() {
            return Err(terminal_state_error(stored.state, "cancel"));
        }
        if let Some(handle) = self.active_handle(run_id) {
            let snapshot = handle
                .cancel()
                .await
                .map_err(|error| CmdError::from(error).with_field("run_id"))?;
            let at = now_timestamp();
            self.inner
                .db
                .sync_run_snapshot(run_id, snapshot, &at)
                .await?;
            self.remove_active(run_id);
            self.notify_batch_progress(run_id);
            return self.get_run(run_id).await;
        }

        let at = now_timestamp();
        if stored.state == RunState::Queued {
            self.finalize_app_db_cancel(&stored, stored.error_summary.clone(), &at)
                .await?;
            return self.get_run(run_id).await;
        }

        let run_dir = PathBuf::from(&stored.output_dir);
        if !run_dir.is_dir() {
            let message = format!(
                "Run directory is missing or was moved; cancelled without finalizing crawler outputs: {}",
                stored.output_dir
            );
            self.finalize_app_db_cancel(&stored, Some(message), &at)
                .await?;
            return self.get_run(run_id).await;
        }
        if !run_dir.join("run.db").is_file() {
            let message = "Run was cancelled before its crawler store was created; no crawler outputs were finalized".to_owned();
            self.finalize_app_db_cancel(&stored, Some(message), &at)
                .await?;
            return self.get_run(run_id).await;
        }

        let spec = match Self::spec_from_stored_run(&stored) {
            Ok(spec) => spec,
            Err(error) => {
                let message = format!(
                    "Run could not be resumed for cancellation; cancelled without finalizing crawler outputs: {}",
                    error.message
                );
                self.finalize_app_db_cancel(&stored, Some(message), &at)
                    .await?;
                return self.get_run(run_id).await;
            }
        };
        // Cancellation never decrypts or forwards imported Cookie headers.
        let secrets = RunSecrets::default();
        let handle = match CrawlRun::resume(
            &run_dir,
            spec,
            secrets,
            self.inner.gate.clone(),
            self.inner.event_tx.clone(),
        )
        .await
        {
            Ok(handle) => handle,
            Err(error @ (CrawlError::Storage { .. } | CrawlError::NotFound { .. })) => {
                let message = format!(
                    "Crawler store could not be resumed for cancellation; cancelled without finalizing crawler outputs: {error}"
                );
                self.finalize_app_db_cancel(&stored, Some(message), &at)
                    .await?;
                return self.get_run(run_id).await;
            }
            Err(error) => {
                return Err(CmdError::from(error).with_field("run_id"));
            }
        };
        let generation = self.next_generation();
        {
            let mut active = self
                .inner
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.insert(
                run_id.to_owned(),
                super::ActiveRun {
                    handle: handle.clone(),
                    generation,
                },
            );
        }
        spawn_run_monitor(
            self.inner.db.clone(),
            self.inner.active.clone(),
            self.inner.batch_progress_tx.clone(),
            run_id.to_owned(),
            handle.clone(),
            generation,
        );
        let snapshot = handle
            .cancel()
            .await
            .map_err(|error| CmdError::from(error).with_field("run_id"))?;
        let at = now_timestamp();
        self.inner
            .db
            .sync_run_snapshot(run_id, snapshot, &at)
            .await?;
        self.remove_active(run_id);
        self.notify_batch_progress(run_id);
        self.get_run(run_id).await
    }

    /// Clean-shutdown hook: dispatch pause requests concurrently to every
    /// active run, wait within a bounded grace period, checkpoint returned
    /// snapshots within bounded time, and release handles.
    ///
    /// A failure or timeout for one run is recorded and never blocks exit
    /// indefinitely. The app recovers as interrupted on next launch.
    pub async fn shutdown(&self) -> Result<(), CmdError> {
        let _lifecycle_guard = self.inner.start_lock.lock().await;
        let handles: Vec<(String, CrawlHandle)> = {
            let active = self
                .inner
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active
                .iter()
                .map(|(run_id, run)| (run_id.clone(), run.handle.clone()))
                .collect()
        };
        if handles.is_empty() {
            return Ok(());
        }

        let mut remaining: HashSet<String> = HashSet::new();
        let mut tasks: JoinSet<(String, Result<RunSnapshot, CrawlError>)> = JoinSet::new();
        for (run_id, handle) in handles {
            remaining.insert(run_id.clone());
            tasks.spawn(async move {
                let result = handle.pause_with_reason(PauseReason::AppClose).await;
                (run_id, result)
            });
        }
        let deadline = tokio::time::Instant::now() + SHUTDOWN_GRACE;
        let mut first_error: Option<CmdError> = None;
        let mut completed = Vec::new();
        while !tasks.is_empty() {
            let remaining_time = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining_time.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining_time, tasks.join_next()).await {
                Ok(Some(Ok((run_id, result)))) => {
                    remaining.remove(&run_id);
                    completed.push((run_id, result));
                }
                Ok(Some(Err(join_error))) => {
                    eprintln!("shutdown pause task failed: {join_error}");
                    first_error.get_or_insert_with(|| {
                        CmdError::new(
                            "shutdown_error",
                            format!("shutdown pause task failed: {join_error}"),
                        )
                    });
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }
        tasks.abort_all();
        for run_id in &remaining {
            eprintln!("timed out pausing run {run_id} during shutdown");
            first_error.get_or_insert_with(|| {
                CmdError::new(
                    "shutdown_timeout",
                    format!("Timed out waiting for run {run_id} to quiesce"),
                )
            });
        }

        // Persist snapshots returned by pause requests within a separate
        // bounded checkpoint window.
        let checkpoint_deadline = tokio::time::Instant::now() + SHUTDOWN_CHECKPOINT_GRACE;
        for (run_id, result) in completed {
            match result {
                Ok(mut snapshot) => {
                    if snapshot.state == RunState::Paused {
                        snapshot.pause_reason = Some(PauseReason::AppClose);
                    }
                    let remaining_time =
                        checkpoint_deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining_time.is_zero() {
                        first_error.get_or_insert_with(|| {
                            CmdError::new(
                                "shutdown_timeout",
                                "Timed out checkpointing shutdown pauses",
                            )
                        });
                        continue;
                    }
                    let at = now_timestamp();
                    match tokio::time::timeout(
                        remaining_time,
                        self.inner.db.sync_run_snapshot(&run_id, snapshot, &at),
                    )
                    .await
                    {
                        Ok(Ok(())) => {
                            self.remove_active(&run_id);
                            self.notify_batch_progress(&run_id);
                        }
                        Ok(Err(error)) => {
                            eprintln!(
                                "failed to checkpoint shutdown pause for run {run_id}: {error}"
                            );
                            first_error.get_or_insert(error);
                        }
                        Err(_) => {
                            eprintln!("timed out checkpointing shutdown pause for run {run_id}");
                            first_error.get_or_insert_with(|| {
                                CmdError::new(
                                    "shutdown_timeout",
                                    format!(
                                        "Timed out checkpointing shutdown pause for run {run_id}"
                                    ),
                                )
                            });
                        }
                    }
                }
                Err(error) => {
                    eprintln!("failed to pause run {run_id} during shutdown: {error}");
                    first_error.get_or_insert_with(|| CmdError::from(error).with_field("run_id"));
                }
            }
        }
        // Release handles for process exit; crawler tasks own their own
        // bounded shutdown, and a forced kill recovers as interrupted.
        {
            let mut active = self
                .inner
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.clear();
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

fn terminal_state_error(state: RunState, action: &str) -> CmdError {
    CmdError {
        code: "invalid_state_transition".to_owned(),
        message: format!("cannot {action} a run in terminal state {}", state.as_str()),
        field: Some("run_id".to_owned()),
    }
}

fn no_active_handle_error(action: &str, state: RunState) -> CmdError {
    CmdError {
        code: "invalid_state_transition".to_owned(),
        message: format!(
            "cannot {action} a run: run has no active handle (stored state {})",
            state.as_str()
        ),
        field: Some("run_id".to_owned()),
    }
}
