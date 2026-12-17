//! Run lifecycle commands: pause, resume, cancel, and clean shutdown.

use std::path::PathBuf;
use std::time::Duration;

use multicrawler_crawler::{CrawlRun, PauseReason, RunSecrets, RunSnapshot, RunState};

use crate::clock::now_timestamp;
use crate::error::CmdError;

use super::run_handle::RunSummary;
use super::{RunManager, spawn_run_monitor};

/// Bounded grace period for clean-shutdown pause requests.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

impl RunManager {
    /// Pause an active run through its crawler handle and persist `paused`.
    pub async fn pause_run(&self, run_id: &str) -> Result<RunSummary, CmdError> {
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
        self.inner
            .db
            .sync_run_snapshot(run_id, snapshot, &at)
            .await?;
        self.remove_active(run_id);
        self.get_run(run_id).await
    }

    /// Resume a paused or interrupted run from durable state.
    pub async fn resume_run(&self, run_id: &str) -> Result<RunSummary, CmdError> {
        let stored = self.stored_run_or_not_found(run_id).await?;
        let run_id = stored.run_id.trim();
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
        let handle = if run_dir.join("run.db").is_file() {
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
        }
        .map_err(|error| CmdError::from(error).with_field("run_id"))?;

        let at = now_timestamp();
        self.inner.db.mark_run_resumed(run_id, &at).await?;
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
            run_id.to_owned(),
            handle,
            generation,
        );
        self.get_run(run_id).await
    }

    /// Cancel a run, finalize partial outputs as cancelled, and reject resume later.
    pub async fn cancel_run(&self, run_id: &str) -> Result<RunSummary, CmdError> {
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
            return self.get_run(run_id).await;
        }

        if stored.state == RunState::Queued {
            let snapshot = RunSnapshot {
                state: RunState::Cancelled,
                pause_reason: None,
                error_summary: stored.error_summary.clone(),
                progress: stored.progress.clone(),
                pending_verification: stored.pending_verification.clone(),
            };
            let at = now_timestamp();
            self.inner
                .db
                .sync_run_snapshot(run_id, snapshot, &at)
                .await?;
            return self.get_run(run_id).await;
        }

        let run_dir = PathBuf::from(&stored.output_dir);
        super::recovery::ensure_run_directory(&run_dir)?;
        if !run_dir.join("run.db").is_file() {
            return Err(CmdError {
                code: "invalid_state_transition".to_owned(),
                message: format!(
                    "cannot cancel a run: run has no active handle (stored state {})",
                    stored.state.as_str()
                ),
                field: Some("run_id".to_owned()),
            });
        }
        let spec = Self::spec_from_stored_run(&stored)?;
        let secret = self.inner.secrets.read_cookie_header(&stored.site_id)?;
        let secrets = RunSecrets {
            imported_cookie_header: secret,
        };
        let handle = CrawlRun::resume(
            &run_dir,
            spec,
            secrets,
            self.inner.gate.clone(),
            self.inner.event_tx.clone(),
        )
        .await
        .map_err(|error| CmdError::from(error).with_field("run_id"))?;
        let snapshot = handle
            .cancel()
            .await
            .map_err(|error| CmdError::from(error).with_field("run_id"))?;
        let at = now_timestamp();
        self.inner
            .db
            .sync_run_snapshot(run_id, snapshot, &at)
            .await?;
        self.get_run(run_id).await
    }

    /// Clean-shutdown hook: pause active runs with `app_close` within a
    /// bounded grace period, checkpoint their snapshots, and release handles.
    ///
    /// A failure or timeout for one run is recorded and never blocks exit
    /// indefinitely. The app is recovered as interrupted on next launch.
    pub async fn shutdown(&self) -> Result<(), CmdError> {
        let handles: Vec<(String, multicrawler_crawler::CrawlHandle)> = {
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
        let deadline = tokio::time::Instant::now() + SHUTDOWN_GRACE;
        let mut first_error: Option<CmdError> = None;
        for (run_id, handle) in handles {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                first_error.get_or_insert_with(|| {
                    CmdError::new(
                        "shutdown_timeout",
                        "Timed out waiting for active runs to quiesce",
                    )
                });
                continue;
            }
            match tokio::time::timeout(remaining, handle.pause()).await {
                Ok(Ok(mut snapshot)) => {
                    if snapshot.state == RunState::Paused {
                        snapshot.pause_reason = Some(PauseReason::AppClose);
                    }
                    let at = now_timestamp();
                    if let Err(error) = self
                        .inner
                        .db
                        .sync_run_snapshot(&run_id, snapshot, &at)
                        .await
                    {
                        eprintln!("failed to checkpoint shutdown pause for run {run_id}: {error}");
                        first_error.get_or_insert(error);
                    }
                    self.remove_active(&run_id);
                }
                Ok(Err(error)) => {
                    eprintln!("failed to pause run {run_id} during shutdown: {error}");
                    first_error.get_or_insert_with(|| CmdError::from(error).with_field("run_id"));
                }
                Err(_) => {
                    eprintln!("timed out pausing run {run_id} during shutdown");
                    first_error.get_or_insert_with(|| {
                        CmdError::new(
                            "shutdown_timeout",
                            format!("Timed out waiting for run {run_id} to quiesce"),
                        )
                    });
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
