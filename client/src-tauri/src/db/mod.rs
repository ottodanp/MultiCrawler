//! Client-owned `app.db` actor over `rusqlite`.

pub mod pattern_sets;
pub mod runs;
pub mod schema;
pub mod settings;
pub mod sites;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use multicrawler_crawler::{
    PauseReason, PendingVerification, RunProgress, RunSnapshot, RunState, VerificationOutcome,
};
use rusqlite::Connection;

use crate::error::CmdError;

pub use multicrawler_crawler::{Pattern, PatternKind, PatternSet};
pub use pattern_sets::PatternSetInput;
pub use runs::{BatchCounts, NewBatchRecord, NewRunRecord, RunListQuery, StoredBatch, StoredRun};
pub use settings::AppSettings;
pub use sites::{ResolvedRunSnapshot, SiteInput, SiteSummary};

pub(crate) fn storage_error(error: impl std::fmt::Display) -> CmdError {
    CmdError::new("storage_error", error.to_string())
}

type Job = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

struct AppDbInner {
    db_path: PathBuf,
    sender: Mutex<Option<std::sync::mpsc::Sender<Job>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for AppDbInner {
    fn drop(&mut self) {
        if let Ok(mut sender) = self.sender.lock() {
            sender.take();
        }
        if let Ok(mut thread) = self.thread.lock()
            && let Some(handle) = thread.take()
        {
            let _ = handle.join();
        }
    }
}

/// Cloneable handle to the app database actor.
#[derive(Clone)]
pub struct AppDb {
    inner: Arc<AppDbInner>,
}

impl std::fmt::Debug for AppDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppDb")
            .field("db_path", &self.inner.db_path)
            .finish_non_exhaustive()
    }
}

/// Default app data directory: `%APPDATA%\MultiCrawler`.
pub fn default_app_data_dir() -> Result<PathBuf, CmdError> {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return Ok(PathBuf::from(appdata).join("MultiCrawler"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        return Ok(PathBuf::from(home).join(".config").join("MultiCrawler"));
    }
    Err(storage_error("cannot determine the app data directory"))
}

/// Default app database path: `%APPDATA%\MultiCrawler\app.db`.
pub fn default_app_db_path() -> Result<PathBuf, CmdError> {
    Ok(default_app_data_dir()?.join("app.db"))
}

impl AppDb {
    /// Open or create the app database and start its writer actor.
    pub fn open(db_path: &Path) -> Result<Self, CmdError> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|error| CmdError::storage(Some(parent), error.to_string()))?;
        }
        if db_path.exists() {
            let metadata = fs::metadata(db_path)
                .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
            if metadata.permissions().readonly() {
                return Err(CmdError::storage(
                    Some(db_path),
                    "app database is read-only",
                ));
            }
            fs::OpenOptions::new()
                .write(true)
                .open(db_path)
                .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
        }

        let mut connection = Connection::open(db_path)
            .map_err(|error| CmdError::storage(Some(db_path), error.to_string()))?;
        schema::configure_writer(&connection, db_path)?;
        schema::migrate(&mut connection, db_path)?;

        let (sender, receiver) = std::sync::mpsc::channel::<Job>();
        let thread = std::thread::Builder::new()
            .name("mc-app-db".to_owned())
            .spawn(move || {
                while let Ok(job) = receiver.recv() {
                    job(&mut connection);
                }
            })
            .map_err(|error| {
                CmdError::storage(
                    Some(db_path),
                    format!("failed to start app database writer: {error}"),
                )
            })?;

        Ok(Self {
            inner: Arc::new(AppDbInner {
                db_path: db_path.to_path_buf(),
                sender: Mutex::new(Some(sender)),
                thread: Mutex::new(Some(thread)),
            }),
        })
    }

    /// Database file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.inner.db_path
    }

    fn storage_error(&self, message: impl Into<String>) -> CmdError {
        CmdError::storage(Some(&self.inner.db_path), message)
    }

    fn send_job(&self, job: Job) -> Result<(), CmdError> {
        let sender = {
            let guard = self
                .inner
                .sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .clone()
                .ok_or_else(|| self.storage_error("app database writer is closed"))?
        };
        sender
            .send(job)
            .map_err(|_| self.storage_error("app database writer stopped"))
    }

    fn attach_path(&self, mut error: CmdError) -> CmdError {
        if error.code == "storage_error" {
            let path = self.inner.db_path.display().to_string();
            if !error.message.contains(&path) {
                error.message = format!("{} ({path})", error.message);
            }
        }
        error
    }

    async fn call<T, F>(&self, job: F) -> Result<T, CmdError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, CmdError> + Send + 'static,
    {
        let (response_tx, response_rx) = tokio::sync::oneshot::channel();
        self.send_job(Box::new(move |connection| {
            let result = job(connection);
            let _ = response_tx.send(result);
        }))?;
        match response_rx.await {
            Ok(result) => result.map_err(|error| self.attach_path(error)),
            Err(_) => Err(self.storage_error("app database writer dropped its response")),
        }
    }

    fn call_blocking<T, F>(&self, job: F) -> Result<T, CmdError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, CmdError> + Send + 'static,
    {
        let (response_tx, response_rx) = std::sync::mpsc::sync_channel(1);
        self.send_job(Box::new(move |connection| {
            let _ = response_tx.send(job(connection));
        }))?;
        response_rx
            .recv()
            .map_err(|_| self.storage_error("app database writer dropped its response"))?
            .map_err(|error| self.attach_path(error))
    }

    /// List saved sites ordered by creation.
    pub async fn list_sites(&self) -> Result<Vec<SiteSummary>, CmdError> {
        self.call(|connection| sites::list_sites(connection)).await
    }

    /// Save or update a site after validating its URL and configuration.
    pub async fn save_site(&self, input: SiteInput) -> Result<SiteSummary, CmdError> {
        let now = crate::clock::now_timestamp();
        self.call(move |connection| sites::save_site(connection, &input, &now))
            .await
    }

    /// Delete a saved site unless a non-terminal run references it.
    pub async fn delete_site(&self, site_id: &str) -> Result<(), CmdError> {
        let site_id = site_id.to_owned();
        self.call(move |connection| sites::delete_site(connection, &site_id))
            .await
    }

    /// Load one saved site.
    pub async fn get_site(&self, site_id: &str) -> Result<Option<SiteSummary>, CmdError> {
        let site_id = site_id.to_owned();
        self.call(move |connection| sites::get_site(connection, &site_id))
            .await
    }

    /// Resolve a saved site's stored defaults into a validated snapshot without mutating them.
    ///
    /// Site defaults and referenced pattern sets are read in one app-DB job so
    /// a concurrent save or delete cannot produce a torn resolution.
    pub async fn resolve_run_snapshot(
        &self,
        site_id: &str,
    ) -> Result<ResolvedRunSnapshot, CmdError> {
        let site_id = site_id.trim().to_owned();
        self.call(move |connection| {
            let site = sites::get_site(connection, &site_id)?
                .ok_or_else(|| sites::site_not_found(&site_id))?;
            let pattern_sets = pattern_sets::resolve_for_site(connection, &site.pattern_set_ids)?;
            sites::resolve_snapshot(site, pattern_sets)
        })
        .await
    }

    /// List saved pattern sets ordered by creation time.
    pub async fn list_pattern_sets(&self) -> Result<Vec<PatternSet>, CmdError> {
        self.call(|connection| pattern_sets::list_pattern_sets(connection))
            .await
    }

    /// Load one saved pattern set.
    pub async fn get_pattern_set(
        &self,
        pattern_set_id: &str,
    ) -> Result<Option<PatternSet>, CmdError> {
        let pattern_set_id = pattern_set_id.trim().to_owned();
        self.call(move |connection| pattern_sets::get_pattern_set(connection, &pattern_set_id))
            .await
    }

    /// Save or update a pattern set after validating its name and patterns.
    pub async fn save_pattern_set(&self, input: PatternSetInput) -> Result<PatternSet, CmdError> {
        let now = crate::clock::now_timestamp();
        self.call(move |connection| pattern_sets::save_pattern_set(connection, &input, &now))
            .await
    }

    /// Delete a pattern set unless a saved site references it.
    pub async fn delete_pattern_set(&self, pattern_set_id: &str) -> Result<(), CmdError> {
        let pattern_set_id = pattern_set_id.to_owned();
        self.call(move |connection| pattern_sets::delete_pattern_set(connection, &pattern_set_id))
            .await
    }

    /// Read app settings, returning contract defaults for missing rows.
    pub async fn get_app_settings(&self) -> Result<AppSettings, CmdError> {
        self.call(|connection| settings::read_settings(connection))
            .await
    }

    /// Blocking settings read used during synchronous app startup.
    pub fn get_app_settings_blocking(&self) -> Result<AppSettings, CmdError> {
        self.call_blocking(|connection| settings::read_settings(connection))
    }

    /// Persist app settings.
    pub async fn set_app_settings(&self, settings: AppSettings) -> Result<(), CmdError> {
        self.call(move |connection| settings::write_settings(connection, &settings))
            .await
    }

    /// Insert a batch, its queued run rows, and batch membership atomically.
    pub async fn insert_run_with_batch(&self, record: NewRunRecord) -> Result<(), CmdError> {
        self.call(move |connection| runs::insert_run_with_batch(connection, &record))
            .await
    }

    /// Insert a multi-run batch and all queued run rows atomically.
    pub async fn insert_batch(&self, record: NewBatchRecord) -> Result<(), CmdError> {
        self.call(move |connection| runs::insert_batch_with_runs(connection, &record))
            .await
    }

    /// Remove a batch and all of its runs created by a failed start attempt.
    pub async fn rollback_started_batch(
        &self,
        batch_id: &str,
        restore_global_concurrency: Option<u32>,
    ) -> Result<(), CmdError> {
        let batch_id = batch_id.to_owned();
        self.call(move |connection| {
            runs::rollback_started_batch(connection, &batch_id, restore_global_concurrency)
        })
        .await
    }

    /// Load one batch with its member runs in launch order.
    pub async fn get_batch(&self, batch_id: &str) -> Result<Option<StoredBatch>, CmdError> {
        let batch_id = batch_id.to_owned();
        self.call(move |connection| runs::get_batch(connection, &batch_id))
            .await
    }

    /// Compute batch member counts from the app database.
    pub async fn batch_counts(&self, batch_id: &str) -> Result<Option<BatchCounts>, CmdError> {
        let batch_id = batch_id.to_owned();
        self.call(move |connection| runs::batch_counts(connection, &batch_id))
            .await
    }

    /// Look up the batch that owns a run.
    pub async fn run_batch_id(&self, run_id: &str) -> Result<Option<String>, CmdError> {
        let run_id = run_id.to_owned();
        self.call(move |connection| runs::run_batch_id(connection, &run_id))
            .await
    }

    /// Load every non-terminal run row in creation order.
    pub(crate) fn list_non_terminal_runs_blocking(&self) -> Result<Vec<StoredRun>, CmdError> {
        self.call_blocking(|connection| runs::list_non_terminal_runs(connection))
    }

    /// Persist a reconciled startup row without overwriting terminal rows.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn reconcile_run_blocking(
        &self,
        run_id: &str,
        state: RunState,
        pause_reason: Option<PauseReason>,
        error_summary: Option<&str>,
        progress: &RunProgress,
        pending_verification: Option<&PendingVerification>,
        at: &str,
        mark_started: bool,
        mark_finished: bool,
    ) -> Result<(), CmdError> {
        let run_id = run_id.to_owned();
        let error_summary = error_summary.map(str::to_owned);
        let progress = progress.clone();
        let pending_verification = pending_verification.cloned();
        let at = at.to_owned();
        self.call_blocking(move |connection| {
            runs::reconcile_run(
                connection,
                &run_id,
                state,
                pause_reason,
                error_summary.as_deref(),
                &progress,
                pending_verification.as_ref(),
                &at,
                mark_started,
                mark_finished,
            )
        })
    }

    /// Explicitly transition a paused or interrupted run to running on resume.
    pub async fn mark_run_resumed(&self, run_id: &str, at: &str) -> Result<bool, CmdError> {
        let run_id = run_id.to_owned();
        let at = at.to_owned();
        self.call(move |connection| runs::mark_run_resumed(connection, &run_id, &at, false))
            .await
    }

    /// Resume a fresh-store run: the new crawler store restarts event seq at 1,
    /// so reset the app-DB event fence to 0 in the same transition. This is
    /// the documented exception to monotonic direct client transitions.
    pub async fn mark_run_resumed_fresh(&self, run_id: &str, at: &str) -> Result<bool, CmdError> {
        let run_id = run_id.to_owned();
        let at = at.to_owned();
        self.call(move |connection| runs::mark_run_resumed(connection, &run_id, &at, true))
            .await
    }

    /// Restore a paused/interrupted app-DB row after a failed resume attempt.
    pub async fn restore_run_after_failed_resume(&self, stored: StoredRun) -> Result<(), CmdError> {
        self.call(move |connection| runs::restore_run_after_failed_resume(connection, &stored))
            .await
    }

    /// Cursor-page run history newest-first with optional state and host filters.
    pub async fn list_runs(&self, query: RunListQuery) -> Result<Vec<StoredRun>, CmdError> {
        self.call(move |connection| runs::list_runs_page(connection, &query))
            .await
    }

    /// Load one run row from the app database.
    pub async fn get_run(&self, run_id: &str) -> Result<Option<StoredRun>, CmdError> {
        let run_id = run_id.to_owned();
        self.call(move |connection| runs::get_run(connection, &run_id))
            .await
    }

    /// List run IDs whose app-DB row is non-terminal for a registrable domain.
    pub async fn non_terminal_run_ids_for_domain(
        &self,
        registrable_domain: &str,
    ) -> Result<Vec<String>, CmdError> {
        let domain = registrable_domain.to_owned();
        self.call(move |connection| runs::non_terminal_run_ids_for_domain(connection, &domain))
            .await
    }

    /// Whether a non-terminal run references a saved site.
    pub async fn has_non_terminal_run_for_site(&self, site_id: &str) -> Result<bool, CmdError> {
        let site_id = site_id.to_owned();
        self.call(move |connection| runs::has_non_terminal_run_for_site(connection, &site_id))
            .await
    }

    /// Mirror a run state transition into the app database using `seq` fencing.
    pub async fn update_run_state_from_event(
        &self,
        run_id: &str,
        seq: u64,
        state: RunState,
        pause_reason: Option<PauseReason>,
        error_summary: Option<&str>,
        at: &str,
    ) -> Result<bool, CmdError> {
        let run_id = run_id.to_owned();
        let error_summary = error_summary.map(str::to_owned);
        let at = at.to_owned();
        self.call(move |connection| {
            runs::update_run_state_from_event(
                connection,
                &run_id,
                seq,
                state,
                pause_reason,
                error_summary.as_deref(),
                &at,
            )
        })
        .await
    }

    /// Mirror coalesced run progress into the app database using `seq` fencing.
    pub async fn update_run_progress(
        &self,
        run_id: &str,
        seq: u64,
        progress: RunProgress,
    ) -> Result<bool, CmdError> {
        let run_id = run_id.to_owned();
        self.call(move |connection| runs::update_run_progress(connection, &run_id, seq, &progress))
            .await
    }

    /// Mirror a verification-required event with `seq` fencing.
    pub async fn update_run_verification_required(
        &self,
        run_id: &str,
        seq: u64,
        pending: PendingVerification,
    ) -> Result<bool, CmdError> {
        let run_id = run_id.to_owned();
        self.call(move |connection| {
            runs::update_run_verification_required(connection, &run_id, seq, &pending)
        })
        .await
    }

    /// Mirror a verification-resolved event with `seq` fencing.
    pub async fn update_run_verification_resolved(
        &self,
        run_id: &str,
        seq: u64,
        host: &str,
        outcome: VerificationOutcome,
    ) -> Result<bool, CmdError> {
        let run_id = run_id.to_owned();
        let host = host.to_owned();
        self.call(move |connection| {
            runs::update_run_verification_resolved(connection, &run_id, seq, &host, outcome)
        })
        .await
    }

    /// Directly clear a pending verification record for one excluded host.
    pub async fn clear_pending_verification_for_host(
        &self,
        run_id: &str,
        host: &str,
    ) -> Result<bool, CmdError> {
        let run_id = run_id.to_owned();
        let host = host.to_owned();
        self.call(move |connection| {
            runs::clear_pending_verification_for_host(connection, &run_id, &host)
        })
        .await
    }

    /// Mirror a terminal run-finished event into the app database using `seq` fencing.
    pub async fn finish_run_from_event(
        &self,
        run_id: &str,
        seq: u64,
        state: RunState,
        progress: RunProgress,
        at: &str,
    ) -> Result<bool, CmdError> {
        let run_id = run_id.to_owned();
        let at = at.to_owned();
        self.call(move |connection| {
            runs::finish_run_from_event(connection, &run_id, seq, state, &progress, &at)
        })
        .await
    }

    /// Mirror a final crawler snapshot into the app database.
    pub async fn sync_run_snapshot(
        &self,
        run_id: &str,
        snapshot: RunSnapshot,
        at: &str,
    ) -> Result<(), CmdError> {
        let run_id = run_id.to_owned();
        let at = at.to_owned();
        self.call(move |connection| runs::sync_run_snapshot(connection, &run_id, &snapshot, &at))
            .await
    }

    /// Mark a run failed when its supervisor ended without a usable snapshot.
    pub async fn mark_run_failed(
        &self,
        run_id: &str,
        error_summary: &str,
        at: &str,
    ) -> Result<(), CmdError> {
        let run_id = run_id.to_owned();
        let error_summary = error_summary.to_owned();
        let at = at.to_owned();
        self.call(move |connection| runs::mark_run_failed(connection, &run_id, &error_summary, &at))
            .await
    }

    /// Remove a run and batch created by a failed start attempt.
    pub async fn rollback_started_run(
        &self,
        run_id: &str,
        batch_id: &str,
        restore_global_concurrency: Option<u32>,
    ) -> Result<(), CmdError> {
        let run_id = run_id.to_owned();
        let batch_id = batch_id.to_owned();
        self.call(move |connection| {
            runs::rollback_started_run(connection, &run_id, &batch_id, restore_global_concurrency)
        })
        .await
    }
}
