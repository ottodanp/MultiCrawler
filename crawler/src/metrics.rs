//! Live per-run request and transfer telemetry shared by the HTTP session,
//! browser render path, event emitter, and handle snapshots.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::events::RunProgress;

/// Atomic live counters for one run.
#[derive(Debug, Default)]
pub(crate) struct RunMetrics {
    in_flight_requests: AtomicU64,
    downloaded_bytes: AtomicU64,
    uploaded_bytes: AtomicU64,
}

/// Consistent-enough point-in-time sample used for change detection and
/// applying telemetry to progress snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct MetricsSnapshot {
    pub(crate) in_flight_requests: u64,
    pub(crate) downloaded_bytes: u64,
    pub(crate) uploaded_bytes: u64,
}

impl RunMetrics {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Increment the active request/render count until the guard is dropped.
    pub(crate) fn track_in_flight(self: &Arc<Self>) -> InFlightGuard {
        self.in_flight_requests.fetch_add(1, Ordering::SeqCst);
        InFlightGuard {
            metrics: Arc::clone(self),
        }
    }

    pub(crate) fn add_uploaded(&self, bytes: u64) {
        if bytes > 0 {
            self.uploaded_bytes.fetch_add(bytes, Ordering::SeqCst);
        }
    }

    pub(crate) fn add_downloaded(&self, bytes: u64) {
        if bytes > 0 {
            self.downloaded_bytes.fetch_add(bytes, Ordering::SeqCst);
        }
    }

    pub(crate) fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            in_flight_requests: self.in_flight_requests.load(Ordering::SeqCst),
            downloaded_bytes: self.downloaded_bytes.load(Ordering::SeqCst),
            uploaded_bytes: self.uploaded_bytes.load(Ordering::SeqCst),
        }
    }

    pub(crate) fn apply_to_progress(&self, progress: &mut RunProgress) {
        let snapshot = self.snapshot();
        progress.in_flight_requests = snapshot.in_flight_requests;
        progress.downloaded_bytes = snapshot.downloaded_bytes;
        progress.uploaded_bytes = snapshot.uploaded_bytes;
    }
}

/// RAII guard for an in-flight HTTP request attempt or browser render slot.
#[derive(Debug)]
pub(crate) struct InFlightGuard {
    metrics: Arc<RunMetrics>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let _ = self.metrics.in_flight_requests.fetch_update(
            Ordering::SeqCst,
            Ordering::SeqCst,
            |current| Some(current.saturating_sub(1)),
        );
    }
}

static RUN_METRICS: OnceLock<Mutex<HashMap<String, Arc<RunMetrics>>>> = OnceLock::new();

fn metrics_key(run_dir: &Path) -> PathBuf {
    std::fs::canonicalize(run_dir).unwrap_or_else(|_| run_dir.to_path_buf())
}

/// Create a fresh live metrics object for a newly started run directory.
///
/// The object stays reachable by run directory for the process lifetime so a
/// resumed run in the same process keeps its cumulative byte counters; historical
/// readers after restart simply report zero telemetry.
pub(crate) fn fresh_metrics_for_run_dir(run_dir: &Path) -> Arc<RunMetrics> {
    let metrics = RunMetrics::new();
    let map = RUN_METRICS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut guard) = map.lock() {
        guard.insert(
            metrics_key(run_dir).to_string_lossy().into_owned(),
            Arc::clone(&metrics),
        );
    }
    metrics
}

/// Apply the in-process live telemetry for `run_dir` to a loaded progress
/// snapshot. Runs that are not known to this process (for example after a
/// restart) retain their stored zero defaults.
pub(crate) fn apply_run_dir_metrics<P: MetricsTarget>(run_dir: &Path, progress: &mut P) {
    let map = RUN_METRICS.get_or_init(|| Mutex::new(HashMap::new()));
    let guard = match map.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(metrics) = guard.get(&metrics_key(run_dir).to_string_lossy().into_owned()) {
        progress.set_live_metrics(metrics.snapshot());
    }
}

/// Minimal interface so the registry helper can fill a `RunProgress` without
/// exposing internal metric fields.
pub(crate) trait MetricsTarget {
    fn set_live_metrics(&mut self, snapshot: MetricsSnapshot);
}

impl MetricsTarget for RunProgress {
    fn set_live_metrics(&mut self, snapshot: MetricsSnapshot) {
        self.in_flight_requests = snapshot.in_flight_requests;
        self.downloaded_bytes = snapshot.downloaded_bytes;
        self.uploaded_bytes = snapshot.uploaded_bytes;
    }
}

/// Reuse a prior in-process metrics object for a resumed run directory, or
/// create a fresh one after a process restart.
pub(crate) fn resume_metrics_for_run_dir(run_dir: &Path) -> Arc<RunMetrics> {
    let map = RUN_METRICS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut guard) = map.lock() {
        return Arc::clone(
            guard
                .entry(metrics_key(run_dir).to_string_lossy().into_owned())
                .or_insert_with(RunMetrics::new),
        );
    }
    RunMetrics::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_flight_guards_release_on_drop_panic_and_cancellation() {
        let metrics = RunMetrics::new();
        assert_eq!(metrics.snapshot().in_flight_requests, 0);

        let guard = metrics.track_in_flight();
        assert_eq!(metrics.snapshot().in_flight_requests, 1);
        drop(guard);
        assert_eq!(metrics.snapshot().in_flight_requests, 0);

        let panic_metrics = Arc::clone(&metrics);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = panic_metrics.track_in_flight();
            assert_eq!(panic_metrics.snapshot().in_flight_requests, 1);
            panic!("simulated worker panic");
        }));
        assert!(result.is_err());
        assert_eq!(metrics.snapshot().in_flight_requests, 0);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        let cancel_metrics = Arc::clone(&metrics);
        let timed_out = runtime.block_on(async move {
            let future = async {
                let _guard = cancel_metrics.track_in_flight();
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            };
            tokio::time::timeout(std::time::Duration::from_millis(20), future)
                .await
                .is_err()
        });
        assert!(timed_out);
        assert_eq!(metrics.snapshot().in_flight_requests, 0);
    }
}
