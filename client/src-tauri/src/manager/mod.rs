//! Run manager: active crawler handles, shared gate, event pump, and run commands.

pub mod dirs;
pub mod queries;
pub mod run_handle;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use multicrawler_crawler::{
    CrawlHandle, CrawlRun, CrawlRunSpec, LogPage, RequestGate, RunConfigSnapshot, RunEvent,
    RunProgress, RunReader, RunSecrets,
};
use tauri::ipc::Channel;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::clock::now_timestamp;
use crate::db::{AppDb, NewRunRecord};
use crate::error::{CmdError, validation_from_crawl};
use crate::events::{AppEvent, EVENT_FLUSH_INTERVAL, EventPump};

use self::run_handle::{RunSummary, StartRunRequest, StartRunResult};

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

struct ActiveRun {
    handle: CrawlHandle,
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
    active: Arc<Mutex<HashMap<String, ActiveRun>>>,
    subscriber: Mutex<SubscriberSlot>,
    event_tx: mpsc::Sender<RunEvent>,
    start_lock: tokio::sync::Mutex<()>,
}

/// Owns active crawler handles, the shared request gate, and the single event pump.
pub struct RunManager {
    inner: Arc<RunManagerInner>,
}

impl RunManager {
    /// Create a manager with an explicit shared gate and folder opener.
    pub fn new(db: AppDb, gate: Arc<RequestGate>, opener: Arc<dyn FolderOpener>) -> Self {
        let (event_tx, event_rx) = mpsc::channel::<RunEvent>(EVENT_CHANNEL_CAPACITY);
        let inner = Arc::new(RunManagerInner {
            db,
            gate,
            opener,
            active: Arc::new(Mutex::new(HashMap::new())),
            subscriber: Mutex::new(SubscriberSlot::default()),
            event_tx,
            start_lock: tokio::sync::Mutex::new(()),
        });
        tauri::async_runtime::spawn(run_event_pump(event_rx, Arc::downgrade(&inner)));
        Self { inner }
    }

    /// Create a manager whose shared gate is initialized from stored app settings.
    pub fn bootstrap(db: AppDb, opener: Arc<dyn FolderOpener>) -> Result<Self, CmdError> {
        let settings = db.get_app_settings_blocking()?;
        let gate = RequestGate::new(settings.global_concurrency as usize);
        Ok(Self::new(db, gate, opener))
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

    /// Start one run from a saved site.
    pub async fn start_run(&self, request: StartRunRequest) -> Result<StartRunResult, CmdError> {
        let _start_guard = self.inner.start_lock.lock().await;

        let site_id = request.site_id.trim();
        if site_id.is_empty() {
            return Err(CmdError::validation("site_id", "site_id is required"));
        }
        if let Some(limit) = request.per_site_concurrency
            && !(MIN_PER_SITE_CONCURRENCY..=MAX_PER_SITE_CONCURRENCY).contains(&limit)
        {
            return Err(CmdError::validation(
                "per_site_concurrency",
                format!(
                    "per_site_concurrency must be between {MIN_PER_SITE_CONCURRENCY} and {MAX_PER_SITE_CONCURRENCY}"
                ),
            ));
        }
        if let Some(limit) = request.global_concurrency
            && !(MIN_GLOBAL_CONCURRENCY..=MAX_GLOBAL_CONCURRENCY).contains(&limit)
        {
            return Err(CmdError::validation(
                "global_concurrency",
                format!(
                    "global_concurrency must be between {MIN_GLOBAL_CONCURRENCY} and {MAX_GLOBAL_CONCURRENCY}"
                ),
            ));
        }

        let settings = self.inner.db.get_app_settings().await?;
        let effective_output_root =
            resolve_output_root(&settings.output_root, request.output_root.as_deref())?;
        let mut resolved = self.inner.db.resolve_run_snapshot(site_id).await?;

        let mut domain_in_use = false;
        let blocking_run_ids = self
            .inner
            .db
            .non_terminal_run_ids_for_domain(&resolved.site.registrable_domain)
            .await?;
        for blocking_id in blocking_run_ids {
            let handle = {
                let active = self
                    .inner
                    .active
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                active.get(&blocking_id).map(|run| run.handle.clone())
            };
            match handle {
                Some(handle) => {
                    let snapshot = handle.snapshot().await.map_err(CmdError::from)?;
                    if !snapshot.state.is_terminal() {
                        domain_in_use = true;
                        break;
                    }
                }
                None => {
                    domain_in_use = true;
                    break;
                }
            }
        }
        if domain_in_use {
            return Err(CmdError {
                code: "domain_in_use".to_owned(),
                message: format!(
                    "A non-terminal run already exists for {}",
                    resolved.site.registrable_domain
                ),
                field: Some("site_id".to_owned()),
            });
        }

        let run_id = Uuid::now_v7().to_string();
        let batch_id = Uuid::now_v7().to_string();
        resolved.spec.run_id = Some(run_id.clone());
        resolved.spec.site_id = Some(resolved.site.site_id.clone());
        resolved.spec.batch_id = Some(batch_id.clone());
        if let Some(limit) = request.per_site_concurrency {
            resolved.spec.per_site_concurrency = limit;
        }
        resolved.spec.validate().map_err(validation_from_crawl)?;
        let config = resolved.spec.snapshot().map_err(validation_from_crawl)?;

        let created_at = now_timestamp();
        let output_dir =
            dirs::allocate_run_dir(&effective_output_root, &resolved.site.slug, &run_id)?;
        let output_dir_string = output_dir.to_string_lossy().into_owned();
        let effective_global = request
            .global_concurrency
            .unwrap_or(settings.global_concurrency);

        let record = NewRunRecord {
            run_id: run_id.clone(),
            batch_id: batch_id.clone(),
            site_id: resolved.site.site_id.clone(),
            site_name: resolved.site.name.clone(),
            root_url: config.root_url.clone(),
            registrable_domain: config.registrable_domain.clone(),
            output_dir: output_dir_string,
            config: config.clone(),
            created_at,
            batch_global_concurrency: effective_global,
            update_global_concurrency: request.global_concurrency,
        };

        if let Err(error) = self.inner.db.insert_run_with_batch(record).await {
            let _ = fs::remove_dir(&output_dir);
            return Err(error);
        }

        let initial_summary = match self.inner.db.get_run(&run_id).await {
            Ok(Some(stored)) => RunSummary::from(stored),
            Ok(None) => {
                let _ = self
                    .inner
                    .db
                    .rollback_started_run(
                        &run_id,
                        &batch_id,
                        request
                            .global_concurrency
                            .map(|_| settings.global_concurrency),
                    )
                    .await;
                let _ = fs::remove_dir(&output_dir);
                return Err(CmdError::new("storage_error", "run row was not persisted"));
            }
            Err(error) => {
                let _ = self
                    .inner
                    .db
                    .rollback_started_run(
                        &run_id,
                        &batch_id,
                        request
                            .global_concurrency
                            .map(|_| settings.global_concurrency),
                    )
                    .await;
                let _ = fs::remove_dir(&output_dir);
                return Err(error);
            }
        };

        let previous_gate_limit = settings.global_concurrency;
        if let Some(limit) = request.global_concurrency {
            self.inner.gate.set_limit(limit as usize);
        }

        let spec_for_crawler: CrawlRunSpec = resolved.spec;
        match CrawlRun::start(
            &output_dir,
            spec_for_crawler,
            RunSecrets::default(),
            Arc::clone(&self.inner.gate),
            self.inner.event_tx.clone(),
        )
        .await
        {
            Ok(handle) => {
                {
                    let mut active = self
                        .inner
                        .active
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    active.insert(
                        run_id.clone(),
                        ActiveRun {
                            handle: handle.clone(),
                        },
                    );
                }

                let active = Arc::clone(&self.inner.active);
                let db = self.inner.db.clone();
                let monitor_run_id = run_id.clone();
                tauri::async_runtime::spawn(async move {
                    let wait_result = handle.wait().await;
                    let finished_at = now_timestamp();
                    match handle.snapshot().await {
                        Ok(snapshot) => {
                            if let Err(error) = db
                                .sync_run_snapshot(&monitor_run_id, snapshot, &finished_at)
                                .await
                            {
                                eprintln!(
                                    "failed to sync terminal snapshot for run {monitor_run_id}: {error}"
                                );
                            }
                        }
                        Err(error) => {
                            let message = match wait_result {
                                Ok(_) => error.to_string(),
                                Err(wait_error) => wait_error.to_string(),
                            };
                            if let Err(sync_error) = db
                                .mark_run_failed(&monitor_run_id, &message, &finished_at)
                                .await
                            {
                                eprintln!(
                                    "failed to mark run {monitor_run_id} failed: {sync_error}"
                                );
                            }
                        }
                    }
                    let mut active = active
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    active.remove(&monitor_run_id);
                });

                Ok(StartRunResult {
                    batch_id,
                    run: initial_summary,
                })
            }
            Err(error) => {
                if request.global_concurrency.is_some() {
                    self.inner.gate.set_limit(previous_gate_limit as usize);
                }
                let _ = self
                    .inner
                    .db
                    .rollback_started_run(
                        &run_id,
                        &batch_id,
                        request.global_concurrency.map(|_| previous_gate_limit),
                    )
                    .await;
                let _ = fs::remove_dir_all(&output_dir);
                Err(CmdError::from(error))
            }
        }
    }

    /// Delete a saved site while serialized against run-start snapshot resolution.
    pub async fn delete_site(&self, site_id: &str) -> Result<(), CmdError> {
        let _site_guard = self.inner.start_lock.lock().await;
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
        let handle = {
            let active = self
                .inner
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            active.get(run_id).map(|run| run.handle.clone())
        };
        let mut summary = RunSummary::from(stored);
        if let Some(handle) = handle {
            let snapshot = handle.snapshot().await.map_err(CmdError::from)?;
            summary.overlay_snapshot(&snapshot);
        }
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

fn resolve_output_root(saved_root: &str, override_raw: Option<&str>) -> Result<PathBuf, CmdError> {
    let saved = PathBuf::from(saved_root);
    if saved_root.trim().is_empty() {
        return Err(CmdError::storage(
            Some(saved.as_path()),
            "saved output_root is empty",
        ));
    }
    let Some(raw) = override_raw else {
        return Ok(saved);
    };
    if raw.trim().is_empty() {
        return Err(CmdError::validation(
            "output_root",
            "output_root must not be empty",
        ));
    }
    let raw_path = PathBuf::from(raw);
    if !raw_path.is_absolute() {
        return Err(CmdError::validation(
            "output_root",
            "output_root must match the saved output root",
        ));
    }
    let canonical_override = fs::canonicalize(&raw_path).map_err(|_| {
        CmdError::validation(
            "output_root",
            "output_root must be an existing directory equal to the saved output root",
        )
    })?;
    if !canonical_override.is_dir() {
        return Err(CmdError::validation(
            "output_root",
            "output_root must be a directory",
        ));
    }
    let canonical_saved = fs::canonicalize(&saved).map_err(|_| {
        CmdError::validation(
            "output_root",
            "output_root must match the saved output root",
        )
    })?;
    if canonical_override != canonical_saved {
        return Err(CmdError::validation(
            "output_root",
            "output_root must match the saved output root",
        ));
    }
    Ok(saved)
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
    for event in &events {
        if let Err(error) = mirror_app_event(&inner.db, event).await {
            eprintln!("failed to mirror app event: {error}");
        }
    }
    emit_events(inner, events);
}

async fn mirror_app_event(db: &AppDb, event: &AppEvent) -> Result<(), CmdError> {
    match event {
        AppEvent::RunStateChanged {
            run_id,
            state,
            pause_reason,
            error_summary,
            at,
            ..
        } => {
            db.update_run_state_from_event(
                run_id,
                *state,
                *pause_reason,
                error_summary.as_deref(),
                at,
            )
            .await?;
        }
        AppEvent::RunProgress {
            run_id,
            queued,
            in_flight,
            done,
            failed,
            skipped,
            excluded,
            pages_per_second,
            active_hosts,
            ..
        } => {
            db.update_run_progress(
                run_id,
                RunProgress {
                    queued: *queued,
                    in_flight: *in_flight,
                    done: *done,
                    failed: *failed,
                    skipped: *skipped,
                    excluded: *excluded,
                    pages_per_second: *pages_per_second,
                    active_hosts: *active_hosts,
                },
            )
            .await?;
        }
        AppEvent::RunFinished {
            run_id,
            state,
            progress,
            ..
        } => {
            let at = now_timestamp();
            db.finish_run_from_event(run_id, *state, progress.clone(), &at)
                .await?;
        }
        AppEvent::RunLog { .. }
        | AppEvent::RunDataChanged { .. }
        | AppEvent::VerificationRequired { .. }
        | AppEvent::VerificationResolved { .. }
        | AppEvent::BatchProgress { .. } => {}
    }
    Ok(())
}

fn emit_events(inner: &RunManagerInner, events: Vec<AppEvent>) {
    for event in events {
        let subscriber = {
            let slot = inner
                .subscriber
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.channel
                .as_ref()
                .map(|channel| (slot.generation, channel.clone()))
        };
        let Some((generation, channel)) = subscriber else {
            continue;
        };
        if channel.send(event).is_err() {
            let mut slot = inner
                .subscriber
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if slot.generation == generation {
                slot.channel = None;
            }
        }
    }
}
