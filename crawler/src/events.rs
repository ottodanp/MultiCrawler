//! Run lifecycle, progress, log, and event types.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{RunId, Timestamp};

/// Run lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    /// Created but not yet running.
    #[default]
    Queued,
    /// Actively crawling.
    Running,
    /// Paused while waiting for user-driven browser verification.
    AwaitingVerification,
    /// Paused by the user, storage failure, or app close.
    Paused,
    /// Stopped by a crash and awaiting an explicit resume.
    Interrupted,
    /// Cancelled by the user.
    Cancelled,
    /// Finished without request errors affecting page results.
    Completed,
    /// Finished with failed URLs or outputs.
    CompletedWithErrors,
    /// Could not continue without repair.
    Failed,
}

impl RunProgress {
    /// Total number of tracked URLs across queue and terminal buckets.
    #[must_use]
    pub const fn total_urls(&self) -> u64 {
        self.queued
            .saturating_add(self.in_flight)
            .saturating_add(self.done)
            .saturating_add(self.failed)
            .saturating_add(self.skipped)
            .saturating_add(self.excluded)
    }
}

impl RunState {
    /// Snake-case state name matching the contract wire format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::AwaitingVerification => "awaiting_verification",
            Self::Paused => "paused",
            Self::Interrupted => "interrupted",
            Self::Cancelled => "cancelled",
            Self::Completed => "completed",
            Self::CompletedWithErrors => "completed_with_errors",
            Self::Failed => "failed",
        }
    }

    /// Whether the state is terminal for a run.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Cancelled | Self::Completed | Self::CompletedWithErrors | Self::Failed
        )
    }

    /// Parse a snake-case state name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "awaiting_verification" => Some(Self::AwaitingVerification),
            "paused" => Some(Self::Paused),
            "interrupted" => Some(Self::Interrupted),
            "cancelled" => Some(Self::Cancelled),
            "completed" => Some(Self::Completed),
            "completed_with_errors" => Some(Self::CompletedWithErrors),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Reason a run is paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    /// Paused by the user.
    User,
    /// Paused because a storage write failed.
    StorageError,
    /// Paused because the app closed cleanly.
    AppClose,
}

impl PauseReason {
    /// Snake-case pause reason matching the contract wire format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::StorageError => "storage_error",
            Self::AppClose => "app_close",
        }
    }

    /// Parse a snake-case pause reason.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "user" => Some(Self::User),
            "storage_error" => Some(Self::StorageError),
            "app_close" => Some(Self::AppClose),
            _ => None,
        }
    }
}

/// Queue state of a single URL row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UrlState {
    /// Waiting to be claimed.
    #[default]
    Queued,
    /// Claimed under a lease and being fetched.
    InFlight,
    /// Completed with a committed result.
    Done,
    /// Failed after retries or a render failure.
    Failed,
    /// Skipped by robots, pattern, cap, or a blocked origin.
    Skipped,
    /// Parked because its host was excluded.
    Excluded,
}

impl UrlState {
    /// Whether the URL row is in a terminal state.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Failed | Self::Skipped | Self::Excluded
        )
    }

    /// Snake-case URL state name matching the persisted store values.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::InFlight => "in_flight",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Excluded => "excluded",
        }
    }
}

/// Why a browser verification is pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationReason {
    /// A bot challenge or mitigation response was detected.
    Challenge,
    /// A login-required response was detected.
    Login,
}

/// Outcome reported when a pending verification step resolves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationOutcome {
    /// The retried HTTP request succeeded.
    Resumed,
    /// The origin continues in browser-only mode for this run.
    BrowserOnly,
    /// The origin is blocked and its queued URLs are skipped.
    Blocked,
    /// The user skipped verification.
    Skipped,
    /// Browser launch, harvest, or close failed.
    Failed,
}

/// Kinds of run data that changed and should be refetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataKind {
    /// Subdomain accounting changed.
    Subdomains,
    /// Link edges changed.
    Links,
    /// Flag matches or scan coverage changed.
    Matches,
    /// Saved or mirrored files changed.
    Files,
}

/// Severity of a persisted run log entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    /// Debug diagnostics.
    Debug,
    /// Informational entries.
    #[default]
    Info,
    /// Warnings.
    Warn,
    /// Errors.
    Error,
}

impl LogLevel {
    /// Snake-case level name matching the contract wire format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    /// Parse a snake-case level name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "warn" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// Persisted pending verification record for a challenged origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingVerification {
    /// Exact host awaiting verification.
    pub host: String,
    /// Origin `(scheme, host, port)` awaiting verification.
    pub origin: String,
    /// Consecutive challenge attempt, 1 or 2.
    pub attempt: u8,
    /// Why verification is required.
    pub reason: VerificationReason,
}

/// Live progress counters for a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RunProgress {
    /// URLs waiting to be claimed.
    pub queued: u64,
    /// URLs currently in flight.
    pub in_flight: u64,
    /// URLs completed.
    pub done: u64,
    /// URLs failed.
    pub failed: u64,
    /// URLs skipped.
    pub skipped: u64,
    /// URLs parked because their host was excluded.
    pub excluded: u64,
    /// Crawl throughput, or `None` when not yet computable.
    pub pages_per_second: Option<f64>,
    /// Number of active subdomains.
    pub active_hosts: u64,
    /// Live outbound crawler HTTP attempts plus active browser render slots.
    #[serde(default)]
    pub in_flight_requests: u64,
    /// Cumulative decoded HTTP response body bytes received by crawler fetches.
    #[serde(default)]
    pub downloaded_bytes: u64,
    /// Cumulative approximate HTTP request bytes sent by crawler fetches.
    #[serde(default)]
    pub uploaded_bytes: u64,
}

/// Point-in-time run snapshot returned by control and query methods.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RunSnapshot {
    /// Current lifecycle state.
    pub state: RunState,
    /// Why the run is paused, if paused.
    pub pause_reason: Option<PauseReason>,
    /// Human-readable error summary, if any.
    pub error_summary: Option<String>,
    /// Current progress counters.
    pub progress: RunProgress,
    /// Pending verification record, if awaiting verification or paused with one.
    pub pending_verification: Option<PendingVerification>,
}

/// One persisted run log entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LogEntry {
    /// Per-run monotonic sequence number.
    pub seq: u64,
    /// ISO-8601 UTC timestamp.
    pub at: Timestamp,
    /// Log severity.
    pub level: LogLevel,
    /// Secret-redacted log message.
    pub message: String,
}

/// One cursor page of run log entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LogPage {
    /// Entries ordered oldest-to-newest within the page.
    pub items: Vec<LogEntry>,
    /// Opaque cursor for the next older page, or `None`.
    pub next_cursor: Option<String>,
}

/// Ordered, run-scoped event emitted by the crawler and mapped by the client event pump.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEvent {
    /// The run transitioned state or pause reason.
    RunStateChanged {
        /// Run identifier.
        run_id: RunId,
        /// Per-run monotonic sequence number.
        seq: u64,
        /// New run state.
        state: RunState,
        /// Pause reason when the new state is paused.
        pause_reason: Option<PauseReason>,
        /// Error summary when present.
        error_summary: Option<String>,
        /// ISO-8601 UTC event timestamp.
        at: Timestamp,
    },
    /// Coalesced progress update.
    RunProgress {
        /// Run identifier.
        run_id: RunId,
        /// Per-run monotonic sequence number.
        seq: u64,
        /// Current run state.
        state: RunState,
        /// Current progress counters.
        progress: RunProgress,
    },
    /// Batched log entries with secret-redacted messages.
    RunLog {
        /// Run identifier.
        run_id: RunId,
        /// Per-run monotonic sequence number.
        seq: u64,
        /// Log entries in sequence order.
        entries: Vec<LogEntry>,
    },
    /// Subdomain, link, match, or file data changed.
    RunDataChanged {
        /// Run identifier.
        run_id: RunId,
        /// Per-run monotonic sequence number.
        seq: u64,
        /// Data kinds that changed.
        kinds: Vec<DataKind>,
    },
    /// The run reached a terminal state.
    RunFinished {
        /// Run identifier.
        run_id: RunId,
        /// Per-run monotonic sequence number.
        seq: u64,
        /// Terminal run state.
        state: RunState,
        /// Run output directory.
        output_dir: PathBuf,
        /// Final progress counters.
        progress: RunProgress,
    },
    /// A challenged origin requires user-driven verification.
    VerificationRequired {
        /// Run identifier.
        run_id: RunId,
        /// Per-run monotonic sequence number.
        seq: u64,
        /// Persisted pending verification record.
        pending: PendingVerification,
    },
    /// A pending verification step resolved.
    VerificationResolved {
        /// Run identifier.
        run_id: RunId,
        /// Per-run monotonic sequence number.
        seq: u64,
        /// Host whose verification resolved.
        host: String,
        /// Resolution outcome.
        outcome: VerificationOutcome,
    },
}

impl RunEvent {
    /// Per-run monotonic sequence number carried by every run-scoped event.
    #[must_use]
    pub const fn seq(&self) -> u64 {
        match self {
            Self::RunStateChanged { seq, .. }
            | Self::RunProgress { seq, .. }
            | Self::RunLog { seq, .. }
            | Self::RunDataChanged { seq, .. }
            | Self::RunFinished { seq, .. }
            | Self::VerificationRequired { seq, .. }
            | Self::VerificationResolved { seq, .. } => *seq,
        }
    }

    /// Contract stream-event type name.
    #[must_use]
    pub const fn event_type(&self) -> &'static str {
        match self {
            Self::RunStateChanged { .. } => "run_state_changed",
            Self::RunProgress { .. } => "run_progress",
            Self::RunLog { .. } => "run_log",
            Self::RunDataChanged { .. } => "run_data_changed",
            Self::RunFinished { .. } => "run_finished",
            Self::VerificationRequired { .. } => "verification_required",
            Self::VerificationResolved { .. } => "verification_resolved",
        }
    }
}
