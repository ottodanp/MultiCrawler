//! Frozen `Crawler Crate API (v1)` surface and query DTOs.
//!
//! Types are Tauri-independent and the entry points are wired to the SQLite
//! store, supervisor, and read-only query paths described in the crate README.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};
use url::Url;

use crate::Timestamp;
use crate::clock::now_timestamp;
use crate::config::{CrawlRunSpec, PatternKind, RunConfigSnapshot, RunSecrets};
use crate::error::CrawlError;
use crate::events::{DataKind, LogLevel, LogPage, RunEvent, RunSnapshot};
use crate::gate::RequestGate;
use crate::run::{EventEmitter, RunControl, VerificationCommand, emit_data_changed, emit_log};
use crate::store::{Store, open_read_connection, queries};
use crate::url_scope::{ScopeInfo, host_in_scope, scope_host_key};

/// One subdomain row for a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubdomainRecord {
    /// Hostname under the registrable domain.
    pub host: String,
    /// Whether this is the start host; the root host cannot be excluded.
    pub is_root: bool,
    /// Unique normalized in-scope URLs seen for this host.
    pub discovered_urls: u64,
    /// URLs whose page fetch or render completed.
    pub crawled_urls: u64,
    /// ISO-8601 UTC exclusion timestamp, or `null` while active.
    pub excluded_at: Option<Timestamp>,
}

/// Active and excluded subdomains for a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SubdomainList {
    /// Active subdomain records.
    pub active: Vec<SubdomainRecord>,
    /// Excluded subdomain records.
    pub excluded: Vec<SubdomainRecord>,
}

/// Kind of a recorded link edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    /// A navigable hyperlink extracted from a page.
    Link,
    /// An out-of-scope or excluded redirect target.
    Redirect,
}

impl LinkKind {
    /// Snake-case kind name matching the contract wire format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Redirect => "redirect",
        }
    }

    /// Parse a snake-case link kind.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "link" => Some(Self::Link),
            "redirect" => Some(Self::Redirect),
            _ => None,
        }
    }
}

/// Why an edge belongs to the excluded output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionReason {
    /// The source host is excluded.
    SourceHostExcluded,
    /// An in-domain target host is excluded.
    TargetHostExcluded,
    /// Both the source and target hosts are excluded.
    BothHostsExcluded,
}

impl ExclusionReason {
    /// Snake-case reason name matching the contract wire format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SourceHostExcluded => "source_host_excluded",
            Self::TargetHostExcluded => "target_host_excluded",
            Self::BothHostsExcluded => "both_hosts_excluded",
        }
    }

    /// Parse a snake-case exclusion reason.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "source_host_excluded" => Some(Self::SourceHostExcluded),
            "target_host_excluded" => Some(Self::TargetHostExcluded),
            "both_hosts_excluded" => Some(Self::BothHostsExcluded),
            _ => None,
        }
    }
}

/// Link output classification queried for a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LinkClassification {
    /// Active source and active in-domain target.
    #[default]
    Internal,
    /// Active source and target outside the registrable domain.
    External,
    /// Source or in-domain target host is excluded.
    Excluded,
}

/// One link edge row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkRow {
    /// Source page URL.
    pub source_url: String,
    /// Normalized target URL.
    pub target_url: String,
    /// Collapsed anchor text, or empty for redirects.
    pub anchor_text: String,
    /// Link or redirect edge.
    pub kind: LinkKind,
    /// Source hostname.
    pub source_host: String,
    /// Target hostname.
    pub target_host: String,
    /// Source page depth from the root.
    pub source_depth: u32,
    /// Exclusion reason for excluded rows, otherwise `null`.
    pub exclusion_reason: Option<ExclusionReason>,
}

/// One cursor page of link rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LinkPage {
    /// Link rows for this page.
    pub items: Vec<LinkRow>,
    /// Opaque cursor for the next page, or `None`.
    pub next_cursor: Option<String>,
}

/// Query for a run's link rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkQuery {
    /// Output classification to query.
    pub classification: LinkClassification,
    /// Optional search text over source, target, and anchor text.
    pub search: Option<String>,
    /// Opaque cursor from a previous page.
    pub cursor: Option<String>,
    /// Maximum rows to return.
    pub limit: usize,
}

impl LinkQuery {
    /// Default page size used when a caller does not choose one.
    pub const DEFAULT_LIMIT: usize = 100;

    /// Create a query for one link classification with default empty filters.
    #[must_use]
    pub fn new(classification: LinkClassification) -> Self {
        Self {
            classification,
            search: None,
            cursor: None,
            limit: Self::DEFAULT_LIMIT,
        }
    }
}

/// Scan coverage counters for flag matching.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ScanCoverage {
    /// Pages scanned.
    pub pages_scanned: u64,
    /// Pages scanned on a prefix because they exceeded the scan cap.
    pub pages_partial: u64,
    /// Binary or non-text pages skipped.
    pub non_text_skipped: u64,
    /// Pages whose scan failed.
    pub scan_failed: u64,
    /// Pages where matches exceeded a cap and were truncated.
    pub matches_truncated: u64,
}

/// One flag match row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchRow {
    /// Pattern set display name.
    pub pattern_set: String,
    /// Pattern string that matched.
    pub pattern: String,
    /// Pattern kind.
    pub kind: PatternKind,
    /// Page URL where the match was found.
    pub url: String,
    /// Host of the matched page.
    pub host: String,
    /// Raw matched text.
    #[serde(rename = "match")]
    pub r#match: String,
    /// Snippet with collapsed whitespace around the match.
    pub context: String,
}

/// One cursor page of flag matches with scan coverage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MatchPage {
    /// Match rows for this page.
    pub items: Vec<MatchRow>,
    /// Opaque cursor for the next page, or `None`.
    pub next_cursor: Option<String>,
    /// Scan coverage counters for the run.
    pub coverage: ScanCoverage,
}

/// Query for a run's flag matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchQuery {
    /// Optional pattern set name filter.
    pub pattern_set: Option<String>,
    /// Optional search text.
    pub search: Option<String>,
    /// Opaque cursor from a previous page.
    pub cursor: Option<String>,
    /// Maximum rows to return.
    pub limit: usize,
}

impl MatchQuery {
    /// Default page size used when a caller does not choose one.
    pub const DEFAULT_LIMIT: usize = 100;
}

impl Default for MatchQuery {
    fn default() -> Self {
        Self {
            pattern_set: None,
            search: None,
            cursor: None,
            limit: Self::DEFAULT_LIMIT,
        }
    }
}

/// Kind of a filesystem entry under `saved/` or `mirror/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// Regular file.
    File,
    /// Directory.
    Directory,
}

/// One file or directory entry in a run's output tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Entry name relative to the listed directory.
    pub name: String,
    /// File or directory kind.
    pub kind: FileKind,
    /// Size in bytes for files, `null` for directories.
    pub size_bytes: Option<u64>,
    /// Whether the entry belongs to an excluded host.
    pub excluded: bool,
}

/// Listing of one directory under `saved/` or `mirror/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FileListing {
    /// Listed directory relative to the run root.
    pub directory: String,
    /// Entries in the directory.
    pub entries: Vec<FileEntry>,
    /// Total committed files in the listing scope.
    pub total_files: u64,
    /// Total committed bytes in the listing scope.
    pub total_bytes: u64,
    /// Whether the requested directory is missing.
    pub missing: bool,
}

/// Crawler run entry points.
pub struct CrawlRun;

impl CrawlRun {
    /// Start a new run in an existing run directory.
    pub async fn start(
        run_dir: &Path,
        spec: CrawlRunSpec,
        secrets: RunSecrets,
        gate: Arc<RequestGate>,
        events: mpsc::Sender<RunEvent>,
    ) -> Result<CrawlHandle, CrawlError> {
        crate::run::start_run(run_dir, spec, secrets, gate, events).await
    }

    /// Resume a paused or interrupted run from durable state.
    ///
    /// Terminal runs (`cancelled`, `completed`, `completed_with_errors`,
    /// `failed`) are rejected with `InvalidStateTransition`. As an intentional
    /// KI-15 recovery side effect, if a terminal run's manifest/outputs are
    /// stale or missing, `resume` repairs them under the ownership lock before
    /// returning that rejection; `RunReader` itself never writes.
    pub async fn resume(
        run_dir: &Path,
        spec: CrawlRunSpec,
        secrets: RunSecrets,
        gate: Arc<RequestGate>,
        events: mpsc::Sender<RunEvent>,
    ) -> Result<CrawlHandle, CrawlError> {
        crate::run::resume_run(run_dir, spec, secrets, gate, events).await
    }
}

pub(crate) struct HandleInner {
    pub(crate) store: Store,
    pub(crate) run_id: crate::RunId,
    pub(crate) output_dir: PathBuf,
    pub(crate) completion: watch::Sender<Option<Result<(), CrawlError>>>,
    pub(crate) emitter: Arc<EventEmitter>,
    pub(crate) control: Arc<RunControl>,
}

/// Clonable control and live-query handle for an active run.
#[derive(Clone)]
pub struct CrawlHandle {
    pub(crate) inner: Arc<HandleInner>,
}

impl fmt::Debug for CrawlHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CrawlHandle")
            .field("run_id", &self.inner.run_id)
            .field("output_dir", &self.inner.output_dir)
            .finish_non_exhaustive()
    }
}

impl CrawlHandle {
    /// Pause the run by user request and return its updated snapshot.
    ///
    /// Equivalent to `pause_with_reason(PauseReason::User)`. A paused or
    /// interrupted run rejects this command because no active supervisor is
    /// running; `wait()` on a paused handle still resolves with its paused
    /// snapshot for compatibility with run monitors.
    pub async fn pause(&self) -> Result<RunSnapshot, CrawlError> {
        self.pause_with_reason(crate::events::PauseReason::User)
            .await
    }

    /// Pause an active run with an explicit pause reason and return its
    /// updated snapshot.
    ///
    /// Only `PauseReason::User` and `PauseReason::AppClose` are accepted from
    /// callers; `PauseReason::StorageError` is reserved for pauses triggered by
    /// internal storage failures and is rejected with `InvalidConfig`.
    /// Active queued/running/awaiting-verification runs are otherwise accepted;
    /// paused, interrupted, and terminal runs return `InvalidStateTransition`.
    pub async fn pause_with_reason(
        &self,
        reason: crate::events::PauseReason,
    ) -> Result<RunSnapshot, CrawlError> {
        if matches!(reason, crate::events::PauseReason::StorageError) {
            return Err(CrawlError::InvalidConfig {
                field: "pause_reason".to_owned(),
                message: "storage_error is reserved for internal storage failures".to_owned(),
            });
        }
        let snapshot = self.inner.store.snapshot()?;
        match snapshot.state {
            crate::RunState::Queued | crate::RunState::Running => {}
            crate::RunState::AwaitingVerification => {}
            crate::RunState::Paused => {
                return Err(CrawlError::InvalidStateTransition {
                    state: snapshot.state,
                    action: "pause an already paused run".to_owned(),
                });
            }
            crate::RunState::Interrupted => {
                return Err(CrawlError::InvalidStateTransition {
                    state: snapshot.state,
                    action: "pause an interrupted run while no supervisor is active".to_owned(),
                });
            }
            _ => {
                return Err(CrawlError::InvalidStateTransition {
                    state: snapshot.state,
                    action: "pause a terminal run".to_owned(),
                });
            }
        }
        self.inner.control.request_pause(reason);
        self.await_completion().await?;
        self.inner.store.snapshot()
    }

    /// Cancel the run, finalize partial outputs as cancelled, and return the snapshot.
    ///
    /// A handle whose supervisor already exited (paused/interrupted) performs
    /// an inactive cancellation under the run ownership lock. If a paused run
    /// was resumed through a new handle, use the new handle for controls.
    pub async fn cancel(&self) -> Result<RunSnapshot, CrawlError> {
        let snapshot = self.inner.store.snapshot()?;
        if snapshot.state.is_terminal() {
            return Err(CrawlError::InvalidStateTransition {
                state: snapshot.state,
                action: "cancel a terminal run".to_owned(),
            });
        }
        if matches!(
            snapshot.state,
            crate::RunState::Paused | crate::RunState::Interrupted
        ) {
            return crate::run::cancel_inactive_run(&self.inner).await;
        }
        self.inner.control.request_cancel();
        self.await_completion().await?;
        let snapshot = self.inner.store.snapshot()?;
        if matches!(
            snapshot.state,
            crate::RunState::Paused | crate::RunState::Interrupted
        ) {
            return crate::run::cancel_inactive_run(&self.inner).await;
        }
        Ok(snapshot)
    }

    /// Exclude one exact non-root host from the run.
    pub async fn exclude_subdomain(&self, host: &str) -> Result<SubdomainRecord, CrawlError> {
        let normalized = scope_host_key(host.trim());
        if normalized.is_empty() {
            return Err(CrawlError::InvalidConfig {
                field: "host".to_owned(),
                message: "host is required".to_owned(),
            });
        }
        let run = self.inner.store.load_run()?;
        let root_url = Url::parse(&run.root_url).map_err(|error| CrawlError::Storage {
            path: None,
            message: format!("stored root URL is invalid: {error}"),
        })?;
        let root_host = scope_host_key(root_url.host_str().unwrap_or_default());
        if normalized == root_host {
            return Err(CrawlError::InvalidConfig {
                field: "host".to_owned(),
                message: "the root host cannot be excluded".to_owned(),
            });
        }
        let scope_info = ScopeInfo {
            registrable_domain: run.registrable_domain.clone(),
            scope: run.scope,
        };
        if !host_in_scope(&scope_info, &normalized) {
            return Err(CrawlError::InvalidConfig {
                field: "host".to_owned(),
                message: "host is outside the run's registrable-domain scope".to_owned(),
            });
        }
        let pending_was_this_host = run
            .pending_verification
            .as_ref()
            .is_some_and(|pending| scope_host_key(&pending.host) == normalized);
        let active_supervisor = matches!(
            run.state,
            crate::RunState::Queued
                | crate::RunState::Running
                | crate::RunState::AwaitingVerification
        );
        let now = now_timestamp();
        let mut handled_rx = self.inner.control.subscribe();
        let outcome = self
            .inner
            .store
            .exclude_host(&normalized, &root_host, &now)
            .await?;
        self.inner.control.mark_host_excluded(&normalized);
        if pending_was_this_host && !active_supervisor {
            self.inner.control.mark_host_exclusion_handled(&normalized);
        }
        if pending_was_this_host && active_supervisor {
            // Wait for the supervisor acknowledgement after it closed any
            // visible verification browser and left awaiting_verification.
            let wait = async {
                loop {
                    if self.inner.control.is_host_exclusion_handled(&normalized) {
                        return;
                    }
                    if handled_rx.changed().await.is_err() {
                        return;
                    }
                }
            };
            tokio::time::timeout(std::time::Duration::from_secs(15), wait)
                .await
                .map_err(|_| CrawlError::Verification {
                    message: format!(
                        "timed out waiting for run supervisor to close verification for excluded host {normalized}"
                    ),
                })?;
        }
        let mut cleanup_errors = Vec::new();
        for pending in &outcome.pending_artifacts {
            // Delete the temp path before the final path so a concurrent
            // publish rename cannot leave an orphaned final file behind.
            if let Some(temp_path) = &pending.temp_path
                && let Err(error) = remove_pending_artifact(&self.inner.output_dir, temp_path)
            {
                cleanup_errors.push(format!("{temp_path}: {error}"));
            }
            if let Err(error) =
                remove_pending_artifact(&self.inner.output_dir, &pending.relative_path)
            {
                cleanup_errors.push(format!("{}: {error}", pending.relative_path));
            }
        }
        if outcome.already_excluded {
            // Idempotent repeat: still retry cleanup and refresh exports.
            for error in cleanup_errors {
                emit_log(
                    &self.inner.store,
                    &self.inner.emitter,
                    LogLevel::Warn,
                    format!("Failed to remove pending artifact for excluded host: {error}"),
                )
                .await?;
            }
            self.inner.store.export_snapshot().await?;
            return Ok(outcome.record);
        }
        emit_log(
            &self.inner.store,
            &self.inner.emitter,
            LogLevel::Info,
            format!("Excluded subdomain {normalized}"),
        )
        .await?;
        for error in cleanup_errors {
            emit_log(
                &self.inner.store,
                &self.inner.emitter,
                LogLevel::Warn,
                format!("Failed to remove pending artifact for excluded host: {error}"),
            )
            .await?;
        }
        self.inner.store.export_snapshot().await?;
        emit_data_changed(
            &self.inner.store,
            &self.inner.emitter,
            vec![
                DataKind::Subdomains,
                DataKind::Links,
                DataKind::Matches,
                DataKind::Files,
            ],
        )
        .await?;
        self.inner.emitter.flush_pending(&self.inner.store).await?;
        Ok(outcome.record)
    }

    /// Open the visible verification browser for the pending origin.
    pub async fn begin_verification(&self) -> Result<(), CrawlError> {
        self.send_verification_command(VerificationCommand::Begin, "begin verification")
            .await
    }

    /// Harvest cookies and user agent, close the browser, and retry the URL.
    pub async fn complete_verification(&self) -> Result<(), CrawlError> {
        self.send_verification_command(VerificationCommand::Complete, "complete verification")
            .await
    }

    /// Close the visible browser and block the pending origin for this run.
    pub async fn skip_verification(&self) -> Result<(), CrawlError> {
        self.send_verification_command(VerificationCommand::Skip, "skip verification")
            .await
    }

    async fn send_verification_command(
        &self,
        command: VerificationCommand,
        action: &'static str,
    ) -> Result<(), CrawlError> {
        let epoch = self.inner.control.verification_epoch();
        let snapshot = self.inner.store.snapshot()?;
        if snapshot.state != crate::RunState::AwaitingVerification {
            return Err(CrawlError::InvalidStateTransition {
                state: snapshot.state,
                action: action.to_owned(),
            });
        }
        let Some(expected) = snapshot.pending_verification.clone() else {
            return Err(CrawlError::InvalidStateTransition {
                state: snapshot.state,
                action: format!("{action} without a pending verification record"),
            });
        };
        let (responder, response) = oneshot::channel();
        self.inner
            .control
            .request_verification(command, expected, epoch, responder)?;
        response.await.map_err(|_| CrawlError::Verification {
            message: "verification command was dropped without a result".to_owned(),
        })?
    }

    /// Return the current run snapshot.
    pub async fn snapshot(&self) -> Result<RunSnapshot, CrawlError> {
        self.inner.store.snapshot()
    }

    /// Wait for the run supervisor to end and return the persisted snapshot.
    ///
    /// The supervisor ends for terminal runs and for paused runs; a paused
    /// run's `wait()` returns its `paused` snapshot rather than blocking until
    /// a resume creates a new handle. Old handles after resume do not control
    /// the new supervisor.
    pub async fn wait(&self) -> Result<RunSnapshot, CrawlError> {
        self.await_completion().await?;
        self.inner.store.snapshot()
    }

    async fn await_completion(&self) -> Result<(), CrawlError> {
        let mut receiver = self.inner.completion.subscribe();
        receiver
            .wait_for(|value| value.is_some())
            .await
            .map_err(|_| CrawlError::Storage {
                path: Some(self.inner.store.db_path().to_path_buf()),
                message: "run supervisor ended without a result".to_owned(),
            })?
            .clone()
            .unwrap_or_else(|| {
                Err(CrawlError::Storage {
                    path: Some(self.inner.store.db_path().to_path_buf()),
                    message: "run supervisor ended without a result".to_owned(),
                })
            })
    }

    /// Return the run's configuration snapshot.
    pub async fn config(&self) -> Result<RunConfigSnapshot, CrawlError> {
        self.inner.store.config()
    }

    /// Return active and excluded subdomain records.
    pub async fn subdomains(&self) -> Result<SubdomainList, CrawlError> {
        self.inner.store.subdomains()
    }

    /// Query link rows for a classification.
    pub async fn links(&self, query: LinkQuery) -> Result<LinkPage, CrawlError> {
        self.inner.store.query_links(query)
    }

    /// Query flag matches and scan coverage.
    pub async fn matches(&self, query: MatchQuery) -> Result<MatchPage, CrawlError> {
        self.inner.store.query_matches(query)
    }

    /// List committed files under `saved/` or `mirror/`.
    pub async fn files(&self, directory: Option<&str>) -> Result<FileListing, CrawlError> {
        self.inner.store.list_files(directory)
    }

    /// Query persisted run logs oldest-to-newest within a cursor page.
    pub async fn logs(&self, cursor: Option<&str>, limit: usize) -> Result<LogPage, CrawlError> {
        self.inner.store.list_logs(cursor, limit)
    }
}

fn remove_pending_artifact(run_dir: &Path, relative_path: &str) -> Result<(), CrawlError> {
    crate::outputs::safe_fs::remove_relative_file(run_dir, relative_path)
}

/// Read-only access to a run directory's `run.db` without an active supervisor.
#[derive(Debug, Clone)]
pub struct RunReader {
    run_dir: PathBuf,
    db_path: PathBuf,
}

impl RunReader {
    /// Open a run directory for read-only queries.
    pub fn open(run_dir: &Path) -> Result<Self, CrawlError> {
        crate::run_dir::validate_run_dir(run_dir)?;
        let db_path = crate::run_dir::database_path(run_dir);
        if !db_path.is_file() {
            return Err(CrawlError::NotFound {
                message: format!("run database does not exist: {}", db_path.display()),
            });
        }
        let connection = open_read_connection(&db_path)?;
        queries::load_run(&connection)?;
        Ok(Self {
            run_dir: run_dir.to_path_buf(),
            db_path,
        })
    }

    /// Return the persisted run snapshot augmented with in-process live
    /// telemetry when this process owns or recently ran the run.
    pub fn snapshot(&self) -> Result<RunSnapshot, CrawlError> {
        let connection = open_read_connection(&self.db_path)?;
        let (mut snapshot, run_id, created_at) =
            queries::load_run_snapshot_with_identity(&connection)?;
        crate::metrics::apply_run_metrics(
            &self.run_dir,
            &run_id,
            &created_at,
            &mut snapshot.progress,
        );
        Ok(snapshot)
    }

    /// Return the persisted configuration snapshot.
    pub fn config(&self) -> Result<RunConfigSnapshot, CrawlError> {
        let connection = open_read_connection(&self.db_path)?;
        queries::load_run(&connection).map(|run| run.config)
    }

    /// Return persisted active and excluded subdomain records.
    pub fn subdomains(&self) -> Result<SubdomainList, CrawlError> {
        let connection = open_read_connection(&self.db_path)?;
        queries::load_subdomains(&connection)
    }

    /// Query persisted link rows.
    pub fn links(&self, query: LinkQuery) -> Result<LinkPage, CrawlError> {
        let connection = open_read_connection(&self.db_path)?;
        queries::query_links(&connection, &query)
    }

    /// Query persisted flag matches and scan coverage.
    pub fn matches(&self, query: MatchQuery) -> Result<MatchPage, CrawlError> {
        let connection = open_read_connection(&self.db_path)?;
        queries::query_matches(&connection, &query)
    }

    /// List committed files under `saved/` or `mirror/`.
    pub fn files(&self, directory: Option<&str>) -> Result<FileListing, CrawlError> {
        let connection = open_read_connection(&self.db_path)?;
        crate::outputs::files::list_files(&self.run_dir, &connection, directory)
    }

    /// Query persisted run logs oldest-to-newest within a cursor page.
    pub fn logs(&self, cursor: Option<&str>, limit: usize) -> Result<LogPage, CrawlError> {
        let connection = open_read_connection(&self.db_path)?;
        queries::list_logs(&connection, cursor, limit)
    }
}
