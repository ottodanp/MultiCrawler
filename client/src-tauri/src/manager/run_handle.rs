use multicrawler_crawler::{PauseReason, PendingVerification, RunProgress, RunSnapshot, RunState};
use serde::{Deserialize, Serialize};

use crate::clock::now_timestamp;
use crate::db::StoredRun;

/// Run summary returned by run and batch commands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSummary {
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
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub progress: RunProgress,
    pub pending_verification: Option<PendingVerification>,
}

impl RunSummary {
    /// Overlay live crawler state, progress, and verification counters on stored metadata.
    pub fn overlay_snapshot(&mut self, snapshot: &RunSnapshot) {
        self.state = snapshot.state;
        self.pause_reason = snapshot.pause_reason;
        self.error_summary = snapshot.error_summary.clone();
        self.progress = snapshot.progress.clone();
        self.pending_verification = snapshot.pending_verification.clone();
        if snapshot.state != RunState::Queued && self.started_at.is_none() {
            self.started_at = Some(now_timestamp());
        }
        if snapshot.state.is_terminal() && self.finished_at.is_none() {
            self.finished_at = Some(now_timestamp());
        }
    }
}

impl From<StoredRun> for RunSummary {
    fn from(stored: StoredRun) -> Self {
        Self {
            run_id: stored.run_id,
            batch_id: stored.batch_id,
            site_id: stored.site_id,
            site_name: stored.site_name,
            root_url: stored.root_url,
            registrable_domain: stored.registrable_domain,
            output_dir: stored.output_dir,
            state: stored.state,
            pause_reason: stored.pause_reason,
            error_summary: stored.error_summary,
            created_at: stored.created_at,
            started_at: stored.started_at,
            finished_at: stored.finished_at,
            progress: stored.progress,
            pending_verification: stored.pending_verification,
        }
    }
}

/// Result of `start_run`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartRunResult {
    pub batch_id: String,
    pub run: RunSummary,
}

/// Request fields for `start_run`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartRunRequest {
    pub site_id: String,
    pub per_site_concurrency: Option<u32>,
    pub global_concurrency: Option<u32>,
    pub output_root: Option<String>,
}
