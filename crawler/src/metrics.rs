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

/// Registry identity for one persisted run. Including the creation timestamp
/// prevents a new run that reuses a directory (or even a run ID) from
/// inheriting stale in-process counters from an older database.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MetricsKey {
    run_dir: PathBuf,
    run_id: String,
    created_at: String,
}

static RUN_METRICS: OnceLock<Mutex<HashMap<MetricsKey, Arc<RunMetrics>>>> = OnceLock::new();
const MAX_RUN_METRICS: usize = 1024;

fn metrics_key(run_dir: &Path, run_id: &str, created_at: &str) -> MetricsKey {
    MetricsKey {
        run_dir: std::fs::canonicalize(run_dir).unwrap_or_else(|_| run_dir.to_path_buf()),
        run_id: run_id.to_owned(),
        created_at: created_at.to_owned(),
    }
}

fn registry() -> &'static Mutex<HashMap<MetricsKey, Arc<RunMetrics>>> {
    RUN_METRICS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_registry() -> std::sync::MutexGuard<'static, HashMap<MetricsKey, Arc<RunMetrics>>> {
    registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Drop an idle entry when the bounded registry is full. Active runs are still
/// holding their own `Arc` via the store/HTTP session, so eviction only affects
/// historical reader overlays for old runs.
fn evict_if_full(map: &mut HashMap<MetricsKey, Arc<RunMetrics>>) {
    if map.len() < MAX_RUN_METRICS {
        return;
    }
    let victim = map
        .iter()
        .find(|(_, metrics)| metrics.snapshot().in_flight_requests == 0)
        .map(|(key, _)| key.clone())
        .or_else(|| map.keys().next().cloned());
    if let Some(victim) = victim {
        map.remove(&victim);
    }
}

/// Create a fresh live metrics object for a newly started run identity.
///
/// The object stays reachable by run identity for the process lifetime (up to
/// the registry cap) so live `RunReader` snapshots match active handles; a
/// resumed run keeps its cumulative byte counters and historical readers after
/// a process restart simply report zero telemetry.
pub(crate) fn fresh_metrics_for_run_dir(
    run_dir: &Path,
    run_id: &str,
    created_at: &str,
) -> Arc<RunMetrics> {
    let metrics = RunMetrics::new();
    let key = metrics_key(run_dir, run_id, created_at);
    let mut guard = lock_registry();
    // A newly started run replaces any stale metrics for the same directory.
    guard.retain(|existing, _| existing.run_dir != key.run_dir);
    evict_if_full(&mut guard);
    guard.insert(key, Arc::clone(&metrics));
    metrics
}

/// Apply the in-process live telemetry for a specific persisted run identity to
/// a loaded progress snapshot. Runs that are not known to this process (for
/// example after a restart) retain their stored zero defaults.
pub(crate) fn apply_run_metrics(
    run_dir: &Path,
    run_id: &str,
    created_at: &str,
    progress: &mut RunProgress,
) {
    let guard = lock_registry();
    if let Some(metrics) = guard.get(&metrics_key(run_dir, run_id, created_at)) {
        metrics.apply_to_progress(progress);
    }
}

/// Reuse a prior in-process metrics object for a resumed run identity, or
/// create a fresh one after a process restart.
pub(crate) fn resume_metrics_for_run_dir(
    run_dir: &Path,
    run_id: &str,
    created_at: &str,
) -> Arc<RunMetrics> {
    let key = metrics_key(run_dir, run_id, created_at);
    let mut guard = lock_registry();
    if !guard.contains_key(&key) {
        evict_if_full(&mut guard);
    }
    Arc::clone(guard.entry(key).or_default())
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

    #[test]
    fn registry_keys_by_run_identity_and_replaces_reused_directory_state() {
        let run_dir =
            std::env::temp_dir().join(format!("mc-metrics-registry-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&run_dir).expect("create temp run dir");

        let original = fresh_metrics_for_run_dir(&run_dir, "run-a", "2026-01-01T00:00:00.000Z");
        original.add_uploaded(111);
        original.add_downloaded(222);
        let resumed = resume_metrics_for_run_dir(&run_dir, "run-a", "2026-01-01T00:00:00.000Z");
        assert!(Arc::ptr_eq(&original, &resumed));
        let mut progress = RunProgress::default();
        apply_run_metrics(&run_dir, "run-a", "2026-01-01T00:00:00.000Z", &mut progress);
        assert_eq!(progress.uploaded_bytes, 111);
        assert_eq!(progress.downloaded_bytes, 222);

        // A different identity in a reused directory cannot see the older run.
        progress = RunProgress::default();
        apply_run_metrics(&run_dir, "run-a", "2026-01-02T00:00:00.000Z", &mut progress);
        assert_eq!(progress.uploaded_bytes, 0);
        assert_eq!(progress.downloaded_bytes, 0);

        // Starting a new run in the same directory prunes the stale entry too.
        let replacement = fresh_metrics_for_run_dir(&run_dir, "run-b", "2026-01-03T00:00:00.000Z");
        assert_ne!(
            replacement.snapshot().uploaded_bytes,
            original.snapshot().uploaded_bytes
        );
        let mut stale = RunProgress::default();
        apply_run_metrics(&run_dir, "run-a", "2026-01-01T00:00:00.000Z", &mut stale);
        assert_eq!(stale.uploaded_bytes, 0);
        let mut fresh = RunProgress::default();
        apply_run_metrics(&run_dir, "run-b", "2026-01-03T00:00:00.000Z", &mut fresh);
        assert_eq!(fresh.uploaded_bytes, 0);
        assert_eq!(fresh.downloaded_bytes, 0);
        let _ = std::fs::remove_dir_all(&run_dir);
    }
}
