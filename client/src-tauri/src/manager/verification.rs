//! Verification command forwarding and post-action app-DB synchronization.

use multicrawler_crawler::{CrawlHandle, RunState};

use crate::clock::now_timestamp;
use crate::error::CmdError;

use super::RunManager;

impl RunManager {
    /// Open the visible verification browser for a pending challenge.
    pub async fn begin_verification(&self, run_id: &str) -> Result<(), CmdError> {
        let _lifecycle_guard = self.inner.start_lock.lock().await;
        let (run_id, handle) = self
            .verification_target(run_id, "begin verification")
            .await?;
        handle
            .begin_verification()
            .await
            .map_err(|error| CmdError::from(error).with_field("run_id"))?;
        self.sync_after_verification(&run_id, &handle).await;
        Ok(())
    }

    /// Harvest cookies/user agent, close the browser, and retry the challenge URL.
    pub async fn complete_verification(&self, run_id: &str) -> Result<(), CmdError> {
        let _lifecycle_guard = self.inner.start_lock.lock().await;
        let (run_id, handle) = self
            .verification_target(run_id, "complete verification")
            .await?;
        handle
            .complete_verification()
            .await
            .map_err(|error| CmdError::from(error).with_field("run_id"))?;
        self.sync_after_verification(&run_id, &handle).await;
        Ok(())
    }

    /// Close the visible verification browser, block the pending origin, and
    /// resume remaining work.
    pub async fn skip_verification(&self, run_id: &str) -> Result<(), CmdError> {
        let _lifecycle_guard = self.inner.start_lock.lock().await;
        let (run_id, handle) = self
            .verification_target(run_id, "skip verification")
            .await?;
        handle
            .skip_verification()
            .await
            .map_err(|error| CmdError::from(error).with_field("run_id"))?;
        self.sync_after_verification(&run_id, &handle).await;
        Ok(())
    }

    async fn verification_target(
        &self,
        run_id: &str,
        action: &str,
    ) -> Result<(String, CrawlHandle), CmdError> {
        let stored = self.stored_run_or_not_found(run_id).await?;
        let run_id = stored.run_id.trim().to_owned();
        if stored.state.is_terminal() {
            return Err(CmdError {
                code: "invalid_state_transition".to_owned(),
                message: format!(
                    "cannot {action} a run in terminal state {}",
                    stored.state.as_str()
                ),
                field: Some("run_id".to_owned()),
            });
        }
        let Some(handle) = self.active_handle(&run_id) else {
            return Err(CmdError {
                code: "invalid_state_transition".to_owned(),
                message: format!(
                    "cannot {action}: run has no active handle (stored state {})",
                    stored.state.as_str()
                ),
                field: Some("run_id".to_owned()),
            });
        };
        let snapshot = handle
            .snapshot()
            .await
            .map_err(|error| CmdError::from(error).with_field("run_id"))?;
        if snapshot.state != RunState::AwaitingVerification {
            return Err(CmdError {
                code: "invalid_state_transition".to_owned(),
                message: format!(
                    "cannot {action} while run is in state {}",
                    snapshot.state.as_str()
                ),
                field: Some("run_id".to_owned()),
            });
        }
        if snapshot.pending_verification.is_none() {
            return Err(CmdError {
                code: "invalid_state_transition".to_owned(),
                message: format!("cannot {action}: run has no pending verification"),
                field: Some("run_id".to_owned()),
            });
        }
        Ok((run_id, handle))
    }

    async fn sync_after_verification(&self, run_id: &str, handle: &CrawlHandle) {
        let Ok(snapshot) = handle.snapshot().await else {
            return;
        };
        let at = now_timestamp();
        if let Err(error) = self.inner.db.sync_run_snapshot(run_id, snapshot, &at).await {
            eprintln!("failed to sync post-verification snapshot for run {run_id}: {error}");
        }
        self.notify_batch_progress(run_id);
    }
}
