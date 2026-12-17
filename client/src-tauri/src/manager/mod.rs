//! Run manager: active crawler handles, shared gate, event pump, and run commands.

pub mod batch;
pub mod dirs;
pub mod history;
pub mod lifecycle;
pub mod queries;
pub mod recovery;
pub mod run_handle;
pub mod settings;
pub mod verification;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use multicrawler_crawler::{
    CrawlHandle, LogPage, PendingVerification, RequestGate, RunConfigSnapshot, RunEvent,
    RunProgress, RunReader, RunSnapshot, RunState,
};
use tauri::ipc::Channel;
use tokio::sync::mpsc;

use crate::clock::now_timestamp;
use crate::db::{AppDb, StoredRun};
use crate::error::CmdError;
use crate::events::{AppEvent, EVENT_FLUSH_INTERVAL, EventPump};
use crate::secrets::{SecretStore, default_local_data_root};

pub use batch::{BatchSummary, StartBatchRequest, StartBatchResult};
pub use history::RunPage;
pub use run_handle::{RunSummary, StartRunRequest, StartRunResult};
pub use settings::{NativeOutputRootPicker, OutputRootChoice, OutputRootPicker};

const EVENT_CHANNEL_CAPACITY: usize = 4096;
const MIN_PER_SITE_CONCURRENCY: u32 = 1;
const MAX_PER_SITE_CONCURRENCY: u32 = 32;
const MIN_GLOBAL_CONCURRENCY: u32 = 1;
const MAX_GLOBAL_CONCURRENCY: u32 = 128;
const DEFAULT_LOG_LIMIT: usize = 100;

/// Reveals a validated path in the operating system's file explorer.
pub trait FolderOpener: Send + Sync {
    fn reveal(&self, path: &Path) -> Result<(), CmdError>;
}

/// Production folder opener backed by the Rust-side opener plugin.
#[derive(Debug, Default)]
pub struct SystemFolderOpener;

impl FolderOpener for SystemFolderOpener {
    fn reveal(&self, path: &Path) -> Result<(), CmdError> {
        tauri_plugin_opener::reveal_item_in_dir(path).map_err(|error| {
            CmdError::new(
                "open_failed",
                format!("failed to reveal run folder: {error}"),
            )
        })
    }
}

pub(super) struct ActiveRun {
    pub(super) handle: CrawlHandle,
    pub(super) generation: u64,
}

#[derive(Default)]
struct SubscriberSlot {
    generation: u64,
    channel: Option<Channel<AppEvent>>,
}

struct RunManagerInner {
    db: AppDb,
    gate: Arc<RequestGate>,
    opener: Arc<dyn FolderOpener>,
    secrets: Arc<SecretStore>,
    retained_output_roots: Mutex<HashSet<PathBuf>>,
    next_generation: AtomicU64,
    active: Arc<Mutex<HashMap<String, ActiveRun>>>,
    subscriber: Arc<Mutex<SubscriberSlot>>,
    event_tx: mpsc::Sender<RunEvent>,
    batch_progress_tx: mpsc::UnboundedSender<Vec<String>>,
    start_lock: tokio::sync::Mutex<()>,
}

/// Owns active crawler handles, the shared request gate, and the single event pump.
pub struct RunManager {
    inner: Arc<RunManagerInner>,
}

impl RunManager {
    /// Create a manager with an explicit shared gate and folder opener.
    ///
    /// The store uses the default local app data directory. Startup
    /// reconciliation runs before any command can observe the new manager.
    pub fn new(db: AppDb, gate: Arc<RequestGate>, opener: Arc<dyn FolderOpener>) -> Self {
        Self::new_with_local_data(db, gate, opener, default_local_data_root())
    }

    /// Create a manager with an explicit local data root for DPAPI secrets and
    /// browser profiles. Tests use an isolated temporary root.
    pub fn new_with_local_data(
        db: AppDb,
        gate: Arc<RequestGate>,
        opener: Arc<dyn FolderOpener>,
        local_data_root: PathBuf,
    ) -> Self {
        if let Err(error) = recovery::reconcile_startup(&db) {
            eprintln!("failed to reconcile run history on startup: {error}");
        }
        let (event_tx, event_rx) = mpsc::channel::<RunEvent>(EVENT_CHANNEL_CAPACITY);
        let (batch_progress_tx, batch_progress_rx) = mpsc::unbounded_channel::<Vec<String>>();
        let subscriber = Arc::new(Mutex::new(SubscriberSlot::default()));
        let inner = Arc::new(RunManagerInner {
            db: db.clone(),
            gate,
            opener,
            secrets: Arc::new(SecretStore::new(local_data_root)),
            retained_output_roots: Mutex::new(HashSet::new()),
            next_generation: AtomicU64::new(1),
            active: Arc::new(Mutex::new(HashMap::new())),
            subscriber: Arc::clone(&subscriber),
            event_tx,
            batch_progress_tx,
            start_lock: tokio::sync::Mutex::new(()),
        });
        tauri::async_runtime::spawn(batch_progress_worker(batch_progress_rx, db, subscriber));
        tauri::async_runtime::spawn(run_event_pump(event_rx, Arc::downgrade(&inner)));
        Self { inner }
    }

    /// Create a manager whose shared gate is initialized from stored app settings.
    pub fn bootstrap(db: AppDb, opener: Arc<dyn FolderOpener>) -> Result<Self, CmdError> {
        Self::bootstrap_with_local_data(db, opener, default_local_data_root())
    }

    /// Create a manager with an explicit local data root for secrets/profiles.
    pub fn bootstrap_with_local_data(
        db: AppDb,
        opener: Arc<dyn FolderOpener>,
        local_data_root: PathBuf,
    ) -> Result<Self, CmdError> {
        let settings = db.get_app_settings_blocking()?;
        let gate = RequestGate::new(settings.global_concurrency as usize);
        Ok(Self::new_with_local_data(db, gate, opener, local_data_root))
    }

    /// Access the app database handle used by this manager.
    #[must_use]
    pub fn db(&self) -> &AppDb {
        &self.inner.db
    }

    /// Access the shared app-wide request gate.
    #[must_use]
    pub fn gate(&self) -> Arc<RequestGate> {
        Arc::clone(&self.inner.gate)
    }

    /// Access the DPAPI secret store used by this manager.
    #[must_use]
    pub fn secrets(&self) -> Arc<SecretStore> {
        Arc::clone(&self.inner.secrets)
    }

    /// Replace the active event subscriber with the latest WebView channel.
    pub fn subscribe_events(&self, channel: Channel<AppEvent>) {
        let mut slot = self
            .inner
            .subscriber
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.generation = slot.generation.wrapping_add(1);
        slot.channel = Some(channel);
    }

    pub(super) fn active_handle(&self, run_id: &str) -> Option<CrawlHandle> {
        let active = self
            .inner
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        active.get(run_id).map(|run| run.handle.clone())
    }

    pub(super) fn next_generation(&self) -> u64 {
        self.inner.next_generation.fetch_add(1, Ordering::Relaxed)
    }

    pub(super) fn remove_active(&self, run_id: &str) {
        let mut active = self
            .inner
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        active.remove(run_id);
    }

    pub(super) fn notify_batch_progress(&self, run_id: &str) {
        let _ = self.inner.batch_progress_tx.send(vec![run_id.to_owned()]);
    }

    /// Overlay the authoritative live snapshot (active handle) or best-effort
    /// crawler store snapshot (RunReader) onto a run summary. Missing/corrupt
    /// stores leave the app-DB summary untouched so history stays visible.
    pub(super) async fn overlay_run_snapshot(
        &self,
        summary: &mut RunSummary,
    ) -> Result<(), CmdError> {
        if let Some(handle) = self.active_handle(&summary.run_id) {
            let snapshot = handle.snapshot().await.map_err(CmdError::from)?;
            summary.overlay_snapshot(&snapshot);
            return Ok(());
        }
        if summary.state.is_terminal() {
            return Ok(());
        }
        if let Ok(reader) = RunReader::open(Path::new(&summary.output_dir))
            && let Ok(snapshot) = reader.snapshot()
        {
            // Reconciled app-DB state/pause_reason stays authoritative for
            // inactive rows (for example interrupted after a crash), while
            // progress and pending verification are refreshed from run.db.
            summary.progress = snapshot.progress;
            summary.pending_verification = snapshot.pending_verification;
        }
        Ok(())
    }

    pub(super) async fn stored_run_or_not_found(
        &self,
        run_id: &str,
    ) -> Result<StoredRun, CmdError> {
        let run_id = run_id.trim();
        self.inner
            .db
            .get_run(run_id)
            .await?
            .ok_or_else(|| run_not_found(run_id))
    }

    /// Set or replace a saved site's DPAPI-protected imported Cookie header.
    pub async fn set_cookie_header(
        &self,
        site_id: &str,
        cookie_header: &str,
    ) -> Result<crate::secrets::SessionStatus, CmdError> {
        let site = self.saved_site_for_session(site_id).await?;
        self.inner.secrets.write_cookie_header(&site, cookie_header)
    }

    /// Clear a saved site's imported Cookie header.
    pub async fn clear_cookie_header(
        &self,
        site_id: &str,
    ) -> Result<crate::secrets::SessionStatus, CmdError> {
        let site = self.saved_site_for_session(site_id).await?;
        self.inner.secrets.clear_cookie_header(&site)
    }

    /// Return session metadata without ever returning the Cookie header value.
    pub async fn get_session_status(
        &self,
        site_id: &str,
    ) -> Result<crate::secrets::SessionStatus, CmdError> {
        let site = self.saved_site_for_session(site_id).await?;
        self.inner.secrets.session_status(&site)
    }

    async fn saved_site_for_session(
        &self,
        site_id: &str,
    ) -> Result<crate::db::SiteSummary, CmdError> {
        let canonical = SecretStore::validate_site_id(site_id)?;
        self.inner.db.get_site(&canonical).await?.ok_or_else(|| {
            CmdError::not_found(Some("site_id"), format!("Site not found: {canonical}"))
        })
    }

    /// Delete a saved site while serialized against run-start snapshot resolution.
    ///
    /// Clears the site's encrypted Cookie blob and browser profile only after
    /// the app DB confirms no non-terminal run references the site.
    pub async fn delete_site(&self, site_id: &str) -> Result<(), CmdError> {
        let _site_guard = self.inner.start_lock.lock().await;
        let site_id = site_id.trim();
        if site_id.is_empty() {
            return Err(CmdError::validation("site_id", "site_id is required"));
        }
        let site = self.inner.db.get_site(site_id).await?.ok_or_else(|| {
            CmdError::not_found(Some("site_id"), format!("Site not found: {site_id}"))
        })?;
        if self.inner.db.has_non_terminal_run_for_site(site_id).await? {
            return Err(CmdError {
                code: "site_in_use".to_owned(),
                message: "Site cannot be deleted while a non-terminal run uses it".to_owned(),
                field: Some("site_id".to_owned()),
            });
        }
        self.inner.secrets.remove_cookie_blob(&site.site_id)?;
        self.inner
            .secrets
            .remove_profile_for_domain(&site.registrable_domain)?;
        self.inner.db.delete_site(site_id).await
    }

    /// Delete a pattern set while serialized against run-start snapshot resolution.
    pub async fn delete_pattern_set(&self, pattern_set_id: &str) -> Result<(), CmdError> {
        let _pattern_set_guard = self.inner.start_lock.lock().await;
        self.inner.db.delete_pattern_set(pattern_set_id).await
    }

    /// Return a run summary using live handle state when the run is active.
    pub async fn get_run(&self, run_id: &str) -> Result<RunSummary, CmdError> {
        let run_id = run_id.trim();
        let stored = self
            .inner
            .db
            .get_run(run_id)
            .await?
            .ok_or_else(|| run_not_found(run_id))?;
        let mut summary = RunSummary::from(stored);
        self.overlay_run_snapshot(&mut summary).await?;
        Ok(summary)
    }

    /// Return the immutable config snapshot stored for a run.
    pub async fn get_run_config(&self, run_id: &str) -> Result<RunConfigSnapshot, CmdError> {
        let run_id = run_id.trim();
        let stored = self
            .inner
            .db
            .get_run(run_id)
            .await?
            .ok_or_else(|| run_not_found(run_id))?;
        Ok(stored.config)
    }

    /// Cursor-page persisted run logs through the crawler store.
    pub async fn list_run_logs(
        &self,
        run_id: &str,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<LogPage, CmdError> {
        let run_id = run_id.trim();
        let stored = self
            .inner
            .db
            .get_run(run_id)
            .await?
            .ok_or_else(|| run_not_found(run_id))?;
        let limit = limit.map_or(DEFAULT_LOG_LIMIT, |value| value as usize);
        let handle = {
            let active = self
                .inner
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.get(run_id).map(|run| run.handle.clone())
        };
        if let Some(handle) = handle {
            handle
                .logs(cursor, limit)
                .await
                .map_err(|error| CmdError::from(error).with_field("run_id"))
        } else {
            let reader = RunReader::open(Path::new(&stored.output_dir))
                .map_err(|error| CmdError::from(error).with_field("run_id"))?;
            reader
                .logs(cursor, limit)
                .map_err(|error| CmdError::from(error).with_field("run_id"))
        }
    }

    /// Validate a run folder target and reveal it through the Rust-side opener.
    pub async fn open_run_folder(
        &self,
        run_id: &str,
        subpath: Option<&str>,
    ) -> Result<(), CmdError> {
        let run_id = run_id.trim();
        let stored = self
            .inner
            .db
            .get_run(run_id)
            .await?
            .ok_or_else(|| run_not_found(run_id))?;
        dirs::validate_subpath(subpath)?;
        let root = dirs::canonical_run_root(Path::new(&stored.output_dir))?;
        let target = dirs::resolve_run_folder_target(&root, subpath)?;
        self.inner.opener.reveal(&target)
    }
}

fn run_not_found(run_id: &str) -> CmdError {
    CmdError::not_found(Some("run_id"), format!("Run not found: {run_id}"))
}

async fn commit_monitor_terminal_snapshot(
    db: &AppDb,
    batch_progress_tx: &mpsc::UnboundedSender<Vec<String>>,
    run_id: &str,
    snapshot: RunSnapshot,
    finished_at: &str,
) -> bool {
    match db.sync_run_snapshot(run_id, snapshot, finished_at).await {
        Ok(()) => {
            let _ = batch_progress_tx.send(vec![run_id.to_owned()]);
            true
        }
        Err(error) => {
            eprintln!("failed to sync terminal snapshot for run {run_id}: {error}");
            // Keep the active entry so the terminal handle remains visible for
            // overlays and later sync.
            false
        }
    }
}

async fn commit_monitor_failed_run(
    db: &AppDb,
    batch_progress_tx: &mpsc::UnboundedSender<Vec<String>>,
    run_id: &str,
    message: &str,
    finished_at: &str,
) -> bool {
    match db.mark_run_failed(run_id, message, finished_at).await {
        Ok(()) => {
            let _ = batch_progress_tx.send(vec![run_id.to_owned()]);
            true
        }
        Err(error) => {
            eprintln!("failed to mark run {run_id} failed: {error}");
            false
        }
    }
}

pub(super) fn spawn_run_monitor(
    db: AppDb,
    active: Arc<Mutex<HashMap<String, ActiveRun>>>,
    batch_progress_tx: mpsc::UnboundedSender<Vec<String>>,
    monitor_run_id: String,
    handle: CrawlHandle,
    generation: u64,
) {
    tauri::async_runtime::spawn(async move {
        let wait_result = handle.wait().await;
        let finished_at = now_timestamp();
        let is_current = {
            let map = active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.get(&monitor_run_id)
                .is_some_and(|run| run.generation == generation)
        };
        if is_current {
            let wait_error_message = wait_result.as_ref().err().map(ToString::to_string);
            let mut remove_active = true;
            match handle.snapshot().await {
                Ok(snapshot) => {
                    // Non-terminal paused snapshots are checkpointed by the
                    // command/shutdown paths (which record reasons such as
                    // `app_close`), and their state changes are mirrored from
                    // events; only terminal snapshots are finalized here.
                    if snapshot.state.is_terminal() {
                        remove_active = commit_monitor_terminal_snapshot(
                            &db,
                            &batch_progress_tx,
                            &monitor_run_id,
                            snapshot,
                            &finished_at,
                        )
                        .await;
                    } else if let Some(message) = wait_error_message
                        && snapshot.state != RunState::Paused
                    {
                        remove_active = commit_monitor_failed_run(
                            &db,
                            &batch_progress_tx,
                            &monitor_run_id,
                            &message,
                            &finished_at,
                        )
                        .await;
                    }
                }
                Err(error) => {
                    let message = wait_error_message.unwrap_or_else(|| error.to_string());
                    remove_active = commit_monitor_failed_run(
                        &db,
                        &batch_progress_tx,
                        &monitor_run_id,
                        &message,
                        &finished_at,
                    )
                    .await;
                }
            }
            if remove_active {
                let mut map = active
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if map
                    .get(&monitor_run_id)
                    .is_some_and(|run| run.generation == generation)
                {
                    map.remove(&monitor_run_id);
                }
            }
        }
    });
}

async fn run_event_pump(mut receiver: mpsc::Receiver<RunEvent>, inner: Weak<RunManagerInner>) {
    let mut pump = EventPump::new();
    let start = tokio::time::Instant::now() + EVENT_FLUSH_INTERVAL;
    let mut ticker = tokio::time::interval_at(start, EVENT_FLUSH_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            message = receiver.recv() => {
                let Some(inner) = inner.upgrade() else {
                    break;
                };
                match message {
                    Some(event) => {
                        let events = pump.push(event);
                        process_and_emit(&inner, events).await;
                    }
                    None => {
                        let events = pump.flush();
                        process_and_emit(&inner, events).await;
                        break;
                    }
                }
            }
            _ = ticker.tick() => {
                let Some(inner) = inner.upgrade() else {
                    break;
                };
                let events = pump.flush();
                process_and_emit(&inner, events).await;
            }
        }
    }
}

async fn process_and_emit(inner: &RunManagerInner, events: Vec<AppEvent>) {
    if events.is_empty() {
        return;
    }
    let mut changed_run_ids = Vec::new();
    for event in &events {
        if let Err(error) = mirror_app_event(&inner.db, event).await {
            eprintln!("failed to mirror app event: {error}");
        }
        match event {
            AppEvent::RunStateChanged { run_id, .. } | AppEvent::RunFinished { run_id, .. } => {
                changed_run_ids.push(run_id.clone());
            }
            _ => {}
        }
    }
    emit_events(inner, events);
    if !changed_run_ids.is_empty() {
        let _ = inner.batch_progress_tx.send(changed_run_ids);
    }
}

async fn batch_progress_worker(
    mut receiver: mpsc::UnboundedReceiver<Vec<String>>,
    db: AppDb,
    subscriber: Arc<Mutex<SubscriberSlot>>,
) {
    let mut seen_batches: Vec<String> = Vec::new();
    while let Some(run_ids) = receiver.recv().await {
        seen_batches.clear();
        let mut output = Vec::new();
        for run_id in run_ids {
            let Ok(Some(batch_id)) = db.run_batch_id(&run_id).await else {
                continue;
            };
            if seen_batches.contains(&batch_id) {
                continue;
            }
            seen_batches.push(batch_id.clone());
            if let Ok(Some(counts)) = db.batch_counts(&batch_id).await {
                output.push(AppEvent::BatchProgress {
                    batch_id,
                    total_runs: counts.total_runs,
                    active_runs: counts.active_runs,
                    queued_runs: counts.queued_runs,
                    completed_runs: counts.completed_runs,
                    failed_runs: counts.failed_runs,
                });
            }
        }
        if !output.is_empty() {
            emit_events_to(&subscriber, output);
        }
    }
}

async fn mirror_app_event(db: &AppDb, event: &AppEvent) -> Result<(), CmdError> {
    match event {
        AppEvent::RunStateChanged {
            run_id,
            seq,
            state,
            pause_reason,
            error_summary,
            at,
        } => {
            db.update_run_state_from_event(
                run_id,
                *seq,
                *state,
                *pause_reason,
                error_summary.as_deref(),
                at,
            )
            .await?;
        }
        AppEvent::RunProgress {
            run_id,
            seq,
            state: _,
            queued,
            in_flight,
            done,
            failed,
            skipped,
            excluded,
            pages_per_second,
            active_hosts,
            in_flight_requests,
            downloaded_bytes,
            uploaded_bytes,
        } => {
            // App-DB progress updates only persist the durable counters below;
            // live-only telemetry fields are ignored without a schema change.
            db.update_run_progress(
                run_id,
                *seq,
                RunProgress {
                    queued: *queued,
                    in_flight: *in_flight,
                    done: *done,
                    failed: *failed,
                    skipped: *skipped,
                    excluded: *excluded,
                    pages_per_second: *pages_per_second,
                    active_hosts: *active_hosts,
                    in_flight_requests: *in_flight_requests,
                    downloaded_bytes: *downloaded_bytes,
                    uploaded_bytes: *uploaded_bytes,
                },
            )
            .await?;
        }
        AppEvent::RunFinished {
            run_id,
            seq,
            state,
            progress,
            ..
        } => {
            let at = now_timestamp();
            db.finish_run_from_event(run_id, *seq, *state, progress.clone(), &at)
                .await?;
        }
        AppEvent::VerificationRequired {
            run_id,
            seq,
            host,
            origin,
            attempt,
            reason,
        } => {
            db.update_run_verification_required(
                run_id,
                *seq,
                PendingVerification {
                    host: host.clone(),
                    origin: origin.clone(),
                    attempt: *attempt,
                    reason: *reason,
                },
            )
            .await?;
        }
        AppEvent::VerificationResolved {
            run_id,
            seq,
            host,
            outcome,
        } => {
            db.update_run_verification_resolved(run_id, *seq, host, *outcome)
                .await?;
        }
        AppEvent::RunLog { .. }
        | AppEvent::RunDataChanged { .. }
        | AppEvent::BatchProgress { .. } => {}
    }
    Ok(())
}

fn emit_events(inner: &RunManagerInner, events: Vec<AppEvent>) {
    emit_events_to(&inner.subscriber, events);
}

fn emit_events_to(subscriber: &Mutex<SubscriberSlot>, events: Vec<AppEvent>) {
    for event in events {
        let subscriber_state = {
            let slot = subscriber
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.channel
                .as_ref()
                .map(|channel| (slot.generation, channel.clone()))
        };
        let Some((generation, channel)) = subscriber_state else {
            continue;
        };
        if channel.send(event).is_err() {
            let mut slot = subscriber
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.generation == generation {
                slot.channel = None;
            }
        }
    }
}

#[cfg(test)]
mod monitor_notification_tests {
    use std::fs;

    use multicrawler_crawler::{CrawlRunSpec, RunProgress, RunSnapshot, RunState};
    use rusqlite::Connection;

    use super::*;
    use crate::db::{AppDb, AppSettings, NewBatchRecord, NewRunRecord};

    fn seeded_record(db_path: &std::path::Path, run_id: &str, batch_id: &str) -> NewRunRecord {
        let spec = CrawlRunSpec {
            root_url: "https://one.monitornotify.test/".to_owned(),
            ..CrawlRunSpec::default()
        };
        NewRunRecord {
            run_id: run_id.to_owned(),
            batch_id: batch_id.to_owned(),
            site_id: uuid::Uuid::now_v7().to_string(),
            site_name: "Monitor Notify".to_owned(),
            root_url: spec.root_url.clone(),
            registrable_domain: "monitornotify.test".to_owned(),
            output_dir: db_path
                .parent()
                .expect("db parent")
                .join("run")
                .to_string_lossy()
                .into_owned(),
            config: spec.snapshot().expect("config snapshot"),
            created_at: "2026-12-17T00:00:00.000Z".to_owned(),
            batch_global_concurrency: 8,
            update_global_concurrency: None,
        }
    }

    fn temp_root(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("multicrawler-{label}-{}", uuid::Uuid::now_v7()))
    }

    #[tokio::test]
    async fn monitor_helpers_notify_batch_progress_only_after_successful_writes() {
        let root = temp_root("monitor-notify");
        let db_path = root.join("app-data").join("app.db");
        let db = AppDb::open(&db_path).expect("open app db");
        db.set_app_settings(AppSettings {
            output_root: root.join("outputs").to_string_lossy().into_owned(),
            global_concurrency: 8,
        })
        .await
        .expect("settings");
        let batch_id = uuid::Uuid::now_v7().to_string();
        let terminal_run = uuid::Uuid::now_v7().to_string();
        let failed_run = uuid::Uuid::now_v7().to_string();
        db.insert_batch(NewBatchRecord {
            batch_id: batch_id.clone(),
            created_at: "2026-12-17T00:00:00.000Z".to_owned(),
            global_concurrency: 8,
            update_global_concurrency: None,
            runs: vec![
                seeded_record(&db_path, &terminal_run, &batch_id),
                seeded_record(&db_path, &failed_run, &batch_id),
            ],
        })
        .await
        .expect("insert batch");
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<String>>();

        let synced = commit_monitor_terminal_snapshot(
            &db,
            &tx,
            &terminal_run,
            RunSnapshot {
                state: RunState::Completed,
                pause_reason: None,
                error_summary: None,
                progress: RunProgress::default(),
                pending_verification: None,
            },
            "2026-12-17T00:00:05.000Z",
        )
        .await;
        assert!(synced, "terminal snapshot commits");
        assert_eq!(
            rx.try_recv().expect("terminal notification"),
            vec![terminal_run.clone()]
        );
        let stored = db
            .get_run(&terminal_run)
            .await
            .expect("stored read")
            .expect("stored row");
        assert_eq!(stored.state, RunState::Completed);
        assert_eq!(stored.pending_verification, None);

        // A failed direct DB write keeps the active entry and must not claim
        // terminal progress until a later snapshot sync succeeds.
        {
            let connection = Connection::open(&db_path).expect("open raw app db");
            connection
                .execute_batch(
                    "CREATE TRIGGER fail_monitor_mark_failed
                     BEFORE UPDATE OF state ON runs
                     WHEN NEW.state = 'failed'
                     BEGIN
                         SELECT RAISE(ABORT, 'forced monitor failure write');
                     END;",
                )
                .expect("create failing trigger");
        }
        let failed = commit_monitor_failed_run(
            &db,
            &tx,
            &failed_run,
            "simulated wait failure",
            "2026-12-17T00:00:06.000Z",
        )
        .await;
        assert!(!failed, "failed direct write signals retention");
        assert!(rx.try_recv().is_err(), "failed write must not notify");
        let stored = db
            .get_run(&failed_run)
            .await
            .expect("stored read")
            .expect("stored row");
        assert!(!stored.state.is_terminal());
        let _ = fs::remove_dir_all(&root);
    }
}
