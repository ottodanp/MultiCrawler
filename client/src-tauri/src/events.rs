//! Flat `AppEvent` stream payloads and per-run event coalescing.

use std::collections::BTreeMap;
use std::time::Duration;

use multicrawler_crawler::{
    DataKind, LogEntry, PauseReason, RunEvent, RunProgress, RunState, VerificationOutcome,
    VerificationReason,
};
use serde::{Deserialize, Serialize};

/// Flush cadence for coalesced per-run progress, log, and data-change events.
///
/// A 250 ms cadence caps each run at four coalesced updates per second.
pub const EVENT_FLUSH_INTERVAL: Duration = Duration::from_millis(250);

/// Flat stream event sent to the WebView over `Channel<AppEvent>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AppEvent {
    RunStateChanged {
        run_id: String,
        seq: u64,
        state: RunState,
        at: String,
        pause_reason: Option<PauseReason>,
        error_summary: Option<String>,
    },
    RunProgress {
        run_id: String,
        seq: u64,
        state: RunState,
        queued: u64,
        in_flight: u64,
        done: u64,
        failed: u64,
        skipped: u64,
        excluded: u64,
        pages_per_second: Option<f64>,
        active_hosts: u64,
        #[serde(default)]
        in_flight_requests: u64,
        #[serde(default)]
        downloaded_bytes: u64,
        #[serde(default)]
        uploaded_bytes: u64,
    },
    RunLog {
        run_id: String,
        seq: u64,
        entries: Vec<LogEntry>,
    },
    RunFinished {
        run_id: String,
        seq: u64,
        state: RunState,
        output_dir: String,
        progress: RunProgress,
    },
    RunDataChanged {
        run_id: String,
        seq: u64,
        kinds: Vec<DataKind>,
    },
    VerificationRequired {
        run_id: String,
        seq: u64,
        host: String,
        origin: String,
        attempt: u8,
        reason: VerificationReason,
    },
    VerificationResolved {
        run_id: String,
        seq: u64,
        host: String,
        outcome: VerificationOutcome,
    },
    BatchProgress {
        batch_id: String,
        total_runs: u64,
        active_runs: u64,
        queued_runs: u64,
        completed_runs: u64,
        failed_runs: u64,
    },
}

/// Map one crawler event into a flat contract event without renumbering `seq`.
#[must_use]
pub fn map_run_event(event: RunEvent) -> AppEvent {
    match event {
        RunEvent::RunStateChanged {
            run_id,
            seq,
            state,
            pause_reason,
            error_summary,
            at,
        } => AppEvent::RunStateChanged {
            run_id,
            seq,
            state,
            at,
            pause_reason,
            error_summary,
        },
        RunEvent::RunProgress {
            run_id,
            seq,
            state,
            progress,
        } => AppEvent::RunProgress {
            run_id,
            seq,
            state,
            queued: progress.queued,
            in_flight: progress.in_flight,
            done: progress.done,
            failed: progress.failed,
            skipped: progress.skipped,
            excluded: progress.excluded,
            pages_per_second: progress.pages_per_second,
            active_hosts: progress.active_hosts,
            in_flight_requests: progress.in_flight_requests,
            downloaded_bytes: progress.downloaded_bytes,
            uploaded_bytes: progress.uploaded_bytes,
        },
        RunEvent::RunLog {
            run_id,
            seq,
            entries,
        } => AppEvent::RunLog {
            run_id,
            seq,
            entries,
        },
        RunEvent::RunDataChanged { run_id, seq, kinds } => {
            AppEvent::RunDataChanged { run_id, seq, kinds }
        }
        RunEvent::RunFinished {
            run_id,
            seq,
            state,
            output_dir,
            progress,
        } => AppEvent::RunFinished {
            run_id,
            seq,
            state,
            output_dir: output_dir.to_string_lossy().into_owned(),
            progress,
        },
        RunEvent::VerificationRequired {
            run_id,
            seq,
            pending,
        } => AppEvent::VerificationRequired {
            run_id,
            seq,
            host: pending.host,
            origin: pending.origin,
            attempt: pending.attempt,
            reason: pending.reason,
        },
        RunEvent::VerificationResolved {
            run_id,
            seq,
            host,
            outcome,
        } => AppEvent::VerificationResolved {
            run_id,
            seq,
            host,
            outcome,
        },
    }
}

fn event_run_id(event: &RunEvent) -> &str {
    match event {
        RunEvent::RunStateChanged { run_id, .. }
        | RunEvent::RunProgress { run_id, .. }
        | RunEvent::RunLog { run_id, .. }
        | RunEvent::RunDataChanged { run_id, .. }
        | RunEvent::RunFinished { run_id, .. }
        | RunEvent::VerificationRequired { run_id, .. }
        | RunEvent::VerificationResolved { run_id, .. } => run_id,
    }
}

#[derive(Debug, Default)]
struct PendingRun {
    progress: Option<(u64, AppEvent)>,
    log_entries: Vec<LogEntry>,
    log_seq: u64,
    data_kinds: Vec<DataKind>,
    data_seq: u64,
}

impl PendingRun {
    fn into_events(self, run_id: &str) -> Vec<AppEvent> {
        let mut ordered: Vec<(u64, AppEvent)> = Vec::new();
        if let Some((seq, event)) = self.progress {
            ordered.push((seq, event));
        }
        if !self.log_entries.is_empty() {
            ordered.push((
                self.log_seq,
                AppEvent::RunLog {
                    run_id: run_id.to_owned(),
                    seq: self.log_seq,
                    entries: self.log_entries,
                },
            ));
        }
        if !self.data_kinds.is_empty() {
            ordered.push((
                self.data_seq,
                AppEvent::RunDataChanged {
                    run_id: run_id.to_owned(),
                    seq: self.data_seq,
                    kinds: self.data_kinds,
                },
            ));
        }
        ordered.sort_by_key(|(seq, _)| *seq);
        ordered.into_iter().map(|(_, event)| event).collect()
    }
}

/// Coalesces progress, log, and data-change events per run while preserving
/// crawler-assigned sequence numbers and ordering relative to state events.
#[derive(Debug, Default)]
pub struct EventPump {
    pending: BTreeMap<String, PendingRun>,
}

impl EventPump {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Ingest one crawler event, returning events ready to forward immediately.
    ///
    /// State changes, terminal events, and verification events flush that run's
    /// pending coalesced events first so per-run `seq` ordering is preserved.
    pub fn push(&mut self, event: RunEvent) -> Vec<AppEvent> {
        match event {
            RunEvent::RunProgress {
                run_id,
                seq,
                state,
                progress,
            } => {
                let mapped = AppEvent::RunProgress {
                    run_id: run_id.clone(),
                    seq,
                    state,
                    queued: progress.queued,
                    in_flight: progress.in_flight,
                    done: progress.done,
                    failed: progress.failed,
                    skipped: progress.skipped,
                    excluded: progress.excluded,
                    pages_per_second: progress.pages_per_second,
                    active_hosts: progress.active_hosts,
                    in_flight_requests: progress.in_flight_requests,
                    downloaded_bytes: progress.downloaded_bytes,
                    uploaded_bytes: progress.uploaded_bytes,
                };
                let pending = self.pending.entry(run_id).or_default();
                pending.progress = Some((seq, mapped));
                Vec::new()
            }
            RunEvent::RunLog {
                run_id,
                seq,
                entries,
            } => {
                let pending = self.pending.entry(run_id).or_default();
                pending.log_seq = pending.log_seq.max(seq);
                pending.log_entries.extend(entries);
                Vec::new()
            }
            RunEvent::RunDataChanged { run_id, seq, kinds } => {
                let pending = self.pending.entry(run_id).or_default();
                pending.data_seq = pending.data_seq.max(seq);
                for kind in kinds {
                    if !pending.data_kinds.contains(&kind) {
                        pending.data_kinds.push(kind);
                    }
                }
                Vec::new()
            }
            other => {
                let run_id = event_run_id(&other).to_owned();
                let mapped = map_run_event(other);
                let mut events = self.flush_run(&run_id);
                events.push(mapped);
                events
            }
        }
    }

    /// Flush all coalesced events in per-run `seq` order.
    pub fn flush(&mut self) -> Vec<AppEvent> {
        let run_ids: Vec<String> = self.pending.keys().cloned().collect();
        let mut events = Vec::new();
        for run_id in run_ids {
            events.extend(self.flush_run(&run_id));
        }
        events
    }

    /// Flush coalesced events for one run in `seq` order.
    pub fn flush_run(&mut self, run_id: &str) -> Vec<AppEvent> {
        match self.pending.remove(run_id) {
            Some(pending) => pending.into_events(run_id),
            None => Vec::new(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}
