//! Per-run SQLite store backed by a single writer actor and short-lived readers.

pub mod queries;
pub mod schema;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;

use rusqlite::{Connection, OpenFlags};
use tokio::sync::{mpsc, oneshot};

use crate::api::{
    FileListing, LinkPage, LinkQuery, LinkRow, MatchPage, MatchQuery, SubdomainList,
    SubdomainRecord,
};
use crate::clock::now_timestamp;
use crate::config::{RunConfigSnapshot, RunSecrets};
use crate::error::CrawlError;
use crate::events::{LogLevel, LogPage, PauseReason, RunSnapshot, RunState};
use crate::metrics::RunMetrics;

pub use queries::{
    ArtifactFile, ArtifactPath, AttemptRecord, CachedRobots, ClaimedUrl, CommitOutcome,
    CommitPageResult, DiscoveredItem, DiscoveryDisposition, ExcludeHostOutcome, FinalPageAccount,
    NewRun, OriginVerificationState, PageCommitData, PendingArtifact, PendingArtifactOutcome,
    RobotsOutcome, ScanInsert, SessionMetadata, StoredRun, UrlCompletion, UrlKind, load_run,
    load_run_snapshot, max_event_seq, run_progress,
};

type WriteJob = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

struct WriteMessage {
    job: WriteJob,
}

struct StoreInner {
    run_dir: PathBuf,
    db_path: PathBuf,
    writer_tx: Mutex<Option<mpsc::UnboundedSender<WriteMessage>>>,
    writer_thread: Mutex<Option<JoinHandle<()>>>,
    export_lock: tokio::sync::Mutex<()>,
    redaction_values: RwLock<Vec<String>>,
    short_redaction_values: RwLock<Vec<String>>,
    metrics: RwLock<Option<Arc<RunMetrics>>>,
}

impl Drop for StoreInner {
    fn drop(&mut self) {
        if let Ok(mut tx) = self.writer_tx.lock() {
            tx.take();
        }
        if let Ok(mut thread) = self.writer_thread.lock()
            && let Some(handle) = thread.take()
        {
            let _ = handle.join();
        }
    }
}

/// Cloneable handle to a run database and its writer actor.
#[derive(Clone)]
pub struct Store {
    inner: Arc<StoreInner>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("db_path", &self.inner.db_path)
            .finish_non_exhaustive()
    }
}

impl Store {
    /// Open or create a run database at `db_path` and start its writer actor.
    ///
    /// The parent directory must already exist and be writable.
    pub fn open(db_path: &Path) -> Result<Self, CrawlError> {
        let db_path = db_path.to_path_buf();
        let run_dir = db_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        if db_path.exists() {
            let metadata = std::fs::metadata(&db_path).map_err(|error| CrawlError::Storage {
                path: Some(db_path.clone()),
                message: error.to_string(),
            })?;
            if metadata.permissions().readonly() {
                return Err(CrawlError::Storage {
                    path: Some(db_path),
                    message: "run database is read-only".to_owned(),
                });
            }
            std::fs::OpenOptions::new()
                .write(true)
                .open(&db_path)
                .map_err(|error| CrawlError::Storage {
                    path: Some(db_path.clone()),
                    message: error.to_string(),
                })?;
        }
        let mut connection = Connection::open(&db_path).map_err(|error| CrawlError::Storage {
            path: Some(db_path.clone()),
            message: error.to_string(),
        })?;
        schema::configure_writer(&connection, &db_path)?;
        schema::migrate(&mut connection, &db_path)?;

        let (sender, mut receiver) = mpsc::unbounded_channel::<WriteMessage>();
        let thread = std::thread::Builder::new()
            .name("mc-run-db-writer".to_owned())
            .spawn(move || {
                while let Some(message) = receiver.blocking_recv() {
                    let job = message.job;
                    (job)(&mut connection);
                }
            })
            .map_err(|error| CrawlError::Storage {
                path: Some(db_path.clone()),
                message: format!("failed to start run database writer: {error}"),
            })?;

        Ok(Self {
            inner: Arc::new(StoreInner {
                run_dir,
                db_path,
                writer_tx: Mutex::new(Some(sender)),
                writer_thread: Mutex::new(Some(thread)),
                export_lock: tokio::sync::Mutex::new(()),
                redaction_values: RwLock::new(Vec::new()),
                short_redaction_values: RwLock::new(Vec::new()),
                metrics: RwLock::new(None),
            }),
        })
    }

    /// Open or create `run.db` inside an existing run directory.
    pub fn open_in_run_dir(run_dir: &Path) -> Result<Self, CrawlError> {
        crate::run_dir::validate_run_dir(run_dir)?;
        crate::run_dir::create_run_layout(run_dir)?;
        Self::open(&crate::run_dir::database_path(run_dir))
    }

    /// Database file path.
    #[must_use]
    pub fn db_path(&self) -> &Path {
        &self.inner.db_path
    }

    /// Run directory containing the database.
    #[must_use]
    pub fn run_dir(&self) -> &Path {
        &self.inner.run_dir
    }

    /// Execute a write job on the single writer connection.
    pub async fn write<T, F>(&self, job: F) -> Result<T, CrawlError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, CrawlError> + Send + 'static,
    {
        let (response_tx, response_rx) = oneshot::channel();
        let message = WriteMessage {
            job: Box::new(move |connection| {
                let result = job(connection);
                let _ = response_tx.send(result);
            }),
        };
        {
            let sender = self
                .inner
                .writer_tx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(sender) = sender.as_ref() else {
                return Err(self.storage_error("run database writer is closed"));
            };
            sender
                .send(message)
                .map_err(|_| self.storage_error("run database writer stopped"))?;
        }
        match response_rx.await {
            Ok(result) => result.map_err(|error| self.attach_path(error)),
            Err(_) => Err(self.storage_error("run database writer dropped its response")),
        }
    }

    /// Run a read-only query on a short-lived connection.
    pub fn read<T, F>(&self, query: F) -> Result<T, CrawlError>
    where
        F: FnOnce(&Connection) -> Result<T, CrawlError>,
    {
        let connection = open_read_connection(&self.inner.db_path)?;
        query(&connection).map_err(|error| self.attach_path(error))
    }

    /// Store secret values that must be redacted from appended log messages.
    pub fn set_redaction_values(&self, values: Vec<String>) {
        if let Ok(mut current) = self.inner.redaction_values.write() {
            current.clear();
            current.extend(
                values
                    .into_iter()
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty()),
            );
        }
        if let Ok(mut short) = self.inner.short_redaction_values.write() {
            short.clear();
        }
    }

    /// Add more secret values (for example harvested cookie values) to the
    /// redaction set without replacing imported-cookie redactions.
    pub fn add_redaction_values(&self, values: Vec<String>) {
        if let Ok(mut current) = self.inner.redaction_values.write() {
            for value in values {
                let trimmed = value.trim().to_owned();
                if !trimmed.is_empty() && !current.contains(&trimmed) {
                    current.push(trimmed);
                }
            }
        }
    }

    /// Add short secret values scrubbed only in secret/header/cookie contexts.
    pub fn add_short_redaction_values(&self, values: Vec<String>) {
        if let Ok(mut current) = self.inner.short_redaction_values.write() {
            for value in values {
                let trimmed = value.trim().to_owned();
                if !trimmed.is_empty() && !current.contains(&trimmed) {
                    current.push(trimmed);
                }
            }
        }
    }

    /// Add grouped cookie redaction rules from imported or harvested cookies.
    pub(crate) fn add_cookie_redaction(&self, redaction: crate::cookies::CookieRedaction) {
        self.add_redaction_values(redaction.global);
        self.add_short_redaction_values(redaction.short);
    }

    /// Redact any known secret values and sensitive header lines from text.
    #[must_use]
    pub fn redact_text(&self, message: &str) -> String {
        let values = self
            .inner
            .redaction_values
            .read()
            .map(|values| values.clone())
            .unwrap_or_default();
        let short = self
            .inner
            .short_redaction_values
            .read()
            .map(|values| values.clone())
            .unwrap_or_default();
        crate::cookies::redact_sensitive_text_with_short(message, &values, &short)
    }

    /// Convenience helper deriving redaction values from in-memory run secrets.
    pub fn set_redaction_secrets(&self, secrets: &RunSecrets) {
        self.set_redaction_values(Vec::new());
        self.add_cookie_redaction(crate::cookies::secret_redaction(secrets));
    }

    /// Initialize the run row and queue the seed URL.
    pub async fn initialize_run(&self, new: NewRun) -> Result<(), CrawlError> {
        self.write(move |connection| queries::initialize_run(connection, &new))
            .await
    }

    /// Insert a queued URL row.
    pub async fn insert_url(
        &self,
        original_url: &str,
        canonical_url: &str,
        host: &str,
        depth: u32,
    ) -> Result<String, CrawlError> {
        let original_url = original_url.to_owned();
        let canonical_url = canonical_url.to_owned();
        let host = host.to_owned();
        self.write(move |connection| {
            queries::insert_url(
                connection,
                &original_url,
                &canonical_url,
                &host,
                depth,
                &now_timestamp(),
            )
        })
        .await
    }

    /// Claim the next eligible URL under a lease.
    pub async fn claim_next_url(
        &self,
        lease_token: &str,
        now: &str,
        lease_expires_at: &str,
    ) -> Result<Option<ClaimedUrl>, CrawlError> {
        let lease_token = lease_token.to_owned();
        let now = now.to_owned();
        let lease_expires_at = lease_expires_at.to_owned();
        self.write(move |connection| {
            queries::claim_next_url(connection, &lease_token, &now, &lease_expires_at)
        })
        .await
    }

    /// Claim the next page URL using BFS depth + host rotation.
    pub async fn claim_next_url_fair(
        &self,
        lease_token: &str,
        now: &str,
        lease_expires_at: &str,
        after_host: &str,
        after_depth: u32,
    ) -> Result<Option<ClaimedUrl>, CrawlError> {
        let lease_token = lease_token.to_owned();
        let now = now.to_owned();
        let lease_expires_at = lease_expires_at.to_owned();
        let after_host = after_host.to_owned();
        self.write(move |connection| {
            queries::claim_next_url_fair(
                connection,
                &lease_token,
                &now,
                &lease_expires_at,
                &after_host,
                after_depth,
            )
        })
        .await
    }

    /// Claim the next eligible asset URL under a lease.
    pub async fn claim_next_asset(
        &self,
        lease_token: &str,
        now: &str,
        lease_expires_at: &str,
    ) -> Result<Option<ClaimedUrl>, CrawlError> {
        let lease_token = lease_token.to_owned();
        let now = now.to_owned();
        let lease_expires_at = lease_expires_at.to_owned();
        self.write(move |connection| {
            queries::claim_next_asset(connection, &lease_token, &now, &lease_expires_at)
        })
        .await
    }

    /// Park a claimed URL back to the queue with a durable cooldown timestamp.
    pub async fn park_url_claim(
        &self,
        url_key: &str,
        lease_token: &str,
        next_attempt_at: &str,
        now: &str,
    ) -> Result<bool, CrawlError> {
        let url_key = url_key.to_owned();
        let lease_token = lease_token.to_owned();
        let next_attempt_at = next_attempt_at.to_owned();
        let now = now.to_owned();
        self.write(move |connection| {
            queries::park_url_fenced(connection, &url_key, &lease_token, &next_attempt_at, &now)
        })
        .await
    }

    /// Requeue orphaned in-flight URLs (used by pause and crash recovery).
    pub async fn requeue_in_flight(&self, now: &str) -> Result<u64, CrawlError> {
        let now = now.to_owned();
        self.write(move |connection| queries::requeue_in_flight(connection, &now))
            .await
    }

    /// Earliest future parked retry timestamp among queued URLs.
    pub fn next_parked_at(
        &self,
        include_assets: bool,
    ) -> Result<Option<crate::Timestamp>, CrawlError> {
        self.read(move |connection| queries::next_parked_at(connection, include_assets))
    }

    /// Pending artifact paths to clean up during crash recovery.
    pub fn pending_artifact_paths(&self) -> Result<Vec<queries::ArtifactPath>, CrawlError> {
        self.read(queries::load_pending_artifact_paths)
    }

    /// Pending artifact rows including artifact IDs for retry-safe cleanup.
    pub(crate) fn pending_artifact_cleanup_rows(
        &self,
    ) -> Result<Vec<(String, queries::ArtifactPath)>, CrawlError> {
        self.read(queries::load_pending_artifact_cleanup_rows)
    }

    /// Claim the URL bound to a verification retry when it is due.
    pub async fn claim_url_by_key_fenced(
        &self,
        url_key: &str,
        lease_token: &str,
        now: &str,
        lease_expires_at: &str,
    ) -> Result<Option<ClaimedUrl>, CrawlError> {
        let url_key = url_key.to_owned();
        let lease_token = lease_token.to_owned();
        let now = now.to_owned();
        let lease_expires_at = lease_expires_at.to_owned();
        self.write(move |connection| {
            queries::claim_url_by_key_fenced(
                connection,
                &url_key,
                &lease_token,
                &now,
                &lease_expires_at,
            )
        })
        .await
    }

    /// Read a URL's state and next-attempt time for verification recovery.
    pub fn url_claim_schedule(
        &self,
        url_key: &str,
    ) -> Result<Option<(String, Option<String>)>, CrawlError> {
        let url_key = url_key.to_owned();
        self.read(move |connection| queries::url_claim_schedule(connection, &url_key))
    }

    /// Find a queued or in-flight URL for a verification origin.
    pub fn find_url_for_origin(
        &self,
        origin: &str,
    ) -> Result<Option<(String, String)>, CrawlError> {
        let origin = origin.to_owned();
        self.read(move |connection| queries::find_url_for_origin(connection, &origin))
    }

    /// Mark pending artifacts removed after crash cleanup.
    pub async fn mark_pending_artifacts_removed(&self) -> Result<u64, CrawlError> {
        self.write(|connection| queries::mark_pending_artifacts_removed(connection))
            .await
    }

    /// Latest persisted timestamps for rate-limited high-frequency events.
    pub(crate) fn latest_rate_event_times(
        &self,
    ) -> Result<(Option<String>, Option<String>), CrawlError> {
        self.read(queries::latest_rate_event_times)
    }

    /// Load distinct HTTP origins present in the URL frontier.
    pub fn distinct_origins(&self) -> Result<Vec<String>, CrawlError> {
        self.read(queries::load_distinct_origins)
    }

    /// Load all persisted per-origin verification states.
    pub fn origin_verifications(
        &self,
    ) -> Result<Vec<queries::OriginVerificationState>, CrawlError> {
        self.read(queries::load_origin_verifications)
    }

    /// Complete a claimed URL if its lease token still matches.
    pub async fn complete_url_claim(
        &self,
        url_key: &str,
        lease_token: &str,
        completion: UrlCompletion,
        now: &str,
    ) -> Result<bool, CrawlError> {
        let url_key = url_key.to_owned();
        let lease_token = lease_token.to_owned();
        let now = now.to_owned();
        self.write(move |connection| {
            queries::complete_url_fenced(connection, &url_key, &lease_token, &completion, &now)
        })
        .await
    }

    /// Fail a claimed URL if its lease token still matches.
    pub async fn fail_url_claim(
        &self,
        url_key: &str,
        lease_token: &str,
        error: &str,
        http_status: Option<u16>,
        now: &str,
    ) -> Result<bool, CrawlError> {
        let url_key = url_key.to_owned();
        let lease_token = lease_token.to_owned();
        let error = error.to_owned();
        let now = now.to_owned();
        self.write(move |connection| {
            queries::fail_url_fenced(
                connection,
                &url_key,
                &lease_token,
                &error,
                http_status,
                &now,
            )
        })
        .await
    }

    /// Skip a claimed URL if its lease token still matches.
    pub async fn skip_url_claim(
        &self,
        url_key: &str,
        lease_token: &str,
        reason: &str,
        now: &str,
    ) -> Result<bool, CrawlError> {
        let url_key = url_key.to_owned();
        let lease_token = lease_token.to_owned();
        let reason = reason.to_owned();
        let now = now.to_owned();
        self.write(move |connection| {
            queries::skip_url_fenced(connection, &url_key, &lease_token, &reason, &now)
        })
        .await
    }

    /// Release a claimed URL back to queued if its lease token still matches.
    pub async fn release_url_claim(
        &self,
        url_key: &str,
        lease_token: &str,
        now: &str,
    ) -> Result<bool, CrawlError> {
        let url_key = url_key.to_owned();
        let lease_token = lease_token.to_owned();
        let now = now.to_owned();
        self.write(move |connection| {
            queries::release_url_fenced(connection, &url_key, &lease_token, &now)
        })
        .await
    }

    /// Commit a fenced page completion, link edges, and discovered URLs atomically.
    pub async fn commit_page_result(
        &self,
        data: PageCommitData,
    ) -> Result<CommitPageResult, CrawlError> {
        let hook_context = self.run_dir().display().to_string();
        crate::test_hooks::point("commit", &hook_context)?;
        self.write(move |connection| queries::commit_page_result(connection, &data))
            .await
    }

    /// Verify that the run database accepts a write transaction.
    pub async fn verify_writable(&self) -> Result<(), CrawlError> {
        self.write(|connection| {
            connection
                .execute_batch("BEGIN IMMEDIATE; ROLLBACK;")
                .map_err(queries::storage_error)
        })
        .await
    }

    /// Record one HTTP attempt if the lease still matches.
    pub async fn record_attempt(&self, record: AttemptRecord) -> Result<Option<u32>, CrawlError> {
        self.write(move |connection| queries::record_attempt(connection, &record))
            .await
    }

    /// Insert a link edge.
    pub async fn insert_link(&self, link: LinkRow) -> Result<(), CrawlError> {
        self.write(move |connection| queries::insert_link_row(connection, &link))
            .await
    }

    /// Whether an internal redirect chain from `current_url` reaches `ancestor_url`.
    pub fn redirect_chain_contains(
        &self,
        ancestor_url: &str,
        current_url: &str,
    ) -> Result<bool, CrawlError> {
        let ancestor_url = ancestor_url.to_owned();
        let current_url = current_url.to_owned();
        self.read(move |connection| {
            queries::redirect_chain_contains(connection, &ancestor_url, &current_url)
        })
    }

    /// Load all raw link edges.
    pub fn links_all(&self) -> Result<Vec<LinkRow>, CrawlError> {
        self.read(queries::load_links)
    }

    /// Load all link edges classified under current exclusion policy.
    pub fn links_classified(&self) -> Result<Vec<LinkRow>, CrawlError> {
        self.read(queries::load_classified_links)
    }

    /// Cursor-page classified links with search.
    pub fn query_links(&self, query: LinkQuery) -> Result<LinkPage, CrawlError> {
        self.read(move |connection| queries::query_links(connection, &query))
    }

    /// Cursor-page active flag matches with filters, search, and scan coverage.
    pub fn query_matches(&self, query: MatchQuery) -> Result<MatchPage, CrawlError> {
        self.read(move |connection| queries::query_matches(connection, &query))
    }

    /// Load active and excluded subdomain records.
    pub fn subdomains(&self) -> Result<SubdomainList, CrawlError> {
        self.read(queries::load_subdomains)
    }

    /// Load one subdomain record.
    pub fn subdomain_record(
        &self,
        host: &str,
        root_host: &str,
    ) -> Result<SubdomainRecord, CrawlError> {
        let host = host.to_owned();
        let root_host = root_host.to_owned();
        self.read(move |connection| queries::load_subdomain_record(connection, &host, &root_host))
    }

    /// Exclude one exact host in a single transaction.
    pub async fn exclude_host(
        &self,
        host: &str,
        root_host: &str,
        now: &str,
    ) -> Result<ExcludeHostOutcome, CrawlError> {
        let host = host.to_owned();
        let root_host = root_host.to_owned();
        let now = now.to_owned();
        self.write(move |connection| queries::exclude_host(connection, &host, &root_host, &now))
            .await
    }

    /// Return whether a host is currently excluded.
    pub fn is_host_excluded(&self, host: &str) -> Result<bool, CrawlError> {
        let host = host.to_owned();
        self.read(move |connection| queries::is_host_excluded(connection, &host))
    }

    /// Load cached robots rules for an origin.
    pub fn cached_robots(&self, origin: &str) -> Result<Option<CachedRobots>, CrawlError> {
        let origin = origin.to_owned();
        self.read(move |connection| queries::get_robots_cache(connection, &origin))
    }

    /// Cache robots rules for an origin.
    pub async fn cache_robots(&self, cached: CachedRobots) -> Result<(), CrawlError> {
        self.write(move |connection| queries::upsert_robots_cache(connection, &cached))
            .await
    }

    /// Load committed artifact metadata for manifest generation.
    pub fn committed_artifacts(&self) -> Result<Vec<ArtifactFile>, CrawlError> {
        self.read(queries::load_committed_artifacts)
    }

    /// Reserve a collision-free mirror path for a URL and artifact kind.
    pub async fn reserve_mirror_path(
        &self,
        url_key: &str,
        kind: &str,
        url: &str,
        host: &str,
        base_relative: &str,
    ) -> Result<String, CrawlError> {
        let url_key = url_key.to_owned();
        let kind = kind.to_owned();
        let url = url.to_owned();
        let host = host.to_owned();
        let base_relative = base_relative.to_owned();
        let now = now_timestamp();
        self.write(move |connection| {
            queries::reserve_mirror_path(
                connection,
                &url_key,
                &kind,
                &url,
                &host,
                &base_relative,
                &now,
            )
        })
        .await
    }

    /// Insert a pending artifact row under the claim's lease.
    pub async fn begin_pending_artifact(
        &self,
        pending: PendingArtifact,
    ) -> Result<PendingArtifactOutcome, CrawlError> {
        self.write(move |connection| queries::begin_pending_artifact(connection, &pending))
            .await
    }

    /// Whether a claim is still owned by the supplied lease token.
    pub fn claim_is_owned(&self, url_key: &str, lease_token: &str) -> Result<bool, CrawlError> {
        let url_key = url_key.to_owned();
        let lease_token = lease_token.to_owned();
        self.read(move |connection| queries::claim_is_owned(connection, &url_key, &lease_token))
    }

    /// Mark a pending artifact row removed after a fenced or excluded publish.
    pub async fn mark_artifact_removed(&self, artifact_id: &str) -> Result<bool, CrawlError> {
        let artifact_id = artifact_id.to_owned();
        self.write(move |connection| queries::mark_artifact_removed(connection, &artifact_id))
            .await
    }

    /// List committed files under `saved/`, `mirror/`, or a safe subdirectory.
    pub fn list_files(&self, directory: Option<&str>) -> Result<FileListing, CrawlError> {
        let directory = directory.map(str::to_owned);
        let run_dir = self.run_dir().to_path_buf();
        self.read(move |connection| {
            crate::outputs::files::list_files(&run_dir, connection, directory.as_deref())
        })
    }

    /// Count URLs skipped with a specific reason.
    pub fn count_skipped_reason(&self, reason: &str) -> Result<u64, CrawlError> {
        let reason = reason.to_owned();
        self.read(move |connection| queries::count_skipped_reason(connection, &reason))
    }

    /// Append a redacted log entry and return the persisted entry.
    pub async fn append_log(
        &self,
        level: LogLevel,
        message: &str,
    ) -> Result<crate::events::LogEntry, CrawlError> {
        let redacted = self.redact_text(message);
        let at = now_timestamp();
        self.write(move |connection| queries::append_log(connection, level, &redacted, &at))
            .await
    }

    /// Cursor-page persisted logs.
    pub fn list_logs(&self, cursor: Option<&str>, limit: usize) -> Result<LogPage, CrawlError> {
        let cursor = cursor.map(str::to_owned);
        self.read(move |connection| queries::list_logs(connection, cursor.as_deref(), limit))
    }

    /// Load stored run metadata and config snapshot.
    pub fn load_run(&self) -> Result<StoredRun, CrawlError> {
        self.read(queries::load_run)
    }

    /// Attach the live telemetry object for this run.
    pub(crate) fn attach_metrics(&self, metrics: Arc<RunMetrics>) {
        if let Ok(mut guard) = self.inner.metrics.write() {
            *guard = Some(metrics);
        }
    }

    /// Live telemetry object for this run, when attached.
    pub(crate) fn metrics(&self) -> Option<Arc<RunMetrics>> {
        self.inner
            .metrics
            .read()
            .ok()
            .and_then(|guard| guard.clone())
    }

    /// Load the run snapshot with live counters.
    pub fn snapshot(&self) -> Result<RunSnapshot, CrawlError> {
        let mut snapshot = self.read(queries::load_run_snapshot)?;
        if let Some(metrics) = self.metrics() {
            metrics.apply_to_progress(&mut snapshot.progress);
        }
        Ok(snapshot)
    }

    /// Load the frozen configuration snapshot.
    pub fn config(&self) -> Result<RunConfigSnapshot, CrawlError> {
        self.load_run().map(|run| run.config)
    }

    /// Persist one run event.
    pub async fn record_event(
        &self,
        seq: u64,
        at: &str,
        kind: &str,
        payload: &str,
    ) -> Result<(), CrawlError> {
        let at = at.to_owned();
        let kind = kind.to_owned();
        let payload = payload.to_owned();
        self.write(move |connection| queries::record_event(connection, seq, &at, &kind, &payload))
            .await
    }

    /// Highest persisted run event sequence number.
    pub fn max_event_seq(&self) -> Result<u64, CrawlError> {
        self.read(queries::max_event_seq)
    }

    /// Update lifecycle state and timestamps.
    pub async fn set_state(
        &self,
        state: RunState,
        pause_reason: Option<PauseReason>,
        error_summary: Option<String>,
        at: &str,
    ) -> Result<(), CrawlError> {
        let at = at.to_owned();
        let error_summary = error_summary.map(|summary| self.redact_text(&summary));
        self.write(move |connection| {
            queries::set_run_state(
                connection,
                state,
                pause_reason,
                error_summary.as_deref(),
                &at,
            )
        })
        .await
    }

    /// Persist or clear the run's pending verification record.
    ///
    /// Clears any previously stored verification retry trigger binding.
    pub async fn set_pending_verification(
        &self,
        pending: Option<crate::events::PendingVerification>,
    ) -> Result<(), CrawlError> {
        self.write(move |connection| {
            queries::set_pending_verification(connection, pending.as_ref())
        })
        .await
    }

    /// Persist a pending verification record together with its triggering URL.
    pub(crate) async fn set_pending_verification_with_trigger(
        &self,
        pending: Option<crate::events::PendingVerification>,
        trigger_url_key: Option<String>,
        trigger_url: Option<String>,
    ) -> Result<(), CrawlError> {
        self.write(move |connection| {
            queries::set_pending_verification_with_trigger(
                connection,
                pending.as_ref(),
                trigger_url_key.as_deref(),
                trigger_url.as_deref(),
            )
        })
        .await
    }

    /// Load persisted challenge state for one origin.
    pub fn load_origin_verification(
        &self,
        origin: &str,
    ) -> Result<Option<OriginVerificationState>, CrawlError> {
        let origin = origin.to_owned();
        self.read(move |connection| queries::load_origin_verification(connection, &origin))
    }

    /// Persist challenge state for one origin.
    pub async fn set_origin_verification(
        &self,
        state: OriginVerificationState,
        at: &str,
    ) -> Result<(), CrawlError> {
        let at = at.to_owned();
        self.write(move |connection| queries::upsert_origin_verification(connection, &state, &at))
            .await
    }

    /// Skip queued and in-flight URLs belonging to one origin.
    pub async fn skip_origin_queued_urls(
        &self,
        origin: &str,
        host: &str,
        reason: &str,
        now: &str,
    ) -> Result<u64, CrawlError> {
        let origin = origin.to_owned();
        let host = host.to_owned();
        let reason = reason.to_owned();
        let now = now.to_owned();
        self.write(move |connection| {
            queries::skip_origin_queued_urls(connection, &origin, &host, &reason, &now)
        })
        .await
    }

    /// Persist secret-free browser session metadata.
    pub async fn set_session_metadata(&self, metadata: SessionMetadata) -> Result<(), CrawlError> {
        self.write(move |connection| queries::set_session_metadata(connection, &metadata))
            .await
    }

    /// Load secret-free browser session metadata.
    pub fn session_metadata(&self) -> Result<SessionMetadata, CrawlError> {
        self.read(queries::load_session_metadata)
    }

    /// Update manifest export generation.
    pub async fn set_export_generation(&self, generation: u64) -> Result<(), CrawlError> {
        self.write(move |connection| queries::set_export_generation(connection, generation))
            .await
    }

    /// Record the detected browser version label.
    pub async fn set_browser_version(&self, version: Option<String>) -> Result<(), CrawlError> {
        self.write(move |connection| queries::set_browser_version(connection, version.as_deref()))
            .await
    }

    pub(crate) fn export_lock(&self) -> &tokio::sync::Mutex<()> {
        &self.inner.export_lock
    }

    fn storage_error(&self, message: impl Into<String>) -> CrawlError {
        CrawlError::Storage {
            path: Some(self.inner.db_path.clone()),
            message: message.into(),
        }
    }

    fn attach_path(&self, error: CrawlError) -> CrawlError {
        match error {
            CrawlError::Storage {
                path: None,
                message,
            } => CrawlError::Storage {
                path: Some(self.inner.db_path.clone()),
                message,
            },
            other => other,
        }
    }
}

/// Open a short-lived read-only connection to `run.db`.
pub(crate) fn open_read_connection(db_path: &Path) -> Result<Connection, CrawlError> {
    let connection = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| CrawlError::Storage {
        path: Some(db_path.to_path_buf()),
        message: error.to_string(),
    })?;
    schema::configure_reader(&connection, db_path)?;
    Ok(connection)
}
