//! Recursive BFS supervisor, event bridge, run controls, browser/session
//! handoff, pacing, concurrency gates, and crash/storage recovery.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use fs2::FileExt;
use futures_util::stream::FuturesUnordered;
use futures_util::{FutureExt, StreamExt};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use url::Url;
use uuid::Uuid;

use crate::api::{CrawlHandle, HandleInner, LinkKind, LinkRow, MatchRow};
use crate::browser::chromium::ChromiumGateway;
use crate::browser::render::RunRenderPolicy;
use crate::browser::{
    BrowserGateway, BrowserRenderError, BrowserRequestPolicy, ProfileHarvestRequest, RenderOutcome,
    RenderRequest, SessionSnapshot, TestBrowserEntry, VerificationBrowserRequest,
    detect_installed_browser, profile_directory, test_browser_for,
};
use crate::clock::{Clock, clock_for_domain, now_timestamp, parse_timestamp, timestamp_after};
use crate::config::{CrawlRunSpec, JsMode, RunConfigSnapshot, RunSecrets};
use crate::error::CrawlError;
use crate::events::{
    DataKind, LogEntry, LogLevel, PauseReason, PendingVerification, RunEvent, RunProgress,
    RunSnapshot, RunState, VerificationOutcome,
};
use crate::extract::{ExtractedPage, extract_page};
use crate::flags::{CompiledPatternSets, ScanOutcome};
use crate::frontier::{FrontierPolicy, Precheck};
use crate::gate::{RequestGate, RequestPermit};
use crate::http::{
    AttemptOutcome, ChallengeSignal, FetchFailureKind, HttpSession, MAX_ATTEMPTS,
    MAX_REDIRECT_HOPS, MAX_RETRY_AFTER, detect_rendered_challenge, jittered_backoff,
};
use crate::metrics::{MetricsSnapshot, RunMetrics};
use crate::outputs::publish::{StageOutcome, StagedArtifact, cleanup_staged_artifact};
use crate::robots::{RobotsLoader, RobotsRules, origin_key};
use crate::run_dir;
use crate::store::queries::{
    AttemptRecord, CommitOutcome, DiscoveredItem, DiscoveryDisposition, FinalPageAccount, NewRun,
    OriginVerificationState, PageCommitData, ScanInsert, SessionMetadata, UrlCompletion, UrlKind,
};
use crate::store::{ClaimedUrl, Store};
use crate::url_scope::{ScopeInfo, canonicalize_url, is_in_scope, scope_host_key};
use crate::{RunId, Timestamp};

const LEASE_DURATION: Duration = Duration::from_secs(300);

pub(crate) enum VerificationCommand {
    Begin,
    Complete,
    Skip,
}

pub(crate) struct VerificationRequest {
    pub(crate) command: VerificationCommand,
    pub(crate) expected: PendingVerification,
    pub(crate) epoch: u64,
    pub(crate) responder: oneshot::Sender<Result<(), CrawlError>>,
}

/// Shared cancellation and exclusion control for a run.
pub(crate) struct RunControl {
    cancelled: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    pause_reason: std::sync::Mutex<Option<PauseReason>>,
    excluded_hosts: RwLock<HashSet<String>>,
    excluded_handled: RwLock<HashSet<String>>,
    revision: watch::Sender<u64>,
    verification_tx: mpsc::UnboundedSender<VerificationRequest>,
    verification_rx: Mutex<mpsc::UnboundedReceiver<VerificationRequest>>,
    verification_epoch: AtomicU64,
    verification_closed: std::sync::Mutex<bool>,
    verification_accepting: AtomicBool,
    verification_send_lock: std::sync::Mutex<()>,
}

impl RunControl {
    pub(crate) fn new() -> Self {
        let (revision, _receiver) = watch::channel(0_u64);
        let (verification_tx, verification_rx) = mpsc::unbounded_channel();
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            pause_reason: std::sync::Mutex::new(None),
            excluded_hosts: RwLock::new(HashSet::new()),
            excluded_handled: RwLock::new(HashSet::new()),
            revision,
            verification_tx,
            verification_rx: Mutex::new(verification_rx),
            verification_epoch: AtomicU64::new(0),
            verification_closed: std::sync::Mutex::new(false),
            verification_accepting: AtomicBool::new(false),
            verification_send_lock: std::sync::Mutex::new(()),
        }
    }

    pub(crate) fn cancelled_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    pub(crate) fn request_verification(
        &self,
        command: VerificationCommand,
        expected: PendingVerification,
        epoch: u64,
        responder: oneshot::Sender<Result<(), CrawlError>>,
    ) -> Result<(), CrawlError> {
        let _send_guard = self
            .verification_send_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let closed = self
            .verification_closed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *closed {
            return Err(CrawlError::Verification {
                message: "run supervisor is no longer accepting verification commands".to_owned(),
            });
        }
        if epoch != self.verification_epoch() {
            return Err(CrawlError::InvalidStateTransition {
                state: RunState::AwaitingVerification,
                action: "apply verification command to a stale pending verification".to_owned(),
            });
        }
        if !self.verification_accepting.load(Ordering::SeqCst) {
            return Err(CrawlError::InvalidStateTransition {
                state: RunState::AwaitingVerification,
                action: "apply verification command while verification retry is in progress"
                    .to_owned(),
            });
        }
        self.verification_tx
            .send(VerificationRequest {
                command,
                expected,
                epoch,
                responder,
            })
            .map_err(|_| CrawlError::Verification {
                message: "run supervisor is not accepting verification commands".to_owned(),
            })
    }

    pub(crate) fn verification_epoch(&self) -> u64 {
        self.verification_epoch.load(Ordering::SeqCst)
    }

    pub(crate) fn bump_verification_epoch(&self) -> u64 {
        self.verification_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    async fn recv_verification(&self) -> Option<VerificationRequest> {
        self.verification_rx.lock().await.recv().await
    }

    pub(crate) async fn reject_verification_requests(&self, state: RunState, action: &str) {
        let mut receiver = self.verification_rx.lock().await;
        let _send_guard = self
            .verification_send_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while let Ok(request) = receiver.try_recv() {
            let _ = request
                .responder
                .send(Err(CrawlError::InvalidStateTransition {
                    state,
                    action: action.to_owned(),
                }));
        }
    }

    pub(crate) async fn close_and_reject_verification_requests(&self, state: RunState) {
        let mut receiver = self.verification_rx.lock().await;
        let _send_guard = self
            .verification_send_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        {
            let mut closed = self
                .verification_closed
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *closed = true;
        }
        while let Ok(request) = receiver.try_recv() {
            let _ = request
                .responder
                .send(Err(CrawlError::InvalidStateTransition {
                    state,
                    action: "apply verification command after run ended".to_owned(),
                }));
        }
    }

    pub(crate) fn set_verification_accepting(&self, accepting: bool) {
        self.verification_accepting
            .store(accepting, Ordering::SeqCst);
    }

    pub(crate) fn request_pause(&self, reason: PauseReason) {
        if let Ok(mut requested) = self.pause_reason.lock()
            && requested.is_none()
        {
            *requested = Some(reason);
        }
        self.paused.store(true, Ordering::SeqCst);
        self.bump();
    }

    pub(crate) fn pause_reason(&self) -> Option<PauseReason> {
        self.pause_reason
            .lock()
            .ok()
            .and_then(|requested| *requested)
    }

    pub(crate) fn request_cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.bump();
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub(crate) fn mark_host_excluded(&self, host: &str) {
        if let Ok(mut excluded) = self.excluded_hosts.write() {
            excluded.insert(scope_host_key(host));
        }
        self.bump();
    }

    pub(crate) fn mark_host_exclusion_handled(&self, host: &str) {
        if let Ok(mut handled) = self.excluded_handled.write() {
            handled.insert(scope_host_key(host));
        }
        self.bump();
    }

    pub(crate) fn mark_excluded_hosts_handled(&self) {
        let hosts: Vec<String> = self
            .excluded_hosts
            .read()
            .map(|excluded| excluded.iter().cloned().collect())
            .unwrap_or_default();
        if hosts.is_empty() {
            return;
        }
        if let Ok(mut handled) = self.excluded_handled.write() {
            for host in hosts {
                handled.insert(host);
            }
        }
        self.bump();
    }

    pub(crate) fn is_host_exclusion_handled(&self, host: &str) -> bool {
        self.excluded_handled
            .read()
            .map(|handled| handled.contains(&scope_host_key(host)))
            .unwrap_or(false)
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub(crate) fn is_host_excluded(&self, host: &str) -> bool {
        self.excluded_hosts
            .read()
            .map(|excluded| excluded.contains(&scope_host_key(host)))
            .unwrap_or(false)
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }

    fn bump(&self) {
        self.revision
            .send_modify(|value| *value = value.wrapping_add(1));
    }
}

#[derive(Default)]
struct PendingEvents {
    logs: BTreeMap<u64, LogEntry>,
    progress: Option<(RunState, RunProgress)>,
    data_kinds: Vec<DataKind>,
}

pub(crate) struct EventEmitter {
    run_id: RunId,
    sender: mpsc::Sender<RunEvent>,
    next_seq: AtomicU64,
    lock: Mutex<()>,
    log_lock: Mutex<()>,
    pending: std::sync::Mutex<PendingEvents>,
    last_progress_emit: std::sync::Mutex<Option<Instant>>,
    last_data_emit: std::sync::Mutex<Option<Instant>>,
    last_periodic_metrics: std::sync::Mutex<MetricsSnapshot>,
    metrics: Option<Arc<RunMetrics>>,
}

impl EventEmitter {
    #[cfg(test)]
    pub(crate) fn new(
        run_id: RunId,
        sender: mpsc::Sender<RunEvent>,
        persisted_max_seq: u64,
    ) -> Self {
        Self::new_with_metrics(run_id, sender, persisted_max_seq, None)
    }

    pub(crate) fn new_with_metrics(
        run_id: RunId,
        sender: mpsc::Sender<RunEvent>,
        persisted_max_seq: u64,
        metrics: Option<Arc<RunMetrics>>,
    ) -> Self {
        let last_periodic_metrics = metrics
            .as_ref()
            .map(|metrics| metrics.snapshot())
            .unwrap_or_default();
        Self {
            run_id,
            sender,
            next_seq: AtomicU64::new(persisted_max_seq),
            lock: Mutex::new(()),
            log_lock: Mutex::new(()),
            pending: std::sync::Mutex::new(PendingEvents::default()),
            last_progress_emit: std::sync::Mutex::new(None),
            last_data_emit: std::sync::Mutex::new(None),
            last_periodic_metrics: std::sync::Mutex::new(last_periodic_metrics),
            metrics,
        }
    }

    /// Queue a fresh progress snapshot only when live telemetry is active or
    /// changed since the previous tick. This keeps long streaming requests
    /// reporting live bytes without emitting identical progress events (or
    /// scanning frontier progress) while an idle run awaits verification or a
    /// parked retry.
    pub(crate) fn queue_periodic_progress(&self, store: &Store) -> Result<(), CrawlError> {
        let Some(metrics) = &self.metrics else {
            return Ok(());
        };
        let current = metrics.snapshot();
        let should_queue = {
            let mut last = self
                .last_periodic_metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = current != *last;
            *last = current;
            current.in_flight_requests > 0 || changed
        };
        if !should_queue {
            return Ok(());
        }
        let mut snapshot = store.snapshot()?;
        metrics.apply_to_progress(&mut snapshot.progress);
        self.queue_progress(snapshot.state, snapshot.progress);
        Ok(())
    }

    pub(crate) async fn emit<F>(
        &self,
        store: &Store,
        at: &Timestamp,
        build: F,
    ) -> Result<RunEvent, CrawlError>
    where
        F: FnOnce(u64) -> RunEvent,
    {
        let _guard = self.lock.lock().await;
        self.emit_locked(store, at, build).await
    }

    async fn emit_locked<F>(
        &self,
        store: &Store,
        at: &Timestamp,
        build: F,
    ) -> Result<RunEvent, CrawlError>
    where
        F: FnOnce(u64) -> RunEvent,
    {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let event = build(seq);
        let payload = serde_json::to_string(&event).map_err(|error| CrawlError::Storage {
            path: None,
            message: format!("failed to serialize run event: {error}"),
        })?;
        store
            .record_event(seq, at, event.event_type(), &payload)
            .await?;
        let critical = matches!(
            event,
            RunEvent::RunStateChanged { .. }
                | RunEvent::RunFinished { .. }
                | RunEvent::VerificationRequired { .. }
                | RunEvent::VerificationResolved { .. }
        );
        if critical {
            // Terminal, lifecycle, and verification events must not be lost
            // merely because the channel is momentarily saturated. Bound the
            // wait so an abandoned receiver cannot stall the supervisor.
            if tokio::time::timeout(Duration::from_secs(5), self.sender.send(event.clone()))
                .await
                .is_err()
            {
                let _ = self.sender.try_send(event.clone());
            }
        } else {
            // Coalescable hints; a slow or dropped subscriber must not stall the run.
            let _ = self.sender.try_send(event.clone());
        }
        Ok(event)
    }

    pub(crate) fn queue_log(&self, entry: LogEntry) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.logs.insert(entry.seq, entry);
        }
    }

    pub(crate) fn queue_progress(&self, state: RunState, progress: RunProgress) {
        if let Ok(mut pending) = self.pending.lock() {
            pending.progress = Some((state, progress));
        }
    }

    pub(crate) fn queue_data_changed(&self, kinds: Vec<DataKind>) {
        if let Ok(mut pending) = self.pending.lock() {
            for kind in kinds {
                if !pending.data_kinds.contains(&kind) {
                    pending.data_kinds.push(kind);
                }
            }
        }
    }

    /// Flush coalesced log/progress/data events; progress is rate-limited to at
    /// most four updates per second.
    pub(crate) async fn flush_pending(&self, store: &Store) -> Result<(), CrawlError> {
        let _guard = self.lock.lock().await;
        self.flush_pending_locked(store, false).await
    }

    /// Try to flush coalesced events without waiting for another task that may
    /// be mid-emit while holding worker futures inside the supervisor.
    pub(crate) async fn try_flush_pending(&self, store: &Store) -> Result<(), CrawlError> {
        let Ok(_guard) = self.lock.try_lock() else {
            return Ok(());
        };
        self.flush_pending_locked(store, false).await
    }

    /// Flush pending logs/data immediately and force pending progress if due.
    pub(crate) async fn flush_all(&self, store: &Store) -> Result<(), CrawlError> {
        let _guard = self.lock.lock().await;
        self.flush_pending_locked(store, true).await
    }

    async fn flush_pending_locked(
        &self,
        store: &Store,
        terminal_flush: bool,
    ) -> Result<(), CrawlError> {
        let (logs, progress, data_kinds) = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let logs = std::mem::take(&mut pending.logs);
            let progress = pending.progress.take();
            let data_kinds = std::mem::take(&mut pending.data_kinds);
            (logs, progress, data_kinds)
        };
        let at = now_timestamp();
        if !logs.is_empty() {
            let run_id = self.run_id.clone();
            let entries: Vec<LogEntry> = logs.into_values().collect();
            self.emit_locked(store, &at, move |seq| RunEvent::RunLog {
                run_id,
                seq,
                entries,
            })
            .await?;
        }
        if let Some((state, mut progress)) = progress {
            if let Some(metrics) = &self.metrics {
                metrics.apply_to_progress(&mut progress);
            }
            let now = Instant::now();
            let due = {
                let mut last = self
                    .last_progress_emit
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let due =
                    last.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(300));
                if due {
                    *last = Some(now);
                    true
                } else {
                    false
                }
            };
            if due {
                let run_id = self.run_id.clone();
                self.emit_locked(store, &at, move |seq| RunEvent::RunProgress {
                    run_id,
                    seq,
                    state,
                    progress,
                })
                .await?;
            } else if !terminal_flush && let Ok(mut pending) = self.pending.lock() {
                pending.progress = Some((state, progress));
            }
        }
        if !data_kinds.is_empty() {
            let now = Instant::now();
            let due = {
                let mut last = self
                    .last_data_emit
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let due =
                    last.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(300));
                if due {
                    *last = Some(now);
                    true
                } else {
                    false
                }
            };
            if due {
                let run_id = self.run_id.clone();
                self.emit_locked(store, &at, move |seq| RunEvent::RunDataChanged {
                    run_id,
                    seq,
                    kinds: data_kinds,
                })
                .await?;
            } else if !terminal_flush && let Ok(mut pending) = self.pending.lock() {
                for kind in data_kinds {
                    if !pending.data_kinds.contains(&kind) {
                        pending.data_kinds.push(kind);
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn run_id(&self) -> &RunId {
        &self.run_id
    }

    pub(crate) fn seed_seq(&self, persisted_max_seq: u64) {
        self.next_seq.store(persisted_max_seq, Ordering::SeqCst);
    }

    pub(crate) fn seed_rate_limits(
        &self,
        progress_age: Option<Duration>,
        data_age: Option<Duration>,
    ) {
        let now = Instant::now();
        if let Ok(mut last) = self.last_progress_emit.lock() {
            *last = progress_age.and_then(|age| now.checked_sub(age));
        }
        if let Ok(mut last) = self.last_data_emit.lock() {
            *last = data_age.and_then(|age| now.checked_sub(age));
        }
    }

    pub(crate) async fn append_log(
        &self,
        store: &Store,
        level: LogLevel,
        message: &str,
    ) -> Result<LogEntry, CrawlError> {
        let _guard = self.log_lock.lock().await;
        let entry = store.append_log(level, message).await?;
        self.queue_log(entry.clone());
        Ok(entry)
    }
}

pub(crate) async fn emit_log(
    store: &Store,
    emitter: &EventEmitter,
    level: LogLevel,
    message: impl AsRef<str>,
) -> Result<LogEntry, CrawlError> {
    emitter.append_log(store, level, message.as_ref()).await
}

pub(crate) async fn emit_state_changed(
    store: &Store,
    emitter: &EventEmitter,
    state: RunState,
    pause_reason: Option<PauseReason>,
    error_summary: Option<String>,
    at: &Timestamp,
) -> Result<(), CrawlError> {
    emitter.flush_all(store).await?;
    let run_id = emitter.run_id().clone();
    let summary = error_summary.map(|summary| store.redact_text(&summary));
    emitter
        .emit(store, at, move |seq| RunEvent::RunStateChanged {
            run_id,
            seq,
            state,
            pause_reason,
            error_summary: summary,
            at: at.clone(),
        })
        .await?;
    Ok(())
}

pub(crate) async fn emit_progress(
    _store: &Store,
    emitter: &EventEmitter,
    state: RunState,
    progress: RunProgress,
    _at: &Timestamp,
) -> Result<(), CrawlError> {
    emitter.queue_progress(state, progress);
    Ok(())
}

/// Queue a fresh persisted progress snapshot with live telemetry applied when
/// the periodic tick observes active or changed live telemetry. Used by flush
/// ticks so long or streaming requests still produce live progress updates
/// even when URL counters do not change, while idle waits stay quiet.
pub(crate) fn queue_current_progress(
    store: &Store,
    emitter: &EventEmitter,
) -> Result<(), CrawlError> {
    emitter.queue_periodic_progress(store)
}

pub(crate) async fn emit_data_changed(
    _store: &Store,
    emitter: &EventEmitter,
    kinds: Vec<DataKind>,
) -> Result<(), CrawlError> {
    emitter.queue_data_changed(kinds);
    Ok(())
}

pub(crate) async fn emit_verification_required(
    store: &Store,
    emitter: &EventEmitter,
    pending: PendingVerification,
    at: &Timestamp,
) -> Result<(), CrawlError> {
    emitter.flush_pending(store).await?;
    let run_id = emitter.run_id().clone();
    emitter
        .emit(store, at, move |seq| RunEvent::VerificationRequired {
            run_id,
            seq,
            pending,
        })
        .await?;
    Ok(())
}

pub(crate) async fn emit_verification_resolved(
    store: &Store,
    emitter: &EventEmitter,
    host: String,
    outcome: VerificationOutcome,
    at: &Timestamp,
) -> Result<(), CrawlError> {
    emitter.flush_pending(store).await?;
    let run_id = emitter.run_id().clone();
    emitter
        .emit(store, at, move |seq| RunEvent::VerificationResolved {
            run_id,
            seq,
            host,
            outcome,
        })
        .await?;
    Ok(())
}

struct BrowserProvision {
    gateway: Option<Arc<dyn BrowserGateway>>,
    version: Option<String>,
    unavailable: bool,
}

fn provision_browser(
    spec: &CrawlRunSpec,
    config: &RunConfigSnapshot,
) -> Result<BrowserProvision, CrawlError> {
    if spec.js_mode == JsMode::Never {
        return Ok(BrowserProvision {
            gateway: None,
            version: None,
            unavailable: false,
        });
    }
    match test_browser_for(&config.registrable_domain) {
        Some(TestBrowserEntry::Gateway(gateway)) => Ok(BrowserProvision {
            version: gateway.browser_version(),
            gateway: Some(gateway),
            unavailable: false,
        }),
        Some(TestBrowserEntry::Unavailable) => {
            if spec.js_mode == JsMode::Always {
                Err(CrawlError::BrowserUnavailable {
                    message: "no Chromium browser (Chrome, Edge, or Chromium) is available for js_mode=always".to_owned(),
                })
            } else {
                Ok(BrowserProvision {
                    gateway: None,
                    version: None,
                    unavailable: true,
                })
            }
        }
        None => match detect_installed_browser() {
            Some(installation) => {
                let version = installation.version_label();
                let profile = profile_directory(&config.registrable_domain);
                let gateway: Arc<dyn BrowserGateway> =
                    Arc::new(ChromiumGateway::new(installation, profile));
                Ok(BrowserProvision {
                    gateway: Some(gateway),
                    version: Some(version),
                    unavailable: false,
                })
            }
            None => {
                if spec.js_mode == JsMode::Always {
                    Err(CrawlError::BrowserUnavailable {
                        message: "no Chromium browser (Chrome, Edge, or Chromium) is installed for js_mode=always".to_owned(),
                    })
                } else {
                    Ok(BrowserProvision {
                        gateway: None,
                        version: None,
                        unavailable: true,
                    })
                }
            }
        },
    }
}

struct BrowserRuntime {
    mode: JsMode,
    gateway: Option<Arc<dyn BrowserGateway>>,
    version: Option<String>,
    unavailable: bool,
    crashes: u32,
    disabled: bool,
    disabled_warning_emitted: bool,
}

impl BrowserRuntime {
    fn from_provision(mode: JsMode, provision: BrowserProvision) -> Self {
        Self {
            mode,
            gateway: provision.gateway,
            version: provision.version,
            unavailable: provision.unavailable,
            crashes: 0,
            disabled: false,
            disabled_warning_emitted: false,
        }
    }

    fn can_render(&self) -> bool {
        self.gateway.is_some() && !self.disabled
    }

    fn record_failure(&mut self, error: &BrowserRenderError) -> bool {
        if !error.counts_as_crash() {
            return false;
        }
        self.crashes = self.crashes.saturating_add(1);
        if self.crashes >= 2 && !self.disabled {
            self.disabled = true;
            self.disabled_warning_emitted = true;
            return true;
        }
        false
    }
}

struct SharedBrowser {
    inner: Mutex<BrowserRuntime>,
    verification_open: AtomicBool,
}

impl SharedBrowser {
    fn new(runtime: BrowserRuntime) -> Self {
        Self {
            inner: Mutex::new(runtime),
            verification_open: AtomicBool::new(false),
        }
    }

    fn verification_open(&self) -> bool {
        self.verification_open.load(Ordering::SeqCst)
    }

    fn mark_verification_open(&self) {
        self.verification_open.store(true, Ordering::SeqCst);
    }

    fn mark_verification_closed(&self) {
        self.verification_open.store(false, Ordering::SeqCst);
    }

    async fn close_verification_if_open(&self) -> Result<(), BrowserRenderError> {
        if !self.verification_open() {
            return Ok(());
        }
        let Some(gateway) = self.gateway().await else {
            self.mark_verification_closed();
            return Ok(());
        };
        let result = gateway.close_verification_browser().await;
        self.mark_verification_closed();
        result
    }

    async fn ensure_gateway(
        &self,
        store: &Store,
        emitter: &EventEmitter,
        registrable_domain: &str,
        control: &RunControl,
    ) -> Result<Option<Arc<dyn BrowserGateway>>, CrawlError> {
        let mut guard = self.inner.lock().await;
        ensure_browser_gateway(&mut guard, store, emitter, registrable_domain, control).await
    }

    async fn gateway(&self) -> Option<Arc<dyn BrowserGateway>> {
        self.inner.lock().await.gateway.clone()
    }

    async fn can_render(&self) -> bool {
        self.inner.lock().await.can_render()
    }

    async fn record_failure(&self, error: &BrowserRenderError) -> bool {
        self.inner.lock().await.record_failure(error)
    }

    async fn mode_flags(&self) -> (JsMode, bool, bool) {
        let guard = self.inner.lock().await;
        (guard.mode, guard.unavailable, guard.disabled)
    }

    async fn version(&self) -> Option<String> {
        self.inner.lock().await.version.clone()
    }

    async fn has_gateway(&self) -> bool {
        self.inner.lock().await.gateway.is_some()
    }

    async fn shutdown_gateway(&self) -> Result<(), BrowserRenderError> {
        let gateway = self.gateway().await;
        self.mark_verification_closed();
        match gateway {
            Some(gateway) => gateway.shutdown().await,
            None => Ok(()),
        }
    }
}

async fn ensure_browser_gateway(
    browser: &mut BrowserRuntime,
    store: &Store,
    emitter: &EventEmitter,
    registrable_domain: &str,
    control: &RunControl,
) -> Result<Option<Arc<dyn BrowserGateway>>, CrawlError> {
    if let Some(gateway) = browser.gateway.clone() {
        gateway.set_cancellation_flag(control.cancelled_flag());
        return Ok(Some(gateway));
    }
    if browser.unavailable {
        // A lazy lookup may still find a test/real browser registered later.
    }
    let provisioned = match test_browser_for(registrable_domain) {
        Some(TestBrowserEntry::Gateway(gateway)) => {
            Some((gateway.clone(), gateway.browser_version()))
        }
        Some(TestBrowserEntry::Unavailable) => {
            browser.unavailable = true;
            None
        }
        None => match detect_installed_browser() {
            Some(installation) => {
                let version = installation.version_label();
                let profile = profile_directory(registrable_domain);
                let gateway: Arc<dyn BrowserGateway> =
                    Arc::new(ChromiumGateway::new(installation, profile));
                Some((gateway, Some(version)))
            }
            None => {
                browser.unavailable = true;
                None
            }
        },
    };
    let Some((gateway, version)) = provisioned else {
        return Ok(None);
    };
    browser.unavailable = false;
    gateway.set_cancellation_flag(control.cancelled_flag());
    browser.gateway = Some(Arc::clone(&gateway));
    if browser.version.is_none() {
        browser.version = version.clone();
        if let Some(version) = version {
            store.set_browser_version(Some(version.clone())).await?;
            emit_log(
                store,
                emitter,
                LogLevel::Info,
                format!("Detected browser: {version}"),
            )
            .await?;
        }
    }
    Ok(Some(gateway))
}

enum RenderAttempt {
    Paused,
    Success {
        outcome: RenderOutcome,
        redirect_links: Vec<LinkRow>,
        blocked_count: u64,
    },
    Cancelled,
    Unavailable,
    Failed {
        message: String,
        label: &'static str,
        disabled_now: bool,
    },
}

enum StageFlow {
    Continue,
    StaleLease,
    ExcludedHost,
}

/// Start a run and spawn its recursive supervisor task.
pub(crate) async fn start_run(
    run_dir: &Path,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
    gate: Arc<RequestGate>,
    events: mpsc::Sender<RunEvent>,
) -> Result<CrawlHandle, CrawlError> {
    let config = spec.snapshot()?;
    let filters = FrontierPolicy::new(&spec)?;
    filters.validate_seed(&config.root_url)?;
    let compiled_flags = CompiledPatternSets::compile(&spec.pattern_sets)?;
    let provision = provision_browser(&spec, &config)?;
    run_dir::validate_run_dir(run_dir)?;
    run_dir::create_run_layout(run_dir)?;
    let lock = acquire_run_ownership(run_dir, RunState::Queued)?;

    let run_id = clean_id(spec.run_id.clone()).unwrap_or_else(|| Uuid::now_v7().to_string());
    let site_id = clean_id(spec.site_id.clone());
    let batch_id = clean_id(spec.batch_id.clone());
    let original_root_url = spec.root_url.trim().to_owned();

    let store = Store::open_in_run_dir(run_dir)?;
    store.set_redaction_secrets(&secrets);
    match store.load_run() {
        Ok(existing) => {
            return Err(CrawlError::InvalidStateTransition {
                state: existing.state,
                action: "start a run in an already initialized run directory".to_owned(),
            });
        }
        Err(CrawlError::NotFound { .. }) => {}
        Err(error) => return Err(error),
    }
    let created_at = now_timestamp();
    store
        .initialize_run(NewRun {
            run_id: run_id.clone(),
            site_id: site_id.clone(),
            batch_id: batch_id.clone(),
            original_root_url,
            config,
            created_at: created_at.clone(),
        })
        .await?;
    if let Some(version) = provision.version.clone() {
        store.set_browser_version(Some(version)).await?;
    }
    let metrics = crate::metrics::fresh_metrics_for_run_dir(run_dir, &run_id, &created_at);
    store.attach_metrics(Arc::clone(&metrics));

    let persisted_max_seq = store.max_event_seq()?;
    let emitter = Arc::new(EventEmitter::new_with_metrics(
        run_id.clone(),
        events,
        persisted_max_seq,
        Some(metrics),
    ));
    let control = Arc::new(RunControl::new());
    let handle = spawn_run_task(
        store,
        run_dir,
        spec,
        secrets,
        compiled_flags,
        provision,
        gate,
        run_id,
        emitter,
        control,
        lock,
        false,
    );
    Ok(handle)
}

/// Resume a paused or interrupted run over durable state, or initialize a
/// fresh store when the run directory has no `run.db` yet.
pub(crate) async fn resume_run(
    run_dir: &Path,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
    gate: Arc<RequestGate>,
    events: mpsc::Sender<RunEvent>,
) -> Result<CrawlHandle, CrawlError> {
    spec.validate()?;
    run_dir::validate_run_dir(run_dir)?;
    let db_path = run_dir::database_path(run_dir);
    if !db_path.is_file() {
        return start_run(run_dir, spec, secrets, gate, events).await;
    }

    let store = Store::open_in_run_dir(run_dir)?;
    store.set_redaction_secrets(&secrets);
    let stored = match store.load_run() {
        Ok(stored) => stored,
        Err(CrawlError::NotFound { .. }) => {
            return start_run(run_dir, spec, secrets, gate, events).await;
        }
        Err(error) => return Err(error),
    };
    if stored.state.is_terminal() {
        // Intentional KI-15 repair side effect: terminal runs still reject
        // resume, but a stale/partial/missing manifest or output set is
        // regenerated under the ownership lock before returning the error.
        let _lock = acquire_run_ownership(run_dir, stored.state)?;
        let stored = store.load_run()?;
        if manifest_is_stale(&store, run_dir, &stored) {
            store.export_snapshot().await?;
        }
        return Err(CrawlError::InvalidStateTransition {
            state: stored.state,
            action: "resume a terminal run".to_owned(),
        });
    }

    let lock = acquire_run_ownership(run_dir, stored.state)?;
    store.verify_writable().await?;
    let metrics =
        crate::metrics::resume_metrics_for_run_dir(run_dir, &stored.run_id, &stored.created_at);
    store.attach_metrics(Arc::clone(&metrics));
    let now = now_timestamp();
    store.requeue_in_flight(&now).await?;
    let max_seq = store.max_event_seq()?;
    let emitter = Arc::new(EventEmitter::new_with_metrics(
        stored.run_id.clone(),
        events,
        max_seq,
        Some(metrics),
    ));
    if let Ok((progress_at, data_at)) = store.latest_rate_event_times() {
        let now = Utc::now();
        let recent_age = |timestamp: Option<String>| {
            timestamp
                .and_then(|value| parse_timestamp(&value))
                .and_then(|at| (now - at).to_std().ok())
                .filter(|age| *age < Duration::from_millis(300))
        };
        emitter.seed_rate_limits(recent_age(progress_at), recent_age(data_at));
    }
    let control = Arc::new(RunControl::new());
    cleanup_pending_artifacts(&store, run_dir, &emitter).await?;
    let stored = store.load_run()?;
    if manifest_is_stale(&store, run_dir, &stored) {
        store.export_snapshot().await?;
    }
    let effective_spec = spec_from_stored(&stored, &spec);
    let config = stored.config.clone();
    let filters = FrontierPolicy::new(&effective_spec)?;
    filters.validate_seed(&config.root_url)?;
    let compiled_flags = CompiledPatternSets::compile(&effective_spec.pattern_sets)?;
    let provision = provision_browser(&effective_spec, &config)?;
    if let Some(version) = provision.version.clone() {
        store.set_browser_version(Some(version)).await?;
    }
    // Transition persisted state before returning the handle so an immediate
    // snapshot after resume already observes the resumed state, and the first
    // resumed event is the state change seeded above the pre-pause max seq.
    let startup_state = if stored.pending_verification.is_some() {
        RunState::AwaitingVerification
    } else {
        RunState::Running
    };
    let startup_at = now_timestamp();
    store
        .set_state(startup_state, None, None, &startup_at)
        .await?;
    emit_state_changed(
        &store,
        emitter.as_ref(),
        startup_state,
        None,
        None,
        &startup_at,
    )
    .await?;
    let handle = spawn_run_task(
        store,
        run_dir,
        effective_spec,
        secrets,
        compiled_flags,
        provision,
        gate,
        stored.run_id.clone(),
        emitter,
        control,
        lock,
        true,
    );
    Ok(handle)
}

fn spec_from_stored(stored: &crate::store::StoredRun, provided: &CrawlRunSpec) -> CrawlRunSpec {
    let cfg = &stored.config;
    let _ = provided;
    CrawlRunSpec {
        run_id: Some(stored.run_id.clone()),
        site_id: stored.site_id.clone(),
        batch_id: stored.batch_id.clone(),
        root_url: cfg.root_url.clone(),
        per_site_concurrency: cfg.per_site_concurrency,
        request_delay_ms: cfg.request_delay_ms,
        max_depth: cfg.max_depth,
        max_pages: cfg.max_pages,
        url_include_patterns: cfg.url_include_patterns.clone(),
        url_exclude_patterns: cfg.url_exclude_patterns.clone(),
        respect_robots_txt: cfg.respect_robots_txt,
        js_mode: cfg.js_mode,
        save_raw_responses: cfg.save_raw_responses,
        mirror_site: cfg.mirror_site,
        browser_fallback_enabled: cfg.browser_fallback_enabled,
        pattern_sets: cfg.pattern_sets.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_run_task(
    store: Store,
    run_dir: &Path,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
    compiled_flags: CompiledPatternSets,
    provision: BrowserProvision,
    gate: Arc<RequestGate>,
    run_id: RunId,
    emitter: Arc<EventEmitter>,
    control: Arc<RunControl>,
    lock: RunOwnershipLock,
    resumed: bool,
) -> CrawlHandle {
    let (completion_tx, _completion_rx) = watch::channel::<Option<Result<(), CrawlError>>>(None);
    let handle = CrawlHandle {
        inner: Arc::new(HandleInner {
            store: store.clone(),
            run_id,
            output_dir: run_dir.to_path_buf(),
            completion: completion_tx.clone(),
            emitter: Arc::clone(&emitter),
            control: Arc::clone(&control),
        }),
    };
    let task_run_dir = run_dir.to_path_buf();
    let task_mode = spec.js_mode;
    let task_browser = BrowserRuntime::from_provision(task_mode, provision);
    if let Some(gateway) = &task_browser.gateway {
        gateway.set_cancellation_flag(control.cancelled_flag());
    }
    tokio::spawn(async move {
        let lock_guard = lock;
        let result = std::panic::AssertUnwindSafe(run_with_fallback(
            store,
            task_run_dir,
            spec,
            secrets,
            compiled_flags,
            task_browser,
            gate,
            emitter,
            control,
            resumed,
        ))
        .catch_unwind()
        .await
        .unwrap_or_else(|_| {
            Err(CrawlError::Storage {
                path: None,
                message: "crawler supervisor task crashed".to_owned(),
            })
        });
        // Release the per-run ownership lock before publishing completion so
        // a caller can resume immediately after pause/cancel returns.
        drop(lock_guard);
        // `send_replace` updates the watch value even when no receiver is
        // subscribed yet, so a fast run cannot lose its completion result
        // before a later `wait()` subscribes.
        completion_tx.send_replace(Some(result));
    });
    handle
}

/// Finalize cancellation for a paused or interrupted run without an active
/// supervisor.
pub(crate) async fn cancel_inactive_run(inner: &HandleInner) -> Result<RunSnapshot, CrawlError> {
    let snapshot = inner.store.snapshot()?;
    if snapshot.state.is_terminal() {
        return Err(CrawlError::InvalidStateTransition {
            state: snapshot.state,
            action: "cancel a terminal run".to_owned(),
        });
    }
    let _lock = acquire_run_ownership(&inner.output_dir, snapshot.state)?;
    let snapshot = inner.store.snapshot()?;
    if snapshot.state.is_terminal() {
        return Err(CrawlError::InvalidStateTransition {
            state: snapshot.state,
            action: "cancel a terminal run".to_owned(),
        });
    }
    inner.emitter.seed_seq(inner.store.max_event_seq()?);
    inner.control.request_cancel();
    finalize_cancel(
        &inner.store,
        &inner.output_dir,
        &inner.emitter,
        &inner.control,
        None,
    )
    .await?;
    inner
        .control
        .close_and_reject_verification_requests(RunState::Cancelled)
        .await;
    inner.store.snapshot()
}

#[allow(clippy::too_many_arguments)]
async fn run_with_fallback(
    store: Store,
    run_dir: PathBuf,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
    compiled_flags: CompiledPatternSets,
    browser: BrowserRuntime,
    gate: Arc<RequestGate>,
    emitter: Arc<EventEmitter>,
    control: Arc<RunControl>,
    resumed: bool,
) -> Result<(), CrawlError> {
    let shared_browser = SharedBrowser::new(browser);
    let result = run_supervisor(
        &store,
        &run_dir,
        &spec,
        &secrets,
        &compiled_flags,
        &shared_browser,
        &gate,
        &emitter,
        &control,
        resumed,
    )
    .await;
    let _ = shared_browser.close_verification_if_open().await;
    let _ = shared_browser.shutdown_gateway().await;
    if let Err(error) = &result {
        let needs_fallback = match store.load_run() {
            Ok(run) => matches!(
                run.state,
                RunState::Queued | RunState::Running | RunState::AwaitingVerification
            ),
            Err(_) => false,
        };
        if needs_fallback {
            let at = now_timestamp();
            let (state, pause_reason) = match error {
                CrawlError::Storage { .. } => (RunState::Paused, Some(PauseReason::StorageError)),
                _ => (RunState::Failed, None),
            };
            let _ = store.requeue_in_flight(&at).await;
            if state == RunState::Failed {
                control.bump_verification_epoch();
                let _ = store.set_pending_verification(None).await;
            }
            let summary = error.to_string();
            let _ = store
                .set_state(state, pause_reason, Some(summary.clone()), &at)
                .await;
            let _ =
                emit_state_changed(&store, &emitter, state, pause_reason, Some(summary), &at).await;
        }
    }
    control.mark_excluded_hosts_handled();
    let final_state = store
        .snapshot()
        .map(|snapshot| snapshot.state)
        .unwrap_or(RunState::Failed);
    control
        .close_and_reject_verification_requests(final_state)
        .await;
    result
}

#[derive(Clone, Copy)]
struct PacingStamp {
    clock: DateTime<Utc>,
    wall: Instant,
}

pub(crate) struct OriginPacer {
    last_started: std::sync::Mutex<HashMap<String, PacingStamp>>,
    clock: Arc<dyn Clock>,
}

impl OriginPacer {
    pub(crate) fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            last_started: std::sync::Mutex::new(HashMap::new()),
            clock,
        }
    }

    pub(crate) fn mark(&self, origin: &str) {
        if let Ok(mut started) = self.last_started.lock() {
            started.insert(
                origin.to_owned(),
                PacingStamp {
                    clock: self.clock.now(),
                    wall: Instant::now(),
                },
            );
        }
    }

    fn remaining_from(&self, stamp: PacingStamp, delay: Duration) -> Duration {
        let clock_elapsed = (self.clock.now() - stamp.clock)
            .to_std()
            .unwrap_or_default();
        if self.clock.pacing_wall_fallback() {
            let wall_elapsed = stamp.wall.elapsed();
            if clock_elapsed >= delay || wall_elapsed >= delay {
                return Duration::ZERO;
            }
            let clock_remaining = delay.saturating_sub(clock_elapsed);
            let wall_remaining = delay.saturating_sub(wall_elapsed);
            return clock_remaining.min(wall_remaining);
        }
        delay.saturating_sub(clock_elapsed)
    }

    pub(crate) fn remaining(&self, origin: &str, delay: Duration) -> Duration {
        if delay.is_zero() {
            return Duration::ZERO;
        }
        let Ok(started) = self.last_started.lock() else {
            return Duration::ZERO;
        };
        let Some(last) = started.get(origin).copied() else {
            return Duration::ZERO;
        };
        self.remaining_from(last, delay)
    }

    fn reserve_if_due(&self, origin: &str, delay: Duration) -> Option<Duration> {
        if delay.is_zero() {
            return None;
        }
        let mut started = self
            .last_started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(last) = started.get(origin).copied() {
            let remaining = self.remaining_from(last, delay);
            if !remaining.is_zero() {
                return Some(remaining);
            }
        }
        started.insert(
            origin.to_owned(),
            PacingStamp {
                clock: self.clock.now(),
                wall: Instant::now(),
            },
        );
        None
    }

    /// Wait until this origin appears due without reserving its pacing slot.
    async fn wait_until_due(
        &self,
        origin: &str,
        delay: Duration,
        control: &RunControl,
        host: &str,
        receiver: &mut watch::Receiver<u64>,
    ) -> WaitOutcome {
        loop {
            if let Some(state) = control_state(control, host) {
                return state;
            }
            let remaining = self.remaining(origin, delay);
            if remaining.is_zero() {
                return WaitOutcome::Ready;
            }
            let sleep_for = remaining
                .min(Duration::from_millis(25))
                .max(Duration::from_millis(1));
            tokio::select! {
                () = tokio::time::sleep(sleep_for) => {}
                changed = receiver.changed() => {
                    if changed.is_err() {
                        return WaitOutcome::Ready;
                    }
                }
            }
        }
    }

    /// Atomically reserve the pacing window if the origin is due now. Returns
    /// the time still to wait when another request reserved it first.
    pub(crate) fn try_reserve(&self, origin: &str, delay: Duration) -> Option<Duration> {
        self.reserve_if_due(origin, delay)
    }

    /// Wait until an origin is due without reserving its pacing slot (used by
    /// robots fetches before acquiring the shared gate permit).
    pub(crate) async fn wait_until_due_uncontrolled(&self, origin: &str, delay: Duration) {
        if delay.is_zero() {
            return;
        }
        loop {
            let remaining = self.remaining(origin, delay);
            if remaining.is_zero() {
                return;
            }
            let sleep_for = remaining
                .min(Duration::from_millis(25))
                .max(Duration::from_millis(1));
            tokio::time::sleep(sleep_for).await;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitOutcome {
    Ready,
    Paused,
    Cancelled,
    HostExcluded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessOutcome {
    Continue,
    Parked,
    Paused,
    Cancelled,
}

#[derive(Default)]
struct CommitExtras {
    matches: Vec<MatchRow>,
    scan: Option<ScanInsert>,
    raw_skipped: bool,
    staged_artifacts: Vec<StagedArtifact>,
    final_page: Option<FinalPageAccount>,
}

fn control_state(control: &RunControl, host: &str) -> Option<WaitOutcome> {
    if control.is_cancelled() {
        Some(WaitOutcome::Cancelled)
    } else if control.is_paused() {
        Some(WaitOutcome::Paused)
    } else if control.is_host_excluded(host) {
        Some(WaitOutcome::HostExcluded)
    } else {
        None
    }
}

/// Stop state used while a network request is already in flight: pause lets
/// the in-flight request complete within the pause grace window.
fn prompt_control_state(control: &RunControl, host: &str) -> Option<WaitOutcome> {
    if control.is_cancelled() {
        Some(WaitOutcome::Cancelled)
    } else if control.is_host_excluded(host) {
        Some(WaitOutcome::HostExcluded)
    } else {
        None
    }
}

enum FetchStep {
    Outcome(AttemptOutcome),
    Paused,
    Cancelled,
    HostExcluded,
}

struct SessionRefresh<'a> {
    store: &'a Store,
    emitter: &'a EventEmitter,
    control: &'a RunControl,
    browser: &'a SharedBrowser,
    scope_info: &'a ScopeInfo,
    clock: &'a Arc<dyn Clock>,
    fetcher: &'a HttpSession,
    site_semaphore: &'a tokio::sync::Semaphore,
}

impl SessionRefresh<'_> {
    async fn ensure_gateway(&mut self) -> Result<Option<Arc<dyn BrowserGateway>>, CrawlError> {
        self.browser
            .ensure_gateway(
                self.store,
                self.emitter,
                &self.scope_info.registrable_domain,
                self.control,
            )
            .await
    }

    fn needs_refresh(&self, origin: &str) -> bool {
        self.fetcher
            .jar()
            .is_some_and(|jar| jar.needs_ttl_refresh(origin, self.clock.now()))
    }

    async fn ensure_fresh(&mut self, origin: &str) -> Result<bool, CrawlError> {
        let Some(jar) = self.fetcher.jar().cloned() else {
            return Ok(false);
        };
        let now = self.clock.now();
        if !jar.needs_ttl_refresh(origin, now) {
            return Ok(false);
        }
        let Some(gateway) = self.ensure_gateway().await? else {
            jar.defer_ttl_refresh(origin, now);
            emit_log(
                self.store,
                self.emitter,
                LogLevel::Warn,
                format!(
                    "Harvested session for {origin} expired after 15 minutes, but no Chromium browser is available to re-harvest the persistent profile"
                ),
            )
            .await?;
            return Ok(false);
        };
        let request = ProfileHarvestRequest {
            profile_dir: profile_directory(&self.scope_info.registrable_domain),
        };
        match gateway.harvest_profile_session(request).await {
            Ok(snapshot) => {
                let redaction = jar.apply_harvest(origin, &snapshot, self.clock.now());
                self.store.add_cookie_redaction(redaction);
                self.store
                    .set_session_metadata(SessionMetadata {
                        harvested_at: Some(self.clock.now_timestamp()),
                        user_agent: snapshot.user_agent.clone(),
                    })
                    .await?;
                emit_log(
                    self.store,
                    self.emitter,
                    LogLevel::Info,
                    format!(
                        "Refreshed browser session snapshot for {origin} from the persistent profile"
                    ),
                )
                .await?;
                Ok(true)
            }
            Err(error) => {
                let message = self.store.redact_text(&format!(
                    "Browser session refresh harvest failed for {origin}: {}",
                    error.message()
                ));
                emit_log(self.store, self.emitter, LogLevel::Warn, message).await?;
                jar.defer_ttl_refresh(origin, self.clock.now());
                Ok(false)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_once_controlled(
    fetcher: &HttpSession,
    url: &Url,
    control: &RunControl,
    host: &str,
    gate: &RequestGate,
    pacer: &OriginPacer,
    origin: &str,
    delay: Duration,
    session: &mut SessionRefresh<'_>,
) -> Result<(FetchStep, bool), CrawlError> {
    let mut receiver = control.subscribe();
    if let Some(state) = control_state(control, host) {
        return Ok((stop_fetch_step(state), false));
    }
    let mut ttl_refreshed = match session.ensure_fresh(origin).await {
        Ok(refreshed) => refreshed,
        Err(error) => return Err(error),
    };
    if let Some(state) = control_state(control, host) {
        return Ok((stop_fetch_step(state), false));
    }
    // Wait for per-origin pacing before taking any request slots so a waiting
    // origin never blocks slots needed by other origins. After both request
    // permits are held, atomically reserve the pacing window; if another
    // request for this origin reserved it first, release the permits and wait.
    let (permit, site_permit) = loop {
        match pacer
            .wait_until_due(origin, delay, control, host, &mut receiver)
            .await
        {
            WaitOutcome::Ready => {}
            state => return Ok((stop_fetch_step(state), ttl_refreshed)),
        }
        // Per-run site concurrency permit.
        let site_permit = {
            let acquire = session.site_semaphore.acquire();
            tokio::pin!(acquire);
            loop {
                if let Some(state) = control_state(control, host) {
                    return Ok((stop_fetch_step(state), ttl_refreshed));
                }
                tokio::select! {
                    permit = &mut acquire => break permit,
                    changed = receiver.changed() => {
                        if changed.is_err() {
                            return Err(CrawlError::Storage {
                                path: None,
                                message: "run control channel closed while waiting for a site slot"
                                    .to_owned(),
                            });
                        }
                    }
                }
            }
        };
        if let Some(state) = control_state(control, host) {
            drop(site_permit);
            return Ok((stop_fetch_step(state), ttl_refreshed));
        }
        // Shared app-wide request gate (live-adjustable).
        let permit: RequestPermit<'_> = {
            let acquire = gate.acquire();
            tokio::pin!(acquire);
            loop {
                if let Some(state) = control_state(control, host) {
                    drop(site_permit);
                    return Ok((stop_fetch_step(state), ttl_refreshed));
                }
                tokio::select! {
                    permit = &mut acquire => break permit,
                    changed = receiver.changed() => {
                        if changed.is_err() {
                            drop(site_permit);
                            return Err(CrawlError::Storage {
                                path: None,
                                message: "run control channel closed while waiting for a slot"
                                    .to_owned(),
                            });
                        }
                    }
                }
            }
        };
        if let Some(state) = control_state(control, host) {
            drop(permit);
            drop(site_permit);
            return Ok((stop_fetch_step(state), ttl_refreshed));
        }
        // Session freshness can expire while waiting for pacing or permits.
        // Release slots, re-harvest, and reacquire before sending.
        if session.needs_refresh(origin) {
            drop(permit);
            drop(site_permit);
            if session.ensure_fresh(origin).await? {
                ttl_refreshed = true;
            }
            continue;
        }
        if let Some(remaining) = pacer.try_reserve(origin, delay) {
            drop(permit);
            drop(site_permit);
            let sleep_for = remaining
                .min(Duration::from_millis(25))
                .max(Duration::from_millis(1));
            tokio::select! {
                () = tokio::time::sleep(sleep_for) => {}
                changed = receiver.changed() => {
                    if changed.is_err() {
                        return Ok((FetchStep::HostExcluded, ttl_refreshed));
                    }
                }
            }
            continue;
        }
        break (permit, site_permit);
    };
    let fetch_future = fetcher.fetch_once(url);
    tokio::pin!(fetch_future);
    let result = loop {
        tokio::select! {
            outcome = &mut fetch_future => break Some(outcome),
            changed = receiver.changed() => {
                if changed.is_err() {
                    drop(permit);
                    drop(site_permit);
                    return Err(CrawlError::Storage {
                        path: None,
                        message: "run control channel closed during fetch".to_owned(),
                    });
                }
                if let Some(state) = prompt_control_state(control, host) {
                    break match state {
                        WaitOutcome::Cancelled => None,
                        WaitOutcome::HostExcluded => None,
                        _ => None,
                    };
                }
            }
        }
    };
    drop(permit);
    drop(site_permit);
    match result {
        Some(outcome) => Ok((FetchStep::Outcome(outcome), ttl_refreshed)),
        None => {
            if control.is_cancelled() {
                Ok((FetchStep::Cancelled, ttl_refreshed))
            } else {
                Ok((FetchStep::HostExcluded, ttl_refreshed))
            }
        }
    }
}

fn stop_fetch_step(state: WaitOutcome) -> FetchStep {
    match state {
        WaitOutcome::Paused => FetchStep::Paused,
        WaitOutcome::Cancelled => FetchStep::Cancelled,
        WaitOutcome::HostExcluded | WaitOutcome::Ready => FetchStep::HostExcluded,
    }
}

struct VerificationRetryState {
    origin: String,
    host: String,
    url_key: String,
    trigger_url: String,
    previous_attempt: u8,
    responder: Option<oneshot::Sender<Result<(), CrawlError>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VerificationGatePhase {
    Idle = 0,
    AwaitingCommand = 1,
    Retrying = 2,
}

struct VerificationGate {
    phase: AtomicU8,
}

impl VerificationGate {
    fn new() -> Self {
        Self {
            phase: AtomicU8::new(VerificationGatePhase::Idle as u8),
        }
    }

    fn phase(&self) -> VerificationGatePhase {
        match self.phase.load(Ordering::SeqCst) {
            1 => VerificationGatePhase::AwaitingCommand,
            2 => VerificationGatePhase::Retrying,
            _ => VerificationGatePhase::Idle,
        }
    }

    fn is_active(&self) -> bool {
        self.phase() != VerificationGatePhase::Idle
    }

    fn set_awaiting(&self) {
        self.phase.store(
            VerificationGatePhase::AwaitingCommand as u8,
            Ordering::SeqCst,
        );
    }

    fn set_retrying(&self) {
        self.phase
            .store(VerificationGatePhase::Retrying as u8, Ordering::SeqCst);
    }

    fn clear(&self) {
        self.phase
            .store(VerificationGatePhase::Idle as u8, Ordering::SeqCst);
    }
}

struct VerificationAcceptingGuard<'a> {
    control: &'a RunControl,
}

impl<'a> VerificationAcceptingGuard<'a> {
    fn new(control: &'a RunControl) -> Self {
        control.set_verification_accepting(true);
        Self { control }
    }
}

impl Drop for VerificationAcceptingGuard<'_> {
    fn drop(&mut self) {
        self.control.set_verification_accepting(false);
    }
}

enum ChallengeDecision {
    Retry,
    BrowserOnly,
    Deferred,
    Continue,
    Paused,
    Cancelled,
    Excluded,
}

enum RenderedChallengeAction {
    Retry,
    BrowserOnly,
    Deferred,
    Continue,
    Paused,
    Cancelled,
}

enum RetryFailureResolution {
    NotVerificationRetry,
    SwitchedToBrowserOnly,
    SettledFailure,
}

enum WaitAction {
    Retry(oneshot::Sender<Result<(), CrawlError>>),
    Skip,
    Excluded,
    Paused,
    Cancelled,
}

struct RunContext<'a> {
    store: &'a Store,
    emitter: &'a EventEmitter,
    control: &'a RunControl,
    spec: &'a CrawlRunSpec,
    scope_info: &'a ScopeInfo,
    filters: &'a FrontierPolicy,
    compiled_flags: &'a CompiledPatternSets,
    fetcher: &'a HttpSession,
    robots: Option<&'a RobotsLoader>,
    gate: &'a RequestGate,
    pacer: Arc<OriginPacer>,
    browser: &'a SharedBrowser,
    site_semaphore: &'a tokio::sync::Semaphore,
    render_slot: Arc<tokio::sync::Mutex<()>>,
    verification_lock: Arc<tokio::sync::Mutex<()>>,
    verification_gate: Arc<VerificationGate>,
    clock: Arc<dyn Clock>,
    verification_retry: Arc<std::sync::Mutex<Option<VerificationRetryState>>>,
    deferred_responders: Vec<oneshot::Sender<Result<(), CrawlError>>>,
}

enum RulesControl {
    Rules(Option<RobotsRules>),
    ClaimStopped(WaitOutcome),
    TargetExcluded,
}

enum TargetCheck {
    Disposition(DiscoveryDisposition),
    ClaimStopped(WaitOutcome),
}

impl<'a> RunContext<'a> {
    async fn rules_for(
        &self,
        url: &Url,
        target_host: &str,
        claim_host: &str,
    ) -> Result<RulesControl, CrawlError> {
        let Some(loader) = self.robots else {
            return Ok(RulesControl::Rules(None));
        };
        let mut receiver = self.control.subscribe();
        let future = loader.rules_for_paced(
            url,
            self.store,
            self.gate,
            &self.pacer,
            self.spec.request_delay_ms,
        );
        tokio::pin!(future);
        loop {
            if self.control.is_cancelled() {
                return Ok(RulesControl::ClaimStopped(WaitOutcome::Cancelled));
            }
            if self.control.is_host_excluded(claim_host)
                || self.store.is_host_excluded(claim_host)?
            {
                return Ok(RulesControl::ClaimStopped(WaitOutcome::HostExcluded));
            }
            if target_host != claim_host
                && (self.control.is_host_excluded(target_host)
                    || self.store.is_host_excluded(target_host)?)
            {
                return Ok(RulesControl::TargetExcluded);
            }
            tokio::select! {
                result = &mut future => return Ok(RulesControl::Rules(Some(result?))),
                changed = receiver.changed() => {
                    if changed.is_err() {
                        return Ok(RulesControl::Rules(Some(future.await?)));
                    }
                }
            }
        }
    }

    fn effective_delay(&self, rules: Option<&RobotsRules>) -> Duration {
        let mut delay = Duration::from_millis(self.spec.request_delay_ms);
        if let Some(rules) = rules
            && let Some(crawl_delay) = rules.crawl_delay()
        {
            delay = delay.max(crawl_delay);
        }
        delay
    }

    async fn ensure_gateway(&mut self) -> Result<Option<Arc<dyn BrowserGateway>>, CrawlError> {
        self.browser
            .ensure_gateway(
                self.store,
                self.emitter,
                &self.scope_info.registrable_domain,
                self.control,
            )
            .await
    }

    fn fork(&self) -> RunContext<'_> {
        RunContext {
            store: self.store,
            emitter: self.emitter,
            control: self.control,
            spec: self.spec,
            scope_info: self.scope_info,
            filters: self.filters,
            compiled_flags: self.compiled_flags,
            fetcher: self.fetcher,
            robots: self.robots,
            gate: self.gate,
            pacer: Arc::clone(&self.pacer),
            browser: self.browser,
            site_semaphore: self.site_semaphore,
            render_slot: Arc::clone(&self.render_slot),
            verification_lock: Arc::clone(&self.verification_lock),
            verification_gate: Arc::clone(&self.verification_gate),
            clock: Arc::clone(&self.clock),
            verification_retry: Arc::clone(&self.verification_retry),
            deferred_responders: Vec::new(),
        }
    }

    fn verification_owner_matches(&self, claim: &ClaimedUrl) -> bool {
        let guard = self
            .verification_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .as_ref()
            .is_some_and(|session| session.url_key == claim.url_key)
    }

    fn verification_session_snapshot(&self) -> Option<(String, String, String, String, u8)> {
        let guard = self
            .verification_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_ref().map(|session| {
            (
                session.origin.clone(),
                session.host.clone(),
                session.url_key.clone(),
                session.trigger_url.clone(),
                session.previous_attempt,
            )
        })
    }

    fn set_verification_session(&self, session: VerificationRetryState) {
        let mut guard = self
            .verification_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(session);
    }

    fn update_verification_session<F>(&self, update: F) -> bool
    where
        F: FnOnce(&mut VerificationRetryState),
    {
        let mut guard = self
            .verification_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(session) = guard.as_mut() {
            update(session);
            true
        } else {
            false
        }
    }

    fn take_verification_session(&self) -> Option<VerificationRetryState> {
        let mut guard = self
            .verification_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.take()
    }

    fn clear_verification_runtime(&self) -> Option<VerificationRetryState> {
        let session = self.take_verification_session();
        self.verification_gate.clear();
        self.control.set_verification_accepting(false);
        session
    }

    fn verification_retrying(&self) -> bool {
        self.verification_gate.phase() == VerificationGatePhase::Retrying
    }

    async fn apply_harvest_session(
        &mut self,
        origin: &str,
        snapshot: &SessionSnapshot,
    ) -> Result<(), CrawlError> {
        let jar = self
            .fetcher
            .jar()
            .cloned()
            .ok_or_else(|| CrawlError::Storage {
                path: None,
                message: "run HTTP session has no cookie jar".to_owned(),
            })?;
        let redaction = jar.apply_harvest(origin, snapshot, self.clock.now());
        self.store.add_cookie_redaction(redaction);
        self.store
            .set_session_metadata(SessionMetadata {
                harvested_at: Some(self.clock.now_timestamp()),
                user_agent: snapshot.user_agent.clone(),
            })
            .await?;
        Ok(())
    }

    async fn resolve_http_retry_success(
        &mut self,
        claim: &ClaimedUrl,
        url: &Url,
    ) -> Result<(), CrawlError> {
        let lock = Arc::clone(&self.verification_lock);
        let _guard = lock.lock_owned().await;
        let origin = origin_key(url);
        let retry = if self.verification_retrying() {
            let mut guard = self
                .verification_retry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard
                .as_ref()
                .is_some_and(|retry| retry.origin == origin && retry.url_key == claim.url_key)
            {
                guard.take()
            } else {
                None
            }
        } else {
            None
        };
        let Some(retry) = retry else {
            return Ok(());
        };
        let now = self.clock.now_timestamp();
        self.store
            .set_origin_verification(
                OriginVerificationState {
                    origin: retry.origin.clone(),
                    host: retry.host.clone(),
                    consecutive_attempts: 0,
                    browser_only: false,
                    blocked_challenge: false,
                },
                &now,
            )
            .await?;
        self.control.bump_verification_epoch();
        self.store.set_pending_verification(None).await?;
        self.store
            .set_state(RunState::Running, None, None, &now)
            .await?;
        self.control
            .reject_verification_requests(
                RunState::Running,
                "apply verification command after verification resolved",
            )
            .await;
        emit_log(
            self.store,
            self.emitter,
            LogLevel::Info,
            format!(
                "Verification resumed for {}; HTTP retry succeeded",
                retry.origin
            ),
        )
        .await?;
        emit_state_changed(
            self.store,
            self.emitter,
            RunState::Running,
            None,
            None,
            &now,
        )
        .await?;
        emit_verification_resolved(
            self.store,
            self.emitter,
            retry.host,
            VerificationOutcome::Resumed,
            &now,
        )
        .await?;
        self.verification_gate.clear();
        self.control.set_verification_accepting(false);
        if let Some(responder) = retry.responder {
            self.deferred_responders.push(responder);
        }
        Ok(())
    }

    fn take_owned_verification_retry(
        &self,
        claim: &ClaimedUrl,
        url: &Url,
    ) -> Option<VerificationRetryState> {
        if !self.verification_retrying() {
            return None;
        }
        let origin = origin_key(url);
        let mut guard = self
            .verification_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard
            .as_ref()
            .is_some_and(|retry| retry.origin == origin && retry.url_key == claim.url_key)
        {
            guard.take()
        } else {
            None
        }
    }

    async fn settle_verification_retry_failure(
        &mut self,
        retry: VerificationRetryState,
        failure_message: &str,
    ) -> Result<(), CrawlError> {
        let now = self.clock.now_timestamp();
        let redacted_failure = self.store.redact_text(failure_message);
        let origin = retry.origin.clone();
        let host = retry.host.clone();
        self.store
            .set_origin_verification(
                OriginVerificationState {
                    origin: origin.clone(),
                    host: host.clone(),
                    consecutive_attempts: retry.previous_attempt.clamp(1, 2),
                    browser_only: false,
                    blocked_challenge: false,
                },
                &now,
            )
            .await?;
        self.control.bump_verification_epoch();
        self.store.set_pending_verification(None).await?;
        self.store
            .set_state(RunState::Running, None, None, &now)
            .await?;
        self.control
            .reject_verification_requests(
                RunState::Running,
                "apply verification command after verification retry failed",
            )
            .await;
        emit_log(
            self.store,
            self.emitter,
            LogLevel::Warn,
            format!(
                "Verification retry for {origin} failed: {redacted_failure}; pending verification cleared without browser fallback"
            ),
        )
        .await?;
        emit_state_changed(
            self.store,
            self.emitter,
            RunState::Running,
            None,
            None,
            &now,
        )
        .await?;
        emit_verification_resolved(
            self.store,
            self.emitter,
            host,
            VerificationOutcome::Failed,
            &now,
        )
        .await?;
        self.verification_gate.clear();
        self.control.set_verification_accepting(false);
        let error = CrawlError::Verification {
            message: self.store.redact_text(&format!(
                "verification retry for {origin} failed: {failure_message}"
            )),
        };
        if let Some(responder) = retry.responder {
            let _ = responder.send(Err(error.clone()));
        }
        self.respond_deferred(Some(&error));
        Ok(())
    }

    async fn settle_owned_verification_retry_failure(
        &mut self,
        claim: &ClaimedUrl,
        url: &Url,
        failure_message: &str,
    ) -> Result<bool, CrawlError> {
        let lock = Arc::clone(&self.verification_lock);
        let _guard = lock.lock_owned().await;
        let Some(retry) = self.take_owned_verification_retry(claim, url) else {
            return Ok(false);
        };
        self.settle_verification_retry_failure(retry, failure_message)
            .await?;
        Ok(true)
    }

    async fn resolve_http_retry_failure(
        &mut self,
        claim: &ClaimedUrl,
        url: &Url,
        failure_message: &str,
    ) -> Result<RetryFailureResolution, CrawlError> {
        let lock = Arc::clone(&self.verification_lock);
        let _guard = lock.lock_owned().await;
        let Some(retry) = self.take_owned_verification_retry(claim, url) else {
            return Ok(RetryFailureResolution::NotVerificationRetry);
        };
        let fallback_available = if self.spec.browser_fallback_enabled {
            self.ensure_gateway().await?.is_some() && self.browser.can_render().await
        } else {
            false
        };
        if !fallback_available {
            self.settle_verification_retry_failure(retry, failure_message)
                .await?;
            return Ok(RetryFailureResolution::SettledFailure);
        }
        let now = self.clock.now_timestamp();
        let redacted_failure = self.store.redact_text(failure_message);
        let origin = retry.origin.clone();
        let host = retry.host.clone();
        self.store
            .set_origin_verification(
                OriginVerificationState {
                    origin: origin.clone(),
                    host: host.clone(),
                    consecutive_attempts: 2,
                    browser_only: true,
                    blocked_challenge: false,
                },
                &now,
            )
            .await?;
        self.control.bump_verification_epoch();
        self.store.set_pending_verification(None).await?;
        self.store
            .set_state(RunState::Running, None, None, &now)
            .await?;
        self.control
            .reject_verification_requests(
                RunState::Running,
                "apply verification command after HTTP retry failure switched origin to browser-only mode",
            )
            .await;
        emit_log(
            self.store,
            self.emitter,
            LogLevel::Warn,
            format!(
                "HTTP verification retry for {origin} failed ({redacted_failure}); switching origin to browser-only mode"
            ),
        )
        .await?;
        emit_state_changed(
            self.store,
            self.emitter,
            RunState::Running,
            None,
            None,
            &now,
        )
        .await?;
        emit_verification_resolved(
            self.store,
            self.emitter,
            host,
            VerificationOutcome::BrowserOnly,
            &now,
        )
        .await?;
        self.verification_gate.clear();
        self.control.set_verification_accepting(false);
        if let Some(responder) = retry.responder {
            let _ = responder.send(Ok(()));
        }
        self.flush_deferred_responders_ok();
        Ok(RetryFailureResolution::SwitchedToBrowserOnly)
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_rendered_challenge(
        &mut self,
        claim: &ClaimedUrl,
        outcome: &RenderOutcome,
        reason: crate::events::VerificationReason,
        evidence: String,
        attempt_started: &str,
        attempt_finished: &str,
        browser_only: bool,
    ) -> Result<RenderedChallengeAction, CrawlError> {
        let reason_label = challenge_reason_label(reason);
        if !record_attempt(
            self.store,
            claim,
            attempt_started,
            attempt_finished,
            "challenge",
            outcome.http_status,
            Some(format!("{reason_label}: {evidence}")),
            None,
            None,
        )
        .await?
        {
            return Ok(RenderedChallengeAction::Continue);
        }
        if browser_only {
            emit_log(
                self.store,
                self.emitter,
                LogLevel::Warn,
                format!(
                    "Challenge detected for browser-only fetch {} ({reason_label}): {evidence}",
                    outcome.final_url
                ),
            )
            .await?;
            let final_origin = origin_key(&outcome.final_url);
            let final_host = outcome
                .final_url
                .host_str()
                .map(scope_host_key)
                .unwrap_or_else(|| claim.host.clone());
            let now = self.clock.now_timestamp();
            if final_host != claim.host {
                let _ = self
                    .store
                    .skip_url_claim(
                        &claim.url_key,
                        &claim.lease_token,
                        "blocked_challenge",
                        &now,
                    )
                    .await?;
            }
            self.block_origin_challenge(&final_origin, &final_host, false)
                .await?;
            emit_verification_resolved(
                self.store,
                self.emitter,
                final_host,
                VerificationOutcome::Blocked,
                &now,
            )
            .await?;
            return Ok(RenderedChallengeAction::Continue);
        }
        let final_url = outcome.final_url.clone();
        let final_host = final_url
            .host_str()
            .map(scope_host_key)
            .unwrap_or_else(|| claim.host.clone());
        let final_origin = origin_key(&final_url);
        let signal = ChallengeSignal {
            status: outcome.http_status.unwrap_or(200),
            reason,
            evidence,
        };
        match self
            .handle_http_challenge(claim, &final_url, &final_host, &final_origin, signal, false)
            .await?
        {
            ChallengeDecision::Retry => Ok(RenderedChallengeAction::Retry),
            ChallengeDecision::BrowserOnly => Ok(RenderedChallengeAction::BrowserOnly),
            ChallengeDecision::Deferred => Ok(RenderedChallengeAction::Deferred),
            ChallengeDecision::Continue | ChallengeDecision::Excluded => {
                Ok(RenderedChallengeAction::Continue)
            }
            ChallengeDecision::Paused => Ok(RenderedChallengeAction::Paused),
            ChallengeDecision::Cancelled => Ok(RenderedChallengeAction::Cancelled),
        }
    }

    async fn finish_http_failure_during_verification(
        &mut self,
        claim: ClaimedUrl,
        current_url: Url,
        message: String,
        http_status: Option<u16>,
        attempt_finished: &str,
        log_level: LogLevel,
    ) -> Result<ProcessOutcome, CrawlError> {
        match self
            .resolve_http_retry_failure(&claim, &current_url, &message)
            .await?
        {
            RetryFailureResolution::SwitchedToBrowserOnly => match claim.kind {
                UrlKind::Asset => self.skip_claimed(&claim, "browser_only_asset").await,
                UrlKind::Page => self.process_browser_only_claim(claim, current_url).await,
            },
            RetryFailureResolution::NotVerificationRetry
            | RetryFailureResolution::SettledFailure => {
                let failed = self
                    .store
                    .fail_url_claim(
                        &claim.url_key,
                        &claim.lease_token,
                        &message,
                        http_status,
                        attempt_finished,
                    )
                    .await?;
                if failed {
                    emit_log(self.store, self.emitter, log_level, message).await?;
                }
                Ok(ProcessOutcome::Continue)
            }
        }
    }

    fn flush_deferred_responders_ok(&mut self) {
        for responder in self.deferred_responders.drain(..) {
            let _ = responder.send(Ok(()));
        }
    }

    async fn settle_verification_retry(
        &mut self,
        cancelled: bool,
        error: Option<&CrawlError>,
        claim_url_key: Option<&str>,
    ) -> Result<(), CrawlError> {
        let retry = {
            let mut guard = self
                .verification_retry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let belongs = guard
                .as_ref()
                .is_some_and(|retry| claim_url_key.is_none_or(|key| retry.url_key == key));
            if belongs { guard.take() } else { None }
        };
        let Some(retry) = retry else {
            self.respond_deferred(error);
            return Ok(());
        };
        self.verification_gate.clear();
        self.control.set_verification_accepting(false);
        let snapshot = self.store.snapshot()?;
        let host_excluded = self.control.is_host_excluded(&retry.host)
            || self.store.is_host_excluded(&retry.host)?;
        let is_cancelled = cancelled || self.control.is_cancelled();
        if snapshot.pending_verification.is_none() && !host_excluded {
            if let Some(responder) = retry.responder {
                let _ = responder.send(match error {
                    Some(error) => Err(error.clone()),
                    None => Ok(()),
                });
            }
            self.respond_deferred(error);
            return Ok(());
        }
        let now = self.clock.now_timestamp();
        self.control.bump_verification_epoch();
        self.store.set_pending_verification(None).await?;
        if host_excluded {
            self.control.mark_host_exclusion_handled(&retry.host);
        }
        if is_cancelled {
            let state = self.store.snapshot()?.state;
            self.control
                .reject_verification_requests(
                    state,
                    "apply verification command while the run is cancelling",
                )
                .await;
            emit_log(
                self.store,
                self.emitter,
                LogLevel::Info,
                format!(
                    "Verification retry for {} was abandoned because the run was cancelled",
                    retry.origin
                ),
            )
            .await?;
            emit_verification_resolved(
                self.store,
                self.emitter,
                retry.host.clone(),
                VerificationOutcome::Skipped,
                &now,
            )
            .await?;
        } else {
            if !host_excluded {
                self.store
                    .set_origin_verification(
                        OriginVerificationState {
                            origin: retry.origin.clone(),
                            host: retry.host.clone(),
                            consecutive_attempts: 0,
                            browser_only: false,
                            blocked_challenge: false,
                        },
                        &now,
                    )
                    .await?;
            }
            let was_awaiting = self.store.snapshot()?.state == RunState::AwaitingVerification;
            if was_awaiting {
                self.store
                    .set_state(RunState::Running, None, None, &now)
                    .await?;
            }
            self.control
                .reject_verification_requests(
                    RunState::Running,
                    "apply verification command after verification retry ended",
                )
                .await;
            emit_log(
                self.store,
                self.emitter,
                LogLevel::Info,
                format!(
                    "Verification retry for {} ended before resuming; pending verification cleared",
                    retry.origin
                ),
            )
            .await?;
            if was_awaiting {
                emit_state_changed(
                    self.store,
                    self.emitter,
                    RunState::Running,
                    None,
                    None,
                    &now,
                )
                .await?;
            }
            emit_verification_resolved(
                self.store,
                self.emitter,
                retry.host.clone(),
                VerificationOutcome::Skipped,
                &now,
            )
            .await?;
        }
        if let Some(responder) = retry.responder {
            let _ = responder.send(match error {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            });
        }
        self.respond_deferred(error);
        Ok(())
    }

    fn respond_deferred(&mut self, error: Option<&CrawlError>) {
        for responder in self.deferred_responders.drain(..) {
            let _ = responder.send(match error {
                Some(error) => Err(error.clone()),
                None => Ok(()),
            });
        }
    }

    async fn emit_verification_failed(&self, host: &str, message: &str) -> Result<(), CrawlError> {
        let redacted = self.store.redact_text(message);
        emit_log(self.store, self.emitter, LogLevel::Warn, redacted.clone()).await?;
        let at = self.clock.now_timestamp();
        emit_verification_resolved(
            self.store,
            self.emitter,
            host.to_owned(),
            VerificationOutcome::Failed,
            &at,
        )
        .await?;
        Ok(())
    }

    async fn launch_verification_browser(
        &mut self,
        pending: &PendingVerification,
    ) -> Result<(), String> {
        let Some(gateway) = self
            .ensure_gateway()
            .await
            .map_err(|error| error.to_string())?
        else {
            return Err(
                "no Chromium browser (Chrome, Edge, or Chromium) is available for verification"
                    .to_owned(),
            );
        };
        let fallback_origin = Url::parse(&pending.origin)
            .map_err(|error| format!("invalid pending verification origin: {error}"))?;
        let target_url = self
            .verification_session_snapshot()
            .map(|(_, _, _, trigger_url, _)| trigger_url)
            .and_then(|trigger_url| Url::parse(&trigger_url).ok())
            .filter(|url| {
                matches!(url.scheme(), "http" | "https") && origin_key(url) == pending.origin
            })
            .unwrap_or(fallback_origin);
        let request = VerificationBrowserRequest {
            url: target_url,
            profile_dir: profile_directory(&self.scope_info.registrable_domain),
            headful: true,
        };
        let result = gateway
            .launch_verification_browser(request)
            .await
            .map_err(|error| error.message().to_owned());
        if result.is_ok() {
            self.browser.mark_verification_open();
        }
        result
    }

    async fn block_origin_challenge(
        &mut self,
        origin: &str,
        host: &str,
        clear_pending: bool,
    ) -> Result<u64, CrawlError> {
        let now = self.clock.now_timestamp();
        let existing = self
            .store
            .load_origin_verification(origin)?
            .unwrap_or_default();
        self.store
            .set_origin_verification(
                OriginVerificationState {
                    origin: origin.to_owned(),
                    host: host.to_owned(),
                    consecutive_attempts: existing.consecutive_attempts,
                    browser_only: existing.browser_only,
                    blocked_challenge: true,
                },
                &now,
            )
            .await?;
        if clear_pending {
            let _ = self.clear_verification_runtime();
            self.store.set_pending_verification(None).await?;
        }
        let skipped = self
            .store
            .skip_origin_queued_urls(origin, host, "blocked_challenge", &now)
            .await?;
        emit_log(
            self.store,
            self.emitter,
            LogLevel::Warn,
            format!(
                "Blocked origin {origin} after challenge; skipped {skipped} queued URL(s) with reason blocked_challenge"
            ),
        )
        .await?;
        emit_data_changed(
            self.store,
            self.emitter,
            vec![DataKind::Subdomains, DataKind::Links],
        )
        .await?;
        Ok(skipped)
    }

    async fn acquire_verification_lock(
        &self,
        host: &str,
    ) -> Result<Result<tokio::sync::OwnedMutexGuard<()>, WaitOutcome>, CrawlError> {
        let mut receiver = self.control.subscribe();
        let lock = Arc::clone(&self.verification_lock);
        let acquire = lock.lock_owned();
        tokio::pin!(acquire);
        loop {
            if let Some(state) = control_state(self.control, host) {
                return Ok(Err(state));
            }
            tokio::select! {
                guard = &mut acquire => return Ok(Ok(guard)),
                changed = receiver.changed() => {
                    if changed.is_err() {
                        return Ok(Err(WaitOutcome::Ready));
                    }
                }
            }
        }
    }

    async fn resume_pending_verification(
        &mut self,
        pending: PendingVerification,
        trigger_url_key: Option<String>,
        trigger_url: Option<String>,
    ) -> Result<WaitAction, CrawlError> {
        let _verification_guard = match self.acquire_verification_lock(&pending.host).await? {
            Ok(guard) => guard,
            Err(WaitOutcome::Paused) => return Ok(WaitAction::Paused),
            Err(WaitOutcome::Cancelled) => return Ok(WaitAction::Cancelled),
            Err(WaitOutcome::HostExcluded) => {
                let now = self.clock.now_timestamp();
                self.store.set_pending_verification(None).await?;
                self.store
                    .set_state(RunState::Running, None, None, &now)
                    .await?;
                emit_state_changed(
                    self.store,
                    self.emitter,
                    RunState::Running,
                    None,
                    None,
                    &now,
                )
                .await?;
                return Ok(WaitAction::Excluded);
            }
            Err(WaitOutcome::Ready) => return Ok(WaitAction::Skip),
        };
        let (trigger_key, trigger_url) = match trigger_url_key.filter(|key| !key.is_empty()) {
            Some(key) => (key, trigger_url.unwrap_or_default()),
            None => match self.store.find_url_for_origin(&pending.origin)? {
                Some((key, url)) => {
                    self.store
                        .set_pending_verification_with_trigger(
                            Some(pending.clone()),
                            Some(key.clone()),
                            Some(url.clone()),
                        )
                        .await?;
                    (key, url)
                }
                None => (String::new(), trigger_url.unwrap_or_default()),
            },
        };
        self.set_verification_session(VerificationRetryState {
            origin: pending.origin.clone(),
            host: pending.host.clone(),
            url_key: trigger_key,
            trigger_url,
            previous_attempt: pending.attempt,
            responder: None,
        });
        self.verification_gate.set_awaiting();
        let now = self.clock.now_timestamp();
        emit_log(
            self.store,
            self.emitter,
            LogLevel::Info,
            format!(
                "Resumed pending verification for {} (attempt {})",
                pending.origin, pending.attempt
            ),
        )
        .await?;
        emit_verification_required(self.store, self.emitter, pending.clone(), &now).await?;
        match self.await_verification_command(&pending).await? {
            WaitAction::Retry(responder) => {
                let trigger_present = self
                    .verification_session_snapshot()
                    .is_some_and(|(_, _, key, _, _)| !key.is_empty());
                if !trigger_present {
                    let _ = self.clear_verification_runtime();
                    self.control.bump_verification_epoch();
                    self.store.set_pending_verification(None).await?;
                    self.store
                        .set_state(RunState::Running, None, None, &now)
                        .await?;
                    self.control
                        .reject_verification_requests(
                            RunState::Running,
                            "apply verification command after verification retry could not start",
                        )
                        .await;
                    emit_log(
                        self.store,
                        self.emitter,
                        LogLevel::Warn,
                        format!(
                            "Verification retry for {} could not start because no triggering URL remained queued",
                            pending.origin
                        ),
                    )
                    .await?;
                    emit_state_changed(
                        self.store,
                        self.emitter,
                        RunState::Running,
                        None,
                        None,
                        &now,
                    )
                    .await?;
                    emit_verification_resolved(
                        self.store,
                        self.emitter,
                        pending.host,
                        VerificationOutcome::Skipped,
                        &now,
                    )
                    .await?;
                    let _ = responder.send(Err(CrawlError::Verification {
                        message: "pending verification has no queued triggering URL to retry"
                            .to_owned(),
                    }));
                    return Ok(WaitAction::Skip);
                }
                self.update_verification_session(|session| {
                    session.previous_attempt = pending.attempt;
                    session.responder = Some(responder);
                });
                self.verification_gate.set_retrying();
                Ok(WaitAction::Skip)
            }
            other => Ok(other),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_http_challenge(
        &mut self,
        claim: &ClaimedUrl,
        current_url: &Url,
        current_host: &str,
        origin: &str,
        signal: ChallengeSignal,
        ttl_refreshed: bool,
    ) -> Result<ChallengeDecision, CrawlError> {
        if self.verification_gate.is_active() && !self.verification_owner_matches(claim) {
            return Ok(ChallengeDecision::Deferred);
        }
        let _verification_guard = match self.acquire_verification_lock(&claim.host).await? {
            Ok(guard) => guard,
            Err(WaitOutcome::Paused) => return Ok(ChallengeDecision::Paused),
            Err(WaitOutcome::Cancelled) => return Ok(ChallengeDecision::Cancelled),
            Err(WaitOutcome::HostExcluded) => return Ok(ChallengeDecision::Excluded),
            Err(WaitOutcome::Ready) => return Ok(ChallengeDecision::Continue),
        };
        if self.verification_gate.is_active() && !self.verification_owner_matches(claim) {
            return Ok(ChallengeDecision::Deferred);
        }
        let reason_label = challenge_reason_label(signal.reason);
        emit_log(
            self.store,
            self.emitter,
            LogLevel::Warn,
            format!(
                "Challenge detected for {current_url} ({reason_label}, HTTP {}): {}",
                signal.status, signal.evidence
            ),
        )
        .await?;
        if !self.spec.browser_fallback_enabled {
            let skipped = self
                .store
                .skip_url_claim(
                    &claim.url_key,
                    &claim.lease_token,
                    "blocked_challenge",
                    &self.clock.now_timestamp(),
                )
                .await?;
            if skipped {
                emit_log(
                    self.store,
                    self.emitter,
                    LogLevel::Warn,
                    format!(
                        "Browser fallback disabled; skipped {current_url} with reason blocked_challenge"
                    ),
                )
                .await?;
                emit_data_changed(
                    self.store,
                    self.emitter,
                    vec![DataKind::Subdomains, DataKind::Links],
                )
                .await?;
            } else if !(self.control.is_host_excluded(&claim.host)
                || self.store.is_host_excluded(&claim.host)?)
            {
                return Err(lease_lost());
            }
            return Ok(ChallengeDecision::Continue);
        }
        let origin_state = self
            .store
            .load_origin_verification(origin)?
            .unwrap_or_default();
        if origin_state.blocked_challenge {
            let _ = self.skip_claimed(claim, "blocked_challenge").await?;
            return Ok(ChallengeDecision::Continue);
        }

        let owner_retry_attempt = {
            let guard = self
                .verification_retry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .as_ref()
                .filter(|session| session.url_key == claim.url_key)
                .map(|session| session.previous_attempt)
        };
        let trigger_url_key = claim.url_key.clone();
        let trigger_url = current_url.to_string();
        let pending: PendingVerification;
        if let Some(previous_attempt) = owner_retry_attempt {
            if previous_attempt >= 2 {
                let session = self
                    .clear_verification_runtime()
                    .expect("verification session checked above");
                let now = self.clock.now_timestamp();
                self.store
                    .set_origin_verification(
                        OriginVerificationState {
                            origin: origin.to_owned(),
                            host: current_host.to_owned(),
                            consecutive_attempts: previous_attempt,
                            browser_only: true,
                            blocked_challenge: false,
                        },
                        &now,
                    )
                    .await?;
                self.control.bump_verification_epoch();
                self.store.set_pending_verification(None).await?;
                self.store
                    .set_state(RunState::Running, None, None, &now)
                    .await?;
                self.control
                    .reject_verification_requests(
                        RunState::Running,
                        "apply verification command after origin switched to browser-only mode",
                    )
                    .await;
                emit_log(
                    self.store,
                    self.emitter,
                    LogLevel::Warn,
                    format!(
                        "Second consecutive HTTP retry for {origin} was challenged; switching origin to browser-only mode"
                    ),
                )
                .await?;
                emit_state_changed(
                    self.store,
                    self.emitter,
                    RunState::Running,
                    None,
                    None,
                    &now,
                )
                .await?;
                emit_verification_resolved(
                    self.store,
                    self.emitter,
                    current_host.to_owned(),
                    VerificationOutcome::BrowserOnly,
                    &now,
                )
                .await?;
                if let Some(responder) = session.responder {
                    let _ = responder.send(Ok(()));
                }
                self.flush_deferred_responders_ok();
                return Ok(ChallengeDecision::BrowserOnly);
            }
            let previous = self
                .clear_verification_runtime()
                .expect("verification session checked above");
            let now = self.clock.now_timestamp();
            self.store
                .set_origin_verification(
                    OriginVerificationState {
                        origin: origin.to_owned(),
                        host: current_host.to_owned(),
                        consecutive_attempts: 2,
                        browser_only: false,
                        blocked_challenge: false,
                    },
                    &now,
                )
                .await?;
            pending = PendingVerification {
                host: current_host.to_owned(),
                origin: origin.to_owned(),
                attempt: 2,
                reason: signal.reason,
            };
            self.control.bump_verification_epoch();
            self.store
                .set_pending_verification_with_trigger(
                    Some(pending.clone()),
                    Some(trigger_url_key.clone()),
                    Some(trigger_url.clone()),
                )
                .await?;
            self.set_verification_session(VerificationRetryState {
                origin: origin.to_owned(),
                host: current_host.to_owned(),
                url_key: trigger_url_key.clone(),
                trigger_url: trigger_url.clone(),
                previous_attempt: 2,
                responder: None,
            });
            self.verification_gate.set_awaiting();
            emit_log(
                self.store,
                self.emitter,
                LogLevel::Warn,
                format!(
                    "Retried verification URL {current_url} was challenged again ({reason_label}): {}; verification attempt 2 required",
                    signal.evidence
                ),
            )
            .await?;
            emit_verification_required(self.store, self.emitter, pending.clone(), &now).await?;
            if let Some(responder) = previous.responder {
                let _ = responder.send(Ok(()));
            }
            self.flush_deferred_responders_ok();
        } else {
            let new_attempt = if ttl_refreshed {
                1
            } else {
                origin_state
                    .consecutive_attempts
                    .saturating_add(1)
                    .clamp(1, 2)
            };
            let now = self.clock.now_timestamp();
            self.store
                .set_origin_verification(
                    OriginVerificationState {
                        origin: origin.to_owned(),
                        host: current_host.to_owned(),
                        consecutive_attempts: new_attempt,
                        browser_only: false,
                        blocked_challenge: false,
                    },
                    &now,
                )
                .await?;
            pending = PendingVerification {
                host: current_host.to_owned(),
                origin: origin.to_owned(),
                attempt: new_attempt,
                reason: signal.reason,
            };
            self.control.bump_verification_epoch();
            self.store
                .set_pending_verification_with_trigger(
                    Some(pending.clone()),
                    Some(trigger_url_key.clone()),
                    Some(trigger_url.clone()),
                )
                .await?;
            self.set_verification_session(VerificationRetryState {
                origin: origin.to_owned(),
                host: current_host.to_owned(),
                url_key: trigger_url_key.clone(),
                trigger_url: trigger_url.clone(),
                previous_attempt: new_attempt,
                responder: None,
            });
            self.verification_gate.set_awaiting();
            self.store
                .set_state(RunState::AwaitingVerification, None, None, &now)
                .await?;
            emit_log(
                self.store,
                self.emitter,
                LogLevel::Warn,
                format!(
                    "Verification required for {origin} (attempt {new_attempt}): {current_url}"
                ),
            )
            .await?;
            emit_state_changed(
                self.store,
                self.emitter,
                RunState::AwaitingVerification,
                None,
                None,
                &now,
            )
            .await?;
            emit_verification_required(self.store, self.emitter, pending.clone(), &now).await?;
            self.flush_deferred_responders_ok();
        }

        match self.await_verification_command(&pending).await? {
            WaitAction::Retry(responder) => {
                let updated = self.update_verification_session(|session| {
                    session.origin = origin.to_owned();
                    session.host = current_host.to_owned();
                    session.previous_attempt = pending.attempt;
                    session.responder = Some(responder);
                });
                if !updated {
                    self.set_verification_session(VerificationRetryState {
                        origin: origin.to_owned(),
                        host: current_host.to_owned(),
                        url_key: trigger_url_key,
                        trigger_url,
                        previous_attempt: pending.attempt,
                        responder: None,
                    });
                }
                self.verification_gate.set_retrying();
                Ok(ChallengeDecision::Retry)
            }
            WaitAction::Skip => Ok(ChallengeDecision::Continue),
            WaitAction::Excluded => Ok(ChallengeDecision::Excluded),
            WaitAction::Paused => Ok(ChallengeDecision::Paused),
            WaitAction::Cancelled => Ok(ChallengeDecision::Cancelled),
        }
    }

    async fn await_verification_command(
        &mut self,
        pending: &PendingVerification,
    ) -> Result<WaitAction, CrawlError> {
        let _accepting = VerificationAcceptingGuard::new(self.control);
        let mut control_rx = self.control.subscribe();
        let mut browser_open = false;
        loop {
            if self.control.is_cancelled() {
                let _ = self.clear_verification_runtime();
                if (browser_open || self.browser.verification_open())
                    && let Ok(Some(gateway)) = self.ensure_gateway().await
                {
                    let _ = gateway.close_verification_browser().await;
                    self.browser.mark_verification_closed();
                }
                self.control.bump_verification_epoch();
                let _ = self.store.set_pending_verification(None).await;
                let state = self
                    .store
                    .snapshot()
                    .map(|snapshot| snapshot.state)
                    .unwrap_or(RunState::AwaitingVerification);
                self.control
                    .reject_verification_requests(
                        state,
                        "apply verification command while the run is cancelling",
                    )
                    .await;
                let now = self.clock.now_timestamp();
                let _ = emit_verification_resolved(
                    self.store,
                    self.emitter,
                    pending.host.clone(),
                    VerificationOutcome::Skipped,
                    &now,
                )
                .await;
                return Ok(WaitAction::Cancelled);
            }
            if self.control.is_paused() {
                let _ = self.clear_verification_runtime();
                if (browser_open || self.browser.verification_open())
                    && let Ok(Some(gateway)) = self.ensure_gateway().await
                {
                    if let Err(error) = gateway.close_verification_browser().await {
                        emit_log(
                            self.store,
                            self.emitter,
                            LogLevel::Warn,
                            self.store.redact_text(&format!(
                                "Failed to close verification browser while pausing {}: {}",
                                pending.host,
                                error.message()
                            )),
                        )
                        .await?;
                    }
                    self.browser.mark_verification_closed();
                }
                self.control
                    .reject_verification_requests(
                        RunState::Paused,
                        "apply verification command while the run is paused",
                    )
                    .await;
                emit_log(
                    self.store,
                    self.emitter,
                    LogLevel::Info,
                    format!(
                        "Paused while awaiting verification for {}; pending record preserved",
                        pending.host
                    ),
                )
                .await?;
                return Ok(WaitAction::Paused);
            }
            if self.control.is_host_excluded(&pending.host)
                || self.store.is_host_excluded(&pending.host)?
            {
                let _ = self.clear_verification_runtime();
                if (browser_open || self.browser.verification_open())
                    && let Ok(Some(gateway)) = self.ensure_gateway().await
                {
                    if let Err(error) = gateway.close_verification_browser().await {
                        emit_log(
                            self.store,
                            self.emitter,
                            LogLevel::Warn,
                            self.store.redact_text(&format!(
                                "Failed to close verification browser for excluded host {}: {}",
                                pending.host,
                                error.message()
                            )),
                        )
                        .await?;
                    }
                    self.browser.mark_verification_closed();
                }
                let now = self.clock.now_timestamp();
                self.control.bump_verification_epoch();
                self.store.set_pending_verification(None).await?;
                self.store
                    .set_state(RunState::Running, None, None, &now)
                    .await?;
                self.control
                    .reject_verification_requests(
                        RunState::Running,
                        "apply verification command after pending host was excluded",
                    )
                    .await;
                emit_log(
                    self.store,
                    self.emitter,
                    LogLevel::Info,
                    format!(
                        "Excluded host {} while verification was pending; cleared pending verification",
                        pending.host
                    ),
                )
                .await?;
                emit_state_changed(
                    self.store,
                    self.emitter,
                    RunState::Running,
                    None,
                    None,
                    &now,
                )
                .await?;
                emit_verification_resolved(
                    self.store,
                    self.emitter,
                    pending.host.clone(),
                    VerificationOutcome::Skipped,
                    &now,
                )
                .await?;
                self.control.mark_host_exclusion_handled(&pending.host);
                return Ok(WaitAction::Excluded);
            }
            tokio::select! {
                changed = control_rx.changed() => {
                    if changed.is_err() {
                        tokio::task::yield_now().await;
                    }
                }
                request = self.control.recv_verification() => {
                    let Some(request) = request else {
                        return Err(CrawlError::Verification {
                            message: "verification control channel closed".to_owned(),
                        });
                    };
                    if request.epoch != self.control.verification_epoch()
                        || request.expected != *pending
                    {
                        let state = self
                            .store
                            .snapshot()
                            .map(|snapshot| snapshot.state)
                            .unwrap_or(RunState::AwaitingVerification);
                        let _ = request.responder.send(Err(CrawlError::InvalidStateTransition {
                            state,
                            action: "apply verification command to a stale pending verification"
                                .to_owned(),
                        }));
                        continue;
                    }
                    match request.command {
                        VerificationCommand::Begin => {
                            if browser_open {
                                let _ = request.responder.send(Ok(()));
                                continue;
                            }
                            match self.launch_verification_browser(pending).await {
                                Ok(()) => {
                                    browser_open = true;
                                    emit_log(
                                        self.store,
                                        self.emitter,
                                        LogLevel::Info,
                                        format!("Opened visible verification browser for {}", pending.origin),
                                    )
                                    .await?;
                                    let _ = request.responder.send(Ok(()));
                                }
                                Err(message) => {
                                    self.emit_verification_failed(
                                        &pending.host,
                                        &format!(
                                            "Verification browser launch failed for {}: {message}",
                                            pending.origin
                                        ),
                                    )
                                    .await?;
                                    let _ = request.responder.send(Err(CrawlError::Verification {
                                        message: self
                                            .store
                                            .redact_text(&format!("verification browser launch failed: {message}")),
                                    }));
                                    continue;
                                }
                            }
                        }
                        VerificationCommand::Complete => {
                            if !browser_open {
                                let _ = request.responder.send(Err(CrawlError::Verification {
                                    message: "no visible verification browser is open; call begin_verification first".to_owned(),
                                }));
                                continue;
                            }
                            let Some(gateway) = self.ensure_gateway().await? else {
                                self.emit_verification_failed(
                                    &pending.host,
                                    &format!("No Chromium browser is available to complete verification for {}", pending.origin),
                                )
                                .await?;
                                let _ = request.responder.send(Err(CrawlError::BrowserUnavailable {
                                    message: "no Chromium browser is available to complete verification".to_owned(),
                                }));
                                continue;
                            };
                            let snapshot = match gateway.harvest_verification_session().await {
                                Ok(snapshot) => snapshot,
                                Err(error) => {
                                    self.emit_verification_failed(
                                        &pending.host,
                                        &format!(
                                            "Verification cookie harvest failed for {}: {}",
                                            pending.origin,
                                            error.message()
                                        ),
                                    )
                                    .await?;
                                    let _ = request.responder.send(Err(CrawlError::Verification {
                                        message: self.store.redact_text(&format!(
                                            "verification harvest failed: {}",
                                            error.message()
                                        )),
                                    }));
                                    continue;
                                }
                            };
                            let close_result = gateway.close_verification_browser().await;
                            self.browser.mark_verification_closed();
                            if let Err(error) = close_result {
                                browser_open = false;
                                self.emit_verification_failed(
                                    &pending.host,
                                    &format!(
                                        "Verification browser close failed for {}: {}",
                                        pending.origin,
                                        error.message()
                                    ),
                                )
                                .await?;
                                let _ = request.responder.send(Err(CrawlError::Verification {
                                    message: self.store.redact_text(&format!(
                                        "verification browser close failed: {}",
                                        error.message()
                                    )),
                                }));
                                continue;
                            }
                            self.apply_harvest_session(&pending.origin, &snapshot).await?;
                            emit_log(
                                self.store,
                                self.emitter,
                                LogLevel::Info,
                                format!(
                                    "Harvested {} browser cookie(s) for {} and closed the verification browser",
                                    snapshot.cookies.len(),
                                    pending.origin
                                ),
                            )
                            .await?;
                            return Ok(WaitAction::Retry(request.responder));
                        }
                        VerificationCommand::Skip => {
                            if browser_open {
                                let Some(gateway) = self.ensure_gateway().await? else {
                                    self.emit_verification_failed(
                                        &pending.host,
                                        &format!("No Chromium browser is available to close verification for {}", pending.origin),
                                    )
                                    .await?;
                                    let _ = request.responder.send(Err(CrawlError::BrowserUnavailable {
                                        message: "no Chromium browser is available to close the verification browser".to_owned(),
                                    }));
                                    continue;
                                };
                                let close_result = gateway.close_verification_browser().await;
                                self.browser.mark_verification_closed();
                                if let Err(error) = close_result {
                                    browser_open = false;
                                    self.emit_verification_failed(
                                        &pending.host,
                                        &format!(
                                            "Verification browser close failed while skipping {}: {}",
                                            pending.origin,
                                            error.message()
                                        ),
                                    )
                                    .await?;
                                    let _ = request.responder.send(Err(CrawlError::Verification {
                                        message: self.store.redact_text(&format!(
                                            "verification browser close failed: {}",
                                            error.message()
                                        )),
                                    }));
                                    continue;
                                }
                            }
                            let now = self.clock.now_timestamp();
                            let _ = self.clear_verification_runtime();
                            self.control.bump_verification_epoch();
                            self.block_origin_challenge(&pending.origin, &pending.host, true)
                                .await?;
                            self.store
                                .set_state(RunState::Running, None, None, &now)
                                .await?;
                            self.control
                                .reject_verification_requests(
                                    RunState::Running,
                                    "apply verification command after pending verification was skipped",
                                )
                                .await;
                            emit_log(
                                self.store,
                                self.emitter,
                                LogLevel::Info,
                                format!("Verification skipped for {}; origin blocked", pending.origin),
                            )
                            .await?;
                            emit_state_changed(
                                self.store,
                                self.emitter,
                                RunState::Running,
                                None,
                                None,
                                &now,
                            )
                            .await?;
                            emit_verification_resolved(
                                self.store,
                                self.emitter,
                                pending.host.clone(),
                                VerificationOutcome::Skipped,
                                &now,
                            )
                            .await?;
                            let _ = request.responder.send(Ok(()));
                            return Ok(WaitAction::Skip);
                        }
                    }
                }
            }
        }
    }

    async fn release_claim(&self, claim: &ClaimedUrl) -> Result<(), CrawlError> {
        let now = now_timestamp();
        let _ = self
            .store
            .release_url_claim(&claim.url_key, &claim.lease_token, &now)
            .await?;
        Ok(())
    }

    async fn skip_claimed(
        &self,
        claim: &ClaimedUrl,
        reason: &str,
    ) -> Result<ProcessOutcome, CrawlError> {
        let now = now_timestamp();
        let skipped = self
            .store
            .skip_url_claim(&claim.url_key, &claim.lease_token, reason, &now)
            .await?;
        if !skipped {
            if self.control.is_host_excluded(&claim.host)
                || self.store.is_host_excluded(&claim.host)?
            {
                return Ok(ProcessOutcome::Continue);
            }
            return Err(lease_lost());
        }
        emit_log(
            self.store,
            self.emitter,
            LogLevel::Info,
            format!("Skipping {}: {reason}", claim.canonical_url),
        )
        .await?;
        emit_data_changed(
            self.store,
            self.emitter,
            vec![DataKind::Subdomains, DataKind::Links],
        )
        .await?;
        Ok(ProcessOutcome::Continue)
    }

    async fn target_disposition(
        &self,
        target: &Url,
        host: &str,
        depth: u32,
        kind: UrlKind,
        claim_host: &str,
    ) -> Result<TargetCheck, CrawlError> {
        if self.control.is_host_excluded(host) || self.store.is_host_excluded(host)? {
            return Ok(TargetCheck::Disposition(DiscoveryDisposition::ExcludedHost));
        }
        if kind == UrlKind::Page {
            if let Precheck::Skip(reason) = self.filters.precheck_page(target.as_str(), depth) {
                return Ok(TargetCheck::Disposition(DiscoveryDisposition::Skip(
                    reason.to_owned(),
                )));
            }
        } else if let Some(reason) = self.filters.pattern_precheck(target.as_str()) {
            return Ok(TargetCheck::Disposition(DiscoveryDisposition::Skip(
                reason.to_owned(),
            )));
        }
        match self.rules_for(target, host, claim_host).await? {
            RulesControl::Rules(Some(rules)) if !rules.is_allowed(target) => {
                Ok(TargetCheck::Disposition(DiscoveryDisposition::Skip(
                    "robots_disallowed".to_owned(),
                )))
            }
            RulesControl::Rules(_) => Ok(TargetCheck::Disposition(DiscoveryDisposition::Eligible)),
            RulesControl::ClaimStopped(state) => Ok(TargetCheck::ClaimStopped(state)),
            RulesControl::TargetExcluded => {
                Ok(TargetCheck::Disposition(DiscoveryDisposition::ExcludedHost))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn build_discoveries(
        &self,
        claim: &ClaimedUrl,
        source_url: &str,
        source_host: &str,
        extracted: ExtractedPage,
        links: &mut Vec<LinkRow>,
        discovered: &mut Vec<DiscoveredItem>,
    ) -> Result<Option<WaitOutcome>, CrawlError> {
        let mut seen_urls = HashSet::new();
        let ExtractedPage {
            links: extracted_links,
            assets,
            navigations,
        } = extracted;
        for link in extracted_links {
            let target_host = link
                .target
                .host_str()
                .map(scope_host_key)
                .unwrap_or_default();
            links.push(LinkRow {
                source_url: source_url.to_owned(),
                target_url: link.target_url.clone(),
                anchor_text: link.anchor_text,
                kind: LinkKind::Link,
                source_host: source_host.to_owned(),
                target_host: target_host.clone(),
                source_depth: claim.depth,
                exclusion_reason: None,
            });
            if !is_in_scope(self.scope_info, &link.target) {
                continue;
            }
            let url_key = crate::store::queries::url_key_for(&link.target_url);
            if !seen_urls.insert(url_key) {
                continue;
            }
            let depth = claim.depth.saturating_add(1);
            match self
                .target_disposition(
                    &link.target,
                    &target_host,
                    depth,
                    UrlKind::Page,
                    &claim.host,
                )
                .await?
            {
                TargetCheck::Disposition(disposition) => discovered.push(DiscoveredItem {
                    original_url: link.target_url.clone(),
                    canonical_url: link.target_url,
                    host: target_host,
                    depth,
                    kind: UrlKind::Page,
                    disposition,
                    redirect_hops: 0,
                    css_depth: 0,
                }),
                TargetCheck::ClaimStopped(state) => return Ok(Some(state)),
            }
        }
        for navigation in navigations {
            if !is_in_scope(self.scope_info, &navigation) {
                continue;
            }
            let canonical_url = navigation.to_string();
            let url_key = crate::store::queries::url_key_for(&canonical_url);
            if !seen_urls.insert(url_key) {
                continue;
            }
            let target_host = navigation
                .host_str()
                .map(scope_host_key)
                .unwrap_or_default();
            let depth = claim.depth.saturating_add(1);
            match self
                .target_disposition(&navigation, &target_host, depth, UrlKind::Page, &claim.host)
                .await?
            {
                TargetCheck::Disposition(disposition) => discovered.push(DiscoveredItem {
                    original_url: canonical_url.clone(),
                    canonical_url,
                    host: target_host,
                    depth,
                    kind: UrlKind::Page,
                    disposition,
                    redirect_hops: 0,
                    css_depth: 0,
                }),
                TargetCheck::ClaimStopped(state) => return Ok(Some(state)),
            }
        }
        for asset in assets {
            if !is_in_scope(self.scope_info, &asset.url) {
                continue;
            }
            let url_key = crate::store::queries::url_key_for(&asset.canonical_url);
            if !seen_urls.insert(url_key) {
                continue;
            }
            match self
                .target_disposition(
                    &asset.url,
                    &asset.host,
                    claim.depth,
                    UrlKind::Asset,
                    &claim.host,
                )
                .await?
            {
                TargetCheck::Disposition(disposition) => discovered.push(DiscoveredItem {
                    original_url: asset.canonical_url.clone(),
                    canonical_url: asset.canonical_url,
                    host: asset.host,
                    depth: claim.depth,
                    kind: UrlKind::Asset,
                    disposition,
                    redirect_hops: 0,
                    css_depth: 0,
                }),
                TargetCheck::ClaimStopped(state) => return Ok(Some(state)),
            }
        }
        Ok(None)
    }

    async fn stage_page_artifacts(
        &self,
        claim: &ClaimedUrl,
        extras: &mut CommitExtras,
        raw: Option<(&[u8], Option<&str>, &str)>,
        mirror: Option<(&Url, Option<&str>, &[u8], &str)>,
    ) -> Result<StageFlow, CrawlError> {
        if self.spec.save_raw_responses
            && let Some((bytes, content_type, host)) = raw
        {
            match crate::outputs::raw::save_raw_page(self.store, claim, bytes, content_type, host)
                .await
            {
                Ok(StageOutcome::Staged(staged)) => extras.staged_artifacts.push(staged),
                Ok(StageOutcome::StaleLease) => {
                    self.abandon_staged(&extras.staged_artifacts).await?;
                    return Ok(StageFlow::StaleLease);
                }
                Ok(StageOutcome::ExcludedHost) => {
                    self.abandon_staged(&extras.staged_artifacts).await?;
                    return Ok(StageFlow::ExcludedHost);
                }
                Err(error) => {
                    self.abandon_staged(&extras.staged_artifacts).await?;
                    return Err(error);
                }
            }
        }
        if self.spec.mirror_site
            && let Some((url, content_type, bytes, host)) = mirror
        {
            match crate::outputs::mirror::stage_mirrored_page(
                self.store,
                claim,
                url,
                content_type,
                bytes,
                host,
            )
            .await
            {
                Ok(StageOutcome::Staged(staged)) => extras.staged_artifacts.push(staged),
                Ok(StageOutcome::StaleLease) => {
                    self.abandon_staged(&extras.staged_artifacts).await?;
                    return Ok(StageFlow::StaleLease);
                }
                Ok(StageOutcome::ExcludedHost) => {
                    self.abandon_staged(&extras.staged_artifacts).await?;
                    return Ok(StageFlow::ExcludedHost);
                }
                Err(CrawlError::InvalidConfig { field, .. }) if field == "mirror_path" => {
                    emit_log(
                        self.store,
                        self.emitter,
                        LogLevel::Warn,
                        format!("Skipping mirror for unsafe URL path: {url}"),
                    )
                    .await?;
                }
                Err(error) => {
                    self.abandon_staged(&extras.staged_artifacts).await?;
                    return Err(error);
                }
            }
        }
        Ok(StageFlow::Continue)
    }

    async fn apply_scan_result(
        &self,
        source_url: &str,
        host: &str,
        scan: crate::flags::PageScanResult,
        extras: &mut CommitExtras,
    ) -> Result<usize, CrawlError> {
        let Some(outcome) = scan.outcome else {
            return Ok(0);
        };
        let encoding = scan.encoding.clone();
        let truncated = scan.truncated;
        let replacement_chars = scan.replacement_chars;
        let match_count = scan.matches.len();
        if replacement_chars {
            emit_log(
                self.store,
                self.emitter,
                LogLevel::Debug,
                format!(
                    "Decoded {source_url} with replacement characters ({})",
                    encoding.as_deref().unwrap_or("unknown")
                ),
            )
            .await?;
        }
        match outcome {
            ScanOutcome::NonText => {
                emit_log(
                    self.store,
                    self.emitter,
                    LogLevel::Debug,
                    format!("Skipped flag scan for {source_url}: non-text content"),
                )
                .await?;
            }
            _ => {
                emit_log(
                    self.store,
                    self.emitter,
                    LogLevel::Debug,
                    format!(
                        "Scanned {source_url}: {match_count} match(es){}{}",
                        if outcome == ScanOutcome::Partial {
                            " (partial scan)"
                        } else {
                            ""
                        },
                        if truncated { " (truncated)" } else { "" }
                    ),
                )
                .await?;
            }
        }
        extras.matches = scan.matches;
        extras.scan = Some(ScanInsert {
            url: source_url.to_owned(),
            host: host.to_owned(),
            outcome,
            truncated,
            encoding,
            replacement_chars,
        });
        Ok(match_count)
    }

    async fn attempt_render(&mut self, claim: &ClaimedUrl, url: &Url) -> RenderAttempt {
        if !self.browser.can_render().await {
            return RenderAttempt::Unavailable;
        }
        let Some(gateway) = self.browser.gateway().await else {
            return RenderAttempt::Unavailable;
        };
        let control = self.control;
        let gate = self.gate;
        if control.is_cancelled() || control.is_host_excluded(&claim.host) {
            return RenderAttempt::Cancelled;
        }
        if control.is_paused() {
            return RenderAttempt::Paused;
        }
        let render_guard = {
            let mut receiver = control.subscribe();
            let acquire = self.render_slot.lock();
            tokio::pin!(acquire);
            loop {
                if control.is_cancelled() || control.is_host_excluded(&claim.host) {
                    return RenderAttempt::Cancelled;
                }
                if control.is_paused() {
                    return RenderAttempt::Paused;
                }
                tokio::select! {
                    guard = &mut acquire => break guard,
                    changed = receiver.changed() => {
                        if changed.is_err() {
                            break acquire.await;
                        }
                    }
                }
            }
        };
        let mut receiver = control.subscribe();
        let acquire = gate.acquire();
        tokio::pin!(acquire);
        let permit = loop {
            if control.is_cancelled() || control.is_host_excluded(&claim.host) {
                return RenderAttempt::Cancelled;
            }
            if control.is_paused() {
                drop(render_guard);
                return RenderAttempt::Paused;
            }
            tokio::select! {
                permit = &mut acquire => break permit,
                changed = receiver.changed() => {
                    if changed.is_err() {
                        break acquire.await;
                    }
                }
            }
        };
        if control.is_cancelled() || control.is_host_excluded(&claim.host) {
            drop(permit);
            drop(render_guard);
            return RenderAttempt::Cancelled;
        }
        if control.is_paused() {
            drop(permit);
            drop(render_guard);
            return RenderAttempt::Paused;
        }
        let policy = Arc::new(RunRenderPolicy::new(
            self.store,
            self.emitter,
            self.control,
            self.pacer.as_ref(),
            self.robots,
            self.scope_info,
            self.filters,
            self.spec.request_delay_ms,
            claim.depth,
        ));
        let render_request = RenderRequest {
            url: url.clone(),
            policy: Arc::clone(&policy) as Arc<dyn BrowserRequestPolicy + '_>,
        };
        let in_flight = self.fetcher.metrics().track_in_flight();
        let result = gateway.render(render_request).await;
        drop(in_flight);
        drop(permit);
        drop(render_guard);
        let redirect_links = policy.take_redirect_links();
        let blocked_count = policy.blocked_count();
        drop(policy);
        if control.is_cancelled() || control.is_host_excluded(&claim.host) {
            return RenderAttempt::Cancelled;
        }
        match result {
            Ok(outcome) => RenderAttempt::Success {
                outcome,
                redirect_links,
                blocked_count,
            },
            Err(error) => {
                let disabled_now = self.browser.record_failure(&error).await;
                RenderAttempt::Failed {
                    message: error.message().to_owned(),
                    label: error.label(),
                    disabled_now,
                }
            }
        }
    }

    async fn process_always_claim(
        &mut self,
        claim: ClaimedUrl,
        current_url: Url,
    ) -> Result<ProcessOutcome, CrawlError> {
        self.process_rendered_claim(claim, current_url, false).await
    }

    async fn process_browser_only_claim(
        &mut self,
        claim: ClaimedUrl,
        current_url: Url,
    ) -> Result<ProcessOutcome, CrawlError> {
        self.process_rendered_claim(claim, current_url, true).await
    }

    async fn process_rendered_claim(
        &mut self,
        claim: ClaimedUrl,
        current_url: Url,
        browser_only: bool,
    ) -> Result<ProcessOutcome, CrawlError> {
        let mut current_url = current_url;
        let mut browser_only = browser_only;
        loop {
            let current_host = current_url
                .host_str()
                .map(scope_host_key)
                .unwrap_or_default();
            if browser_only && !self.browser.has_gateway().await {
                let _ = self.ensure_gateway().await?;
            }
            let rules = match self
                .rules_for(&current_url, &current_host, &claim.host)
                .await?
            {
                RulesControl::Rules(rules) => rules,
                RulesControl::ClaimStopped(WaitOutcome::Cancelled) => {
                    self.release_claim(&claim).await?;
                    return Ok(ProcessOutcome::Cancelled);
                }
                RulesControl::ClaimStopped(WaitOutcome::Paused) => {
                    self.release_claim(&claim).await?;
                    return Ok(ProcessOutcome::Paused);
                }
                RulesControl::ClaimStopped(_) => {
                    let _ = self.release_claim(&claim).await;
                    return Ok(ProcessOutcome::Continue);
                }
                RulesControl::TargetExcluded => {
                    return self.skip_claimed(&claim, "target_host_excluded").await;
                }
            };
            if let Some(rules) = &rules
                && !rules.is_allowed(&current_url)
            {
                return self.skip_claimed(&claim, "robots_disallowed").await;
            }
            let attempt_started = now_timestamp();
            let attempt = self.attempt_render(&claim, &current_url).await;
            let attempt_finished = now_timestamp();
            if self.control.is_cancelled() {
                self.release_claim(&claim).await?;
                return Ok(ProcessOutcome::Cancelled);
            }
            if self.control.is_host_excluded(&claim.host)
                || self.store.is_host_excluded(&claim.host)?
            {
                return Ok(ProcessOutcome::Continue);
            }
            match attempt {
                RenderAttempt::Paused => {
                    let _ = self.release_claim(&claim).await;
                    return Ok(ProcessOutcome::Paused);
                }
                RenderAttempt::Cancelled => {
                    self.release_claim(&claim).await?;
                    if self.control.is_cancelled() {
                        return Ok(ProcessOutcome::Cancelled);
                    } else {
                        return Ok(ProcessOutcome::Continue);
                    }
                }
                RenderAttempt::Unavailable => {
                    let message = format!(
                        "browser unavailable while rendering {current_url}: rendering is disabled for this run"
                    );
                    let _ = record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "browser_unavailable",
                        None,
                        Some(message.clone()),
                        None,
                        None,
                    )
                    .await?;
                    let _ = self
                        .settle_owned_verification_retry_failure(&claim, &current_url, &message)
                        .await?;
                    let failed = self
                        .store
                        .fail_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            &message,
                            None,
                            &attempt_finished,
                        )
                        .await?;
                    if failed {
                        emit_log(
                            self.store,
                            self.emitter,
                            LogLevel::Warn,
                            format!("Failed {current_url}: {message}"),
                        )
                        .await?;
                    }
                    return Ok(ProcessOutcome::Continue);
                }
                RenderAttempt::Failed {
                    message,
                    label,
                    disabled_now,
                } => {
                    let _ = record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        label,
                        None,
                        Some(message.clone()),
                        None,
                        None,
                    )
                    .await?;
                    let _ = self
                        .settle_owned_verification_retry_failure(&claim, &current_url, &message)
                        .await?;
                    let failed = self
                        .store
                        .fail_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            &message,
                            None,
                            &attempt_finished,
                        )
                        .await?;
                    if failed {
                        emit_log(
                            self.store,
                            self.emitter,
                            LogLevel::Warn,
                            format!("Browser render failed for {current_url} ({label}): {message}"),
                        )
                        .await?;
                    }
                    if disabled_now {
                        emit_log(
                            self.store,
                            self.emitter,
                            LogLevel::Warn,
                            "Browser rendering disabled after 2 browser crashes; remaining pages will fail with browser unavailable warnings.",
                        )
                        .await?;
                    }
                    return Ok(ProcessOutcome::Continue);
                }
                RenderAttempt::Success {
                    outcome,
                    redirect_links,
                    blocked_count,
                } => {
                    if let Some((reason, evidence)) = detect_rendered_challenge(&outcome) {
                        match self
                            .handle_rendered_challenge(
                                &claim,
                                &outcome,
                                reason,
                                evidence,
                                &attempt_started,
                                &attempt_finished,
                                browser_only,
                            )
                            .await?
                        {
                            RenderedChallengeAction::Retry => {
                                current_url = outcome.final_url;
                                continue;
                            }
                            RenderedChallengeAction::BrowserOnly => {
                                browser_only = true;
                                current_url = outcome.final_url;
                                continue;
                            }
                            RenderedChallengeAction::Deferred => {
                                self.release_claim(&claim).await?;
                                return Ok(ProcessOutcome::Continue);
                            }
                            RenderedChallengeAction::Continue => {
                                return Ok(ProcessOutcome::Continue);
                            }
                            RenderedChallengeAction::Paused => {
                                self.release_claim(&claim).await?;
                                return Ok(ProcessOutcome::Paused);
                            }
                            RenderedChallengeAction::Cancelled => {
                                self.release_claim(&claim).await?;
                                return Ok(ProcessOutcome::Cancelled);
                            }
                        }
                    }
                    self.resolve_http_retry_success(&claim, &outcome.final_url)
                        .await?;
                    if outcome.top_level_blocked {
                        let _ = record_attempt(
                            self.store,
                            &claim,
                            &attempt_started,
                            &attempt_finished,
                            "redirect",
                            None,
                            None,
                            None,
                            None,
                        )
                        .await?;
                        let completion = UrlCompletion {
                            http_status: None,
                            content_type: None,
                            body_size: None,
                            final_url: Some(outcome.final_url.to_string()),
                        };
                        let extras = CommitExtras {
                            raw_skipped: self.spec.save_raw_responses,
                            ..CommitExtras::default()
                        };
                        let message = format!(
                            "Browser navigation for {current_url} redirected to blocked target {} (recorded without fetching)",
                            outcome.final_url
                        );
                        return self
                            .commit_response(
                                &claim,
                                completion,
                                redirect_links,
                                Vec::new(),
                                extras,
                                Some(message),
                            )
                            .await;
                    }
                    let _ = record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "rendered",
                        None,
                        None,
                        None,
                        None,
                    )
                    .await?;
                    let doc_url = outcome.final_url;
                    let doc_host = doc_url
                        .host_str()
                        .map(scope_host_key)
                        .unwrap_or_else(|| claim.host.clone());
                    let source_url = doc_url.to_string();
                    let mut links = redirect_links;
                    let mut discovered = Vec::new();
                    if !outcome.dom.is_empty() {
                        let extracted = extract_page(&outcome.dom, &doc_url);
                        match self
                            .build_discoveries(
                                &claim,
                                &source_url,
                                &doc_host,
                                extracted,
                                &mut links,
                                &mut discovered,
                            )
                            .await?
                        {
                            None => {}
                            Some(WaitOutcome::Cancelled) => {
                                self.release_claim(&claim).await?;
                                return Ok(ProcessOutcome::Cancelled);
                            }
                            Some(WaitOutcome::Paused) => {
                                self.release_claim(&claim).await?;
                                return Ok(ProcessOutcome::Paused);
                            }
                            Some(WaitOutcome::HostExcluded | WaitOutcome::Ready) => {
                                return Ok(ProcessOutcome::Continue);
                            }
                        }
                    }
                    let mut extras = CommitExtras::default();
                    if doc_host != claim.host {
                        extras.final_page = Some(FinalPageAccount {
                            url_key: crate::store::queries::url_key_for(&source_url),
                            url: source_url.clone(),
                            host: doc_host.clone(),
                            depth: claim.depth,
                        });
                    }
                    let match_count = if !self.compiled_flags.is_empty() {
                        let scan = crate::flags::scan_html_page(
                            self.compiled_flags,
                            &source_url,
                            &doc_host,
                            &outcome.dom,
                        );
                        self.apply_scan_result(&source_url, &doc_host, scan, &mut extras)
                            .await?
                    } else {
                        0
                    };
                    extras.raw_skipped = self.spec.save_raw_responses;
                    let stage = self
                        .stage_page_artifacts(
                            &claim,
                            &mut extras,
                            None,
                            Some((
                                &doc_url,
                                Some("text/html; charset=utf-8"),
                                outcome.dom.as_bytes(),
                                &doc_host,
                            )),
                        )
                        .await?;
                    match stage {
                        StageFlow::Continue => {}
                        StageFlow::StaleLease => {
                            if self.control.is_host_excluded(&claim.host)
                                || self.store.is_host_excluded(&claim.host)?
                            {
                                return Ok(ProcessOutcome::Continue);
                            }
                            return Err(lease_lost());
                        }
                        StageFlow::ExcludedHost => {
                            if !(self.control.is_host_excluded(&claim.host)
                                || self.store.is_host_excluded(&claim.host)?)
                            {
                                self.release_claim(&claim).await?;
                            }
                            return Ok(ProcessOutcome::Continue);
                        }
                    }
                    if self.control.is_cancelled() {
                        self.abandon_staged(&extras.staged_artifacts).await?;
                        self.release_claim(&claim).await?;
                        return Ok(ProcessOutcome::Cancelled);
                    }
                    if self.control.is_host_excluded(&claim.host)
                        || self.store.is_host_excluded(&claim.host)?
                        || self.control.is_host_excluded(&doc_host)
                        || self.store.is_host_excluded(&doc_host)?
                    {
                        self.abandon_staged(&extras.staged_artifacts).await?;
                        if !(self.control.is_host_excluded(&claim.host)
                            || self.store.is_host_excluded(&claim.host)?)
                        {
                            self.release_claim(&claim).await?;
                        }
                        return Ok(ProcessOutcome::Continue);
                    }
                    let completion = UrlCompletion {
                        http_status: None,
                        content_type: Some("text/html; charset=utf-8".to_owned()),
                        body_size: Some(outcome.dom.len() as u64),
                        final_url: Some(source_url.clone()),
                    };
                    let blocked_note = if blocked_count > 0 {
                        format!(", {blocked_count} browser requests blocked")
                    } else {
                        String::new()
                    };
                    let message = format!(
                        "Rendered {} via browser -> {} ({} links, {} new URLs, {} matches{blocked_note})",
                        current_url,
                        source_url,
                        links.len(),
                        discovered.len(),
                        match_count
                    );
                    return self
                        .commit_response(
                            &claim,
                            completion,
                            links,
                            discovered,
                            extras,
                            Some(message),
                        )
                        .await;
                }
            }
        }
    }

    async fn abandon_staged(&self, staged: &[StagedArtifact]) -> Result<(), CrawlError> {
        for artifact in staged {
            for error in cleanup_staged_artifact(self.store, artifact).await {
                emit_log(
                    self.store,
                    self.emitter,
                    LogLevel::Warn,
                    format!("Failed to clean up staged artifact: {error}"),
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn commit_response(
        &self,
        claim: &ClaimedUrl,
        completion: UrlCompletion,
        links: Vec<LinkRow>,
        discovered: Vec<DiscoveredItem>,
        extras: CommitExtras,
        success_message: Option<String>,
    ) -> Result<ProcessOutcome, CrawlError> {
        let had_matches = !extras.matches.is_empty() || extras.scan.is_some();
        let staged_for_cleanup = extras.staged_artifacts.clone();
        let completed_artifacts: Vec<String> = extras
            .staged_artifacts
            .iter()
            .map(|artifact| artifact.artifact_id.clone())
            .collect();
        let had_files = !completed_artifacts.is_empty();
        let commit_result = self
            .store
            .commit_page_result(PageCommitData {
                url_key: claim.url_key.clone(),
                lease_token: claim.lease_token.clone(),
                host: claim.host.clone(),
                completion,
                links,
                discovered,
                max_pages: self.filters.max_pages(),
                matches: extras.matches,
                scan: extras.scan,
                raw_skipped: extras.raw_skipped,
                completed_artifacts,
                final_page: extras.final_page,
                now: now_timestamp(),
            })
            .await;
        let commit = match commit_result {
            Ok(commit) => commit,
            Err(error) => {
                self.abandon_staged(&staged_for_cleanup).await?;
                return Err(error);
            }
        };
        match commit.outcome {
            CommitOutcome::Committed => {
                if let Some(message) = success_message {
                    emit_log(self.store, self.emitter, LogLevel::Info, message).await?;
                }
                let mut kinds = Vec::new();
                if commit.inserted_links > 0 || commit.inserted_urls > 0 {
                    kinds.push(DataKind::Subdomains);
                    kinds.push(DataKind::Links);
                }
                if had_matches {
                    kinds.push(DataKind::Matches);
                }
                if had_files {
                    kinds.push(DataKind::Files);
                }
                if !kinds.is_empty() {
                    emit_data_changed(self.store, self.emitter, kinds).await?;
                }
                Ok(ProcessOutcome::Continue)
            }
            CommitOutcome::StaleLease => {
                self.abandon_staged(&staged_for_cleanup).await?;
                if self.control.is_host_excluded(&claim.host)
                    || self.store.is_host_excluded(&claim.host)?
                {
                    Ok(ProcessOutcome::Continue)
                } else {
                    Err(lease_lost())
                }
            }
            CommitOutcome::ExcludedHost => {
                self.abandon_staged(&staged_for_cleanup).await?;
                if !(self.control.is_host_excluded(&claim.host)
                    || self.store.is_host_excluded(&claim.host)?)
                {
                    self.release_claim(claim).await?;
                }
                emit_log(
                    self.store,
                    self.emitter,
                    LogLevel::Info,
                    format!(
                        "Discarding late result for excluded host {} ({})",
                        claim.host, claim.canonical_url
                    ),
                )
                .await?;
                Ok(ProcessOutcome::Continue)
            }
        }
    }

    async fn process_claim(&mut self, claim: ClaimedUrl) -> Result<ProcessOutcome, CrawlError> {
        if let Precheck::Skip(reason) = self
            .filters
            .precheck_page(&claim.canonical_url, claim.depth)
        {
            return self.skip_claimed(&claim, reason).await;
        }
        let current_url =
            Url::parse(&claim.canonical_url).map_err(|error| CrawlError::Storage {
                path: None,
                message: format!("stored canonical URL is invalid: {error}"),
            })?;
        let initial_origin = origin_key(&current_url);
        let initial_state = self
            .store
            .load_origin_verification(&initial_origin)?
            .unwrap_or_default();
        if initial_state.blocked_challenge {
            return self.skip_claimed(&claim, "blocked_challenge").await;
        }
        if initial_state.browser_only {
            return self.process_browser_only_claim(claim, current_url).await;
        }
        if self.spec.js_mode == JsMode::Always {
            return self.process_always_claim(claim, current_url).await;
        }
        let mut current_url = current_url;
        let mut redirects_followed = 0_u32;
        let mut retries_in_hop = claim.retry_count;
        let mut redirect_links: Vec<LinkRow> = Vec::new();

        loop {
            if self.control.is_cancelled() {
                self.release_claim(&claim).await?;
                return Ok(ProcessOutcome::Cancelled);
            }
            if self.control.is_paused() {
                self.release_claim(&claim).await?;
                return Ok(ProcessOutcome::Paused);
            }
            if self.control.is_host_excluded(&claim.host)
                || self.store.is_host_excluded(&claim.host)?
            {
                return Ok(ProcessOutcome::Continue);
            }
            let current_host = current_url
                .host_str()
                .map(scope_host_key)
                .unwrap_or_default();
            if self.control.is_host_excluded(&current_host)
                || self.store.is_host_excluded(&current_host)?
            {
                self.release_claim(&claim).await?;
                return Ok(ProcessOutcome::Continue);
            }
            let origin = origin_key(&current_url);
            let origin_state = self
                .store
                .load_origin_verification(&origin)?
                .unwrap_or_default();
            if origin_state.blocked_challenge {
                return self.skip_claimed(&claim, "blocked_challenge").await;
            }
            if origin_state.browser_only {
                return self.process_browser_only_claim(claim, current_url).await;
            }

            let rules = match self
                .rules_for(&current_url, &current_host, &claim.host)
                .await?
            {
                RulesControl::Rules(rules) => rules,
                RulesControl::ClaimStopped(WaitOutcome::Cancelled) => {
                    self.release_claim(&claim).await?;
                    return Ok(ProcessOutcome::Cancelled);
                }
                RulesControl::ClaimStopped(WaitOutcome::Paused) => {
                    self.release_claim(&claim).await?;
                    return Ok(ProcessOutcome::Paused);
                }
                RulesControl::ClaimStopped(_) | RulesControl::TargetExcluded => {
                    return Ok(ProcessOutcome::Continue);
                }
            };
            if let Some(rules) = &rules
                && !rules.is_allowed(&current_url)
            {
                if redirects_followed == 0 {
                    return self.skip_claimed(&claim, "robots_disallowed").await;
                }
                let now = now_timestamp();
                let failed = self
                    .store
                    .fail_url_claim(
                        &claim.url_key,
                        &claim.lease_token,
                        &format!("redirect target disallowed by robots.txt: {current_url}"),
                        None,
                        &now,
                    )
                    .await?;
                if failed {
                    emit_log(
                        self.store,
                        self.emitter,
                        LogLevel::Warn,
                        format!("Redirect target disallowed by robots.txt: {current_url}"),
                    )
                    .await?;
                    return Ok(ProcessOutcome::Continue);
                }
                return Ok(ProcessOutcome::Continue);
            }

            let delay = self.effective_delay(rules.as_ref());
            let attempt_started = now_timestamp();
            let mut session_refresh = SessionRefresh {
                store: self.store,
                emitter: self.emitter,
                control: self.control,
                browser: self.browser,
                scope_info: self.scope_info,
                clock: &self.clock,
                fetcher: self.fetcher,
                site_semaphore: self.site_semaphore,
            };
            let (fetch_step, ttl_refreshed) = fetch_once_controlled(
                self.fetcher,
                &current_url,
                self.control,
                &current_host,
                self.gate,
                &self.pacer,
                &origin,
                delay,
                &mut session_refresh,
            )
            .await?;
            let outcome = match fetch_step {
                FetchStep::Paused => {
                    self.release_claim(&claim).await?;
                    return Ok(ProcessOutcome::Paused);
                }
                FetchStep::Cancelled => {
                    self.release_claim(&claim).await?;
                    return Ok(ProcessOutcome::Cancelled);
                }
                FetchStep::HostExcluded => return Ok(ProcessOutcome::Continue),
                FetchStep::Outcome(outcome) => outcome,
            };
            let attempt_finished = now_timestamp();

            match outcome {
                AttemptOutcome::Response(response) => {
                    if !record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "response",
                        Some(response.status),
                        None,
                        None,
                        None,
                    )
                    .await?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    let source_url = current_url.to_string();
                    let html_response = is_html_content_type(response.content_type.as_deref());
                    let decoded_html = if html_response {
                        Some(crate::flags::decode_body(
                            response.content_type.as_deref(),
                            &response.body,
                        ))
                    } else {
                        None
                    };
                    let mut render_extra_links: Vec<LinkRow> = Vec::new();
                    let mut rendered: Option<(RenderOutcome, u64)> = None;
                    if self.spec.js_mode == JsMode::Auto
                        && html_response
                        && (200..300).contains(&response.status)
                        && decoded_html
                            .as_ref()
                            .is_some_and(|decoded| decoded.is_text && !decoded.text.is_empty())
                        && crate::extract::is_js_shell(
                            decoded_html
                                .as_ref()
                                .map(|decoded| decoded.text.as_str())
                                .unwrap_or_default(),
                        )
                    {
                        let mut render_url = response.url.clone();
                        let mut render_browser_only = false;
                        loop {
                            let render_started = now_timestamp();
                            let render_attempt = self.attempt_render(&claim, &render_url).await;
                            let render_finished = now_timestamp();
                            if self.control.is_cancelled() {
                                self.release_claim(&claim).await?;
                                return Ok(ProcessOutcome::Cancelled);
                            }
                            if self.control.is_host_excluded(&claim.host)
                                || self.store.is_host_excluded(&claim.host)?
                            {
                                return Ok(ProcessOutcome::Continue);
                            }
                            match render_attempt {
                                RenderAttempt::Paused => {
                                    self.release_claim(&claim).await?;
                                    return Ok(ProcessOutcome::Paused);
                                }
                                RenderAttempt::Cancelled => {
                                    self.release_claim(&claim).await?;
                                    if self.control.is_cancelled() {
                                        return Ok(ProcessOutcome::Cancelled);
                                    }
                                    return Ok(ProcessOutcome::Continue);
                                }
                                RenderAttempt::Success {
                                    outcome,
                                    redirect_links,
                                    blocked_count,
                                } => {
                                    if let Some((reason, evidence)) =
                                        detect_rendered_challenge(&outcome)
                                    {
                                        match self
                                            .handle_rendered_challenge(
                                                &claim,
                                                &outcome,
                                                reason,
                                                evidence,
                                                &render_started,
                                                &render_finished,
                                                render_browser_only,
                                            )
                                            .await?
                                        {
                                            RenderedChallengeAction::Retry => {
                                                render_url = outcome.final_url;
                                                continue;
                                            }
                                            RenderedChallengeAction::BrowserOnly => {
                                                render_browser_only = true;
                                                render_url = outcome.final_url;
                                                continue;
                                            }
                                            RenderedChallengeAction::Deferred => {
                                                self.release_claim(&claim).await?;
                                                return Ok(ProcessOutcome::Continue);
                                            }
                                            RenderedChallengeAction::Continue => {
                                                return Ok(ProcessOutcome::Continue);
                                            }
                                            RenderedChallengeAction::Paused => {
                                                self.release_claim(&claim).await?;
                                                return Ok(ProcessOutcome::Paused);
                                            }
                                            RenderedChallengeAction::Cancelled => {
                                                self.release_claim(&claim).await?;
                                                return Ok(ProcessOutcome::Cancelled);
                                            }
                                        }
                                    }
                                    render_extra_links.extend(redirect_links);
                                    if outcome.top_level_blocked {
                                        emit_log(
                                            self.store,
                                            self.emitter,
                                            LogLevel::Warn,
                                            format!(
                                                "Browser navigation for {source_url} was blocked before reaching {}; keeping HTTP result",
                                                outcome.final_url
                                            ),
                                        )
                                        .await?;
                                        let _ = self
                                            .settle_owned_verification_retry_failure(
                                                &claim,
                                                &render_url,
                                                "rendered browser navigation was blocked",
                                            )
                                            .await?;
                                    } else {
                                        self.resolve_http_retry_success(&claim, &outcome.final_url)
                                            .await?;
                                        rendered = Some((outcome, blocked_count));
                                    }
                                    break;
                                }
                                RenderAttempt::Failed {
                                    message,
                                    label,
                                    disabled_now,
                                } => {
                                    emit_log(
                                        self.store,
                                        self.emitter,
                                        LogLevel::Warn,
                                        format!(
                                            "Browser render failed for {render_url} ({label}): {message}; keeping HTTP result"
                                        ),
                                    )
                                    .await?;
                                    if disabled_now {
                                        emit_log(
                                            self.store,
                                            self.emitter,
                                            LogLevel::Warn,
                                            "Browser rendering disabled after 2 browser crashes; continuing with HTTP.",
                                        )
                                        .await?;
                                    }
                                    let _ = self
                                        .settle_owned_verification_retry_failure(
                                            &claim,
                                            &render_url,
                                            &message,
                                        )
                                        .await?;
                                    break;
                                }
                                RenderAttempt::Unavailable => {
                                    let message = format!(
                                        "browser unavailable while rendering {render_url}: rendering is disabled for this run"
                                    );
                                    let (mode, unavailable, disabled) =
                                        self.browser.mode_flags().await;
                                    if mode == JsMode::Auto && unavailable && !disabled {
                                        // The actionable warning is emitted once at run start.
                                    }
                                    let _ = self
                                        .settle_owned_verification_retry_failure(
                                            &claim,
                                            &render_url,
                                            &message,
                                        )
                                        .await?;
                                    break;
                                }
                            }
                        }
                    }
                    self.resolve_http_retry_success(&claim, &current_url)
                        .await?;
                    let mut links = std::mem::take(&mut redirect_links);
                    links.extend(render_extra_links);
                    let mut discovered = Vec::new();
                    let mut extras = CommitExtras::default();
                    let mut match_count = 0_usize;
                    let message;

                    if let Some((outcome, blocked_count)) = rendered {
                        let doc_url = outcome.final_url;
                        let doc_host = doc_url
                            .host_str()
                            .map(scope_host_key)
                            .unwrap_or_else(|| current_host.clone());
                        let final_url_text = doc_url.to_string();
                        if !outcome.dom.is_empty() {
                            let extracted = extract_page(&outcome.dom, &doc_url);
                            match self
                                .build_discoveries(
                                    &claim,
                                    &final_url_text,
                                    &doc_host,
                                    extracted,
                                    &mut links,
                                    &mut discovered,
                                )
                                .await?
                            {
                                None => {}
                                Some(WaitOutcome::Cancelled) => {
                                    self.release_claim(&claim).await?;
                                    return Ok(ProcessOutcome::Cancelled);
                                }
                                Some(WaitOutcome::Paused) => {
                                    self.release_claim(&claim).await?;
                                    return Ok(ProcessOutcome::Paused);
                                }
                                Some(WaitOutcome::HostExcluded | WaitOutcome::Ready) => {
                                    return Ok(ProcessOutcome::Continue);
                                }
                            }
                        }
                        if doc_host != claim.host {
                            extras.final_page = Some(FinalPageAccount {
                                url_key: crate::store::queries::url_key_for(&final_url_text),
                                url: final_url_text.clone(),
                                host: doc_host.clone(),
                                depth: claim.depth,
                            });
                        }
                        if !self.compiled_flags.is_empty() {
                            let scan = crate::flags::scan_html_page(
                                self.compiled_flags,
                                &final_url_text,
                                &doc_host,
                                &outcome.dom,
                            );
                            match_count = self
                                .apply_scan_result(&final_url_text, &doc_host, scan, &mut extras)
                                .await?;
                        }
                        let stage = self
                            .stage_page_artifacts(
                                &claim,
                                &mut extras,
                                Some((
                                    &response.body,
                                    response.content_type.as_deref(),
                                    &current_host,
                                )),
                                Some((
                                    &doc_url,
                                    Some("text/html; charset=utf-8"),
                                    outcome.dom.as_bytes(),
                                    &doc_host,
                                )),
                            )
                            .await?;
                        match stage {
                            StageFlow::Continue => {}
                            StageFlow::StaleLease => {
                                if self.control.is_host_excluded(&claim.host)
                                    || self.store.is_host_excluded(&claim.host)?
                                {
                                    return Ok(ProcessOutcome::Continue);
                                }
                                return Err(lease_lost());
                            }
                            StageFlow::ExcludedHost => {
                                if !(self.control.is_host_excluded(&claim.host)
                                    || self.store.is_host_excluded(&claim.host)?)
                                {
                                    self.release_claim(&claim).await?;
                                }
                                return Ok(ProcessOutcome::Continue);
                            }
                        }
                        if self.control.is_cancelled() {
                            self.abandon_staged(&extras.staged_artifacts).await?;
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Cancelled);
                        }
                        if self.control.is_host_excluded(&claim.host)
                            || self.store.is_host_excluded(&claim.host)?
                            || self.control.is_host_excluded(&doc_host)
                            || self.store.is_host_excluded(&doc_host)?
                        {
                            self.abandon_staged(&extras.staged_artifacts).await?;
                            if !(self.control.is_host_excluded(&claim.host)
                                || self.store.is_host_excluded(&claim.host)?)
                            {
                                self.release_claim(&claim).await?;
                            }
                            return Ok(ProcessOutcome::Continue);
                        }
                        let blocked_note = if blocked_count > 0 {
                            format!(", {blocked_count} browser requests blocked")
                        } else {
                            String::new()
                        };
                        message = format!(
                            "Rendered {} via browser -> {} (HTTP {}, {} links, {} new URLs, {} matches{blocked_note})",
                            response.url,
                            final_url_text,
                            response.status,
                            links.len(),
                            discovered.len(),
                            match_count
                        );
                        let completion = UrlCompletion {
                            http_status: Some(response.status),
                            content_type: Some("text/html; charset=utf-8".to_owned()),
                            body_size: Some(outcome.dom.len() as u64),
                            final_url: Some(final_url_text),
                        };
                        return self
                            .commit_response(
                                &claim,
                                completion,
                                links,
                                discovered,
                                extras,
                                Some(message),
                            )
                            .await;
                    }

                    if let Some(decoded) = &decoded_html
                        && !response.body.is_empty()
                    {
                        let extracted = extract_page(&decoded.text, &response.url);
                        match self
                            .build_discoveries(
                                &claim,
                                &source_url,
                                &current_host,
                                extracted,
                                &mut links,
                                &mut discovered,
                            )
                            .await?
                        {
                            None => {}
                            Some(WaitOutcome::Cancelled) => {
                                self.release_claim(&claim).await?;
                                return Ok(ProcessOutcome::Cancelled);
                            }
                            Some(WaitOutcome::Paused) => {
                                self.release_claim(&claim).await?;
                                return Ok(ProcessOutcome::Paused);
                            }
                            Some(WaitOutcome::HostExcluded | WaitOutcome::Ready) => {
                                return Ok(ProcessOutcome::Continue);
                            }
                        }
                    }
                    if !self.compiled_flags.is_empty() {
                        let scan = crate::flags::scan_http_page(
                            self.compiled_flags,
                            &source_url,
                            &current_host,
                            response.content_type.as_deref(),
                            &response.body,
                        );
                        match_count = self
                            .apply_scan_result(&source_url, &current_host, scan, &mut extras)
                            .await?;
                    }
                    let selected_bytes: &[u8] = match &decoded_html {
                        Some(decoded) => decoded.text.as_bytes(),
                        None => &response.body,
                    };
                    let mirror_content_type = if decoded_html.is_some() {
                        match crate::flags::parse_mime(response.content_type.as_deref()).as_deref()
                        {
                            Some("application/xhtml+xml") => {
                                Some("application/xhtml+xml; charset=utf-8".to_owned())
                            }
                            _ => Some("text/html; charset=utf-8".to_owned()),
                        }
                    } else {
                        response.content_type.clone()
                    };
                    let stage = self
                        .stage_page_artifacts(
                            &claim,
                            &mut extras,
                            Some((
                                &response.body,
                                response.content_type.as_deref(),
                                &current_host,
                            )),
                            Some((
                                &response.url,
                                mirror_content_type.as_deref(),
                                selected_bytes,
                                &current_host,
                            )),
                        )
                        .await?;
                    match stage {
                        StageFlow::Continue => {}
                        StageFlow::StaleLease => {
                            if self.control.is_host_excluded(&claim.host)
                                || self.store.is_host_excluded(&claim.host)?
                            {
                                return Ok(ProcessOutcome::Continue);
                            }
                            return Err(lease_lost());
                        }
                        StageFlow::ExcludedHost => {
                            if !(self.control.is_host_excluded(&claim.host)
                                || self.store.is_host_excluded(&claim.host)?)
                            {
                                self.release_claim(&claim).await?;
                            }
                            return Ok(ProcessOutcome::Continue);
                        }
                    }
                    if self.control.is_cancelled() {
                        self.abandon_staged(&extras.staged_artifacts).await?;
                        self.release_claim(&claim).await?;
                        return Ok(ProcessOutcome::Cancelled);
                    }
                    let completion = UrlCompletion {
                        http_status: Some(response.status),
                        content_type: response.content_type.clone(),
                        body_size: Some(response.body_size()),
                        final_url: Some(response.url.to_string()),
                    };
                    message = format!(
                        "Fetched {} -> HTTP {} ({} bytes, {} links, {} new URLs, {} matches)",
                        response.url,
                        response.status,
                        response.body_size(),
                        links.len(),
                        discovered.len(),
                        match_count
                    );
                    return self
                        .commit_response(
                            &claim,
                            completion,
                            links,
                            discovered,
                            extras,
                            Some(message),
                        )
                        .await;
                }
                AttemptOutcome::Redirect { status, target } => {
                    if !record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "redirect",
                        Some(status),
                        None,
                        None,
                        None,
                    )
                    .await?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    let target = match canonicalize_url(target.as_str()) {
                        Ok(target) => target,
                        Err(error) => {
                            let message = format!("invalid redirect target: {error}");
                            return self
                                .finish_http_failure_during_verification(
                                    claim,
                                    current_url,
                                    message,
                                    Some(status),
                                    &attempt_finished,
                                    LogLevel::Error,
                                )
                                .await;
                        }
                    };
                    self.resolve_http_retry_success(&claim, &current_url)
                        .await?;
                    let target_url = target.to_string();
                    let target_host = target.host_str().map(scope_host_key).unwrap_or_default();
                    // The redirect edge is emitted by the hop that returned the
                    // redirect, which may be a later URL than the claimed one.
                    let redirect_link = LinkRow {
                        source_url: current_url.to_string(),
                        target_url: target_url.clone(),
                        anchor_text: String::new(),
                        kind: LinkKind::Redirect,
                        source_host: current_host.clone(),
                        target_host: target_host.clone(),
                        source_depth: claim.depth,
                        exclusion_reason: None,
                    };
                    if !is_in_scope(self.scope_info, &target) {
                        let completion = UrlCompletion {
                            http_status: Some(status),
                            content_type: None,
                            body_size: None,
                            final_url: Some(target_url.clone()),
                        };
                        let message = format!(
                            "Redirect to out-of-scope target {target_url} recorded without fetching"
                        );
                        let mut links = std::mem::take(&mut redirect_links);
                        links.push(redirect_link);
                        return self
                            .commit_response(
                                &claim,
                                completion,
                                links,
                                Vec::new(),
                                CommitExtras::default(),
                                Some(message),
                            )
                            .await;
                    }
                    if self.control.is_host_excluded(&target_host)
                        || self.store.is_host_excluded(&target_host)?
                    {
                        let completion = UrlCompletion {
                            http_status: Some(status),
                            content_type: None,
                            body_size: None,
                            final_url: Some(target_url.clone()),
                        };
                        let discovered = vec![DiscoveredItem {
                            original_url: target_url.clone(),
                            canonical_url: target_url.clone(),
                            host: target_host,
                            depth: claim.depth,
                            kind: UrlKind::Page,
                            disposition: DiscoveryDisposition::ExcludedHost,
                            redirect_hops: 0,
                            css_depth: 0,
                        }];
                        let message = format!(
                            "Redirect to excluded target {target_url} recorded without fetching"
                        );
                        let mut links = std::mem::take(&mut redirect_links);
                        links.push(redirect_link);
                        return self
                            .commit_response(
                                &claim,
                                completion,
                                links,
                                discovered,
                                CommitExtras::default(),
                                Some(message),
                            )
                            .await;
                    }
                    if let Precheck::Skip(reason) =
                        self.filters.precheck_page(&target_url, claim.depth)
                    {
                        let completion = UrlCompletion {
                            http_status: Some(status),
                            content_type: None,
                            body_size: None,
                            final_url: Some(target_url.clone()),
                        };
                        let discovered = vec![DiscoveredItem {
                            original_url: target_url.clone(),
                            canonical_url: target_url.clone(),
                            host: target_host,
                            depth: claim.depth,
                            kind: UrlKind::Page,
                            disposition: DiscoveryDisposition::Skip(reason.to_owned()),
                            redirect_hops: 0,
                            css_depth: 0,
                        }];
                        let message = format!("Redirect target {target_url} skipped: {reason}");
                        let links = std::mem::take(&mut redirect_links);
                        return self
                            .commit_response(
                                &claim,
                                completion,
                                links,
                                discovered,
                                CommitExtras::default(),
                                Some(message),
                            )
                            .await;
                    }
                    let target_rules = match self
                        .rules_for(&target, &target_host, &claim.host)
                        .await?
                    {
                        RulesControl::Rules(rules) => rules,
                        RulesControl::ClaimStopped(WaitOutcome::Cancelled) => {
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Cancelled);
                        }
                        RulesControl::ClaimStopped(WaitOutcome::Paused) => {
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Paused);
                        }
                        RulesControl::ClaimStopped(_) => {
                            return Ok(ProcessOutcome::Continue);
                        }
                        RulesControl::TargetExcluded => {
                            let completion = UrlCompletion {
                                http_status: Some(status),
                                content_type: None,
                                body_size: None,
                                final_url: Some(target_url.clone()),
                            };
                            let discovered = vec![DiscoveredItem {
                                original_url: target_url.clone(),
                                canonical_url: target_url.clone(),
                                host: target_host,
                                depth: claim.depth,
                                kind: UrlKind::Page,
                                disposition: DiscoveryDisposition::ExcludedHost,
                                redirect_hops: 0,
                                css_depth: 0,
                            }];
                            let message = format!(
                                "Redirect to excluded target {target_url} recorded without fetching"
                            );
                            let mut links = std::mem::take(&mut redirect_links);
                            links.push(redirect_link);
                            return self
                                .commit_response(
                                    &claim,
                                    completion,
                                    links,
                                    discovered,
                                    CommitExtras::default(),
                                    Some(message),
                                )
                                .await;
                        }
                    };
                    if let Some(rules) = target_rules
                        && !rules.is_allowed(&target)
                    {
                        let completion = UrlCompletion {
                            http_status: Some(status),
                            content_type: None,
                            body_size: None,
                            final_url: Some(target_url.clone()),
                        };
                        let discovered = vec![DiscoveredItem {
                            original_url: target_url.clone(),
                            canonical_url: target_url.clone(),
                            host: target_host,
                            depth: claim.depth,
                            kind: UrlKind::Page,
                            disposition: DiscoveryDisposition::Skip("robots_disallowed".to_owned()),
                            redirect_hops: 0,
                            css_depth: 0,
                        }];
                        let message = format!(
                            "Redirect target {target_url} disallowed by robots.txt; skipped"
                        );
                        let links = std::mem::take(&mut redirect_links);
                        return self
                            .commit_response(
                                &claim,
                                completion,
                                links,
                                discovered,
                                CommitExtras::default(),
                                Some(message),
                            )
                            .await;
                    }
                    let followed_hops = claim.redirect_hops.saturating_add(redirects_followed);
                    let redirect_loop = target_host != claim.host
                        && self
                            .store
                            .redirect_chain_contains(&target_url, &claim.canonical_url)?;
                    if followed_hops >= MAX_REDIRECT_HOPS as u32 || redirect_loop {
                        let message = if redirect_loop {
                            format!(
                                "redirect limit exceeded: redirect loop detected ({MAX_REDIRECT_HOPS} hops)"
                            )
                        } else {
                            format!("redirect limit exceeded ({MAX_REDIRECT_HOPS} hops)")
                        };
                        let failed = self
                            .store
                            .fail_url_claim(
                                &claim.url_key,
                                &claim.lease_token,
                                &message,
                                Some(status),
                                &attempt_finished,
                            )
                            .await?;
                        if failed {
                            emit_log(self.store, self.emitter, LogLevel::Warn, message).await?;
                        }
                        return Ok(ProcessOutcome::Continue);
                    }
                    if target_host != claim.host {
                        // Cross-host in-scope redirects become a separate queued
                        // page claim for the target host so exclusion, pacing,
                        // link attribution, and subdomain accounting all use
                        // that host's row and controls. Carry the hop count
                        // forward so the 10-hop budget spans split claims.
                        let completion = UrlCompletion {
                            http_status: Some(status),
                            content_type: None,
                            body_size: None,
                            final_url: Some(target_url.clone()),
                        };
                        let discovered = vec![DiscoveredItem {
                            original_url: target_url.clone(),
                            canonical_url: target_url.clone(),
                            host: target_host.clone(),
                            depth: claim.depth,
                            kind: UrlKind::Page,
                            disposition: DiscoveryDisposition::Eligible,
                            redirect_hops: followed_hops.saturating_add(1),
                            css_depth: 0,
                        }];
                        let message =
                            format!("Redirect to in-scope host {target_host}; queued {target_url}");
                        let mut links = std::mem::take(&mut redirect_links);
                        links.push(redirect_link);
                        return self
                            .commit_response(
                                &claim,
                                completion,
                                links,
                                discovered,
                                CommitExtras::default(),
                                Some(message),
                            )
                            .await;
                    }
                    redirect_links.push(redirect_link);
                    redirects_followed += 1;
                    retries_in_hop = 0;
                    current_url = target;
                    emit_log(
                        self.store,
                        self.emitter,
                        LogLevel::Debug,
                        format!("Following redirect {status} to {current_url}"),
                    )
                    .await?;
                }
                AttemptOutcome::Retryable(failure) => {
                    retries_in_hop += 1;
                    if retries_in_hop >= MAX_ATTEMPTS {
                        let summary = failure.summary();
                        let message = format!(
                            "{summary} after {MAX_ATTEMPTS} attempts: {}",
                            failure.message
                        );
                        if !record_attempt(
                            self.store,
                            &claim,
                            &attempt_started,
                            &attempt_finished,
                            "retry_exhausted",
                            failure.status,
                            Some(summary),
                            None,
                            None,
                        )
                        .await?
                        {
                            return Ok(ProcessOutcome::Continue);
                        }
                        return self
                            .finish_http_failure_during_verification(
                                claim,
                                current_url,
                                message,
                                failure.status,
                                &attempt_finished,
                                LogLevel::Error,
                            )
                            .await;
                    }
                    let delay = failure
                        .retry_after
                        .unwrap_or_else(|| {
                            jittered_backoff(
                                retries_in_hop,
                                jitter_seed(&attempt_finished, &claim.url_key, retries_in_hop),
                            )
                        })
                        .min(MAX_RETRY_AFTER);
                    let next_attempt_at = timestamp_after(&attempt_finished, delay);
                    let summary = failure.summary();
                    if !record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "retry",
                        failure.status,
                        Some(summary.clone()),
                        Some(delay),
                        Some(next_attempt_at.clone()),
                    )
                    .await?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    emit_log(
                        self.store,
                        self.emitter,
                        LogLevel::Warn,
                        format!(
                            "Attempt {retries_in_hop}/{MAX_ATTEMPTS} for {current_url} failed ({summary}); retrying in {} ms",
                            delay.as_millis()
                        ),
                    )
                    .await?;
                    if self.control.is_cancelled() {
                        self.release_claim(&claim).await?;
                        return Ok(ProcessOutcome::Cancelled);
                    }
                    if self.control.is_host_excluded(&claim.host)
                        || self.store.is_host_excluded(&claim.host)?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    let parked = self
                        .store
                        .park_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            &next_attempt_at,
                            &attempt_finished,
                        )
                        .await?;
                    if !parked {
                        if self.control.is_host_excluded(&claim.host)
                            || self.store.is_host_excluded(&claim.host)?
                        {
                            return Ok(ProcessOutcome::Continue);
                        }
                        return Err(lease_lost());
                    }
                    return Ok(ProcessOutcome::Parked);
                }
                AttemptOutcome::Challenge(signal) => {
                    let reason_label = challenge_reason_label(signal.reason);
                    if !record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "challenge",
                        Some(signal.status),
                        Some(format!("{reason_label}: {}", signal.evidence)),
                        None,
                        None,
                    )
                    .await?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    match self
                        .handle_http_challenge(
                            &claim,
                            &current_url,
                            &current_host,
                            &origin,
                            signal,
                            ttl_refreshed,
                        )
                        .await?
                    {
                        ChallengeDecision::Retry | ChallengeDecision::BrowserOnly => {
                            retries_in_hop = 0;
                            continue;
                        }
                        ChallengeDecision::Deferred => {
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Continue);
                        }
                        ChallengeDecision::Continue | ChallengeDecision::Excluded => {
                            return Ok(ProcessOutcome::Continue);
                        }
                        ChallengeDecision::Paused => {
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Paused);
                        }
                        ChallengeDecision::Cancelled => {
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Cancelled);
                        }
                    }
                }
                AttemptOutcome::Failure(failure) => {
                    let outcome_label = match failure.kind {
                        FetchFailureKind::BodyTooLarge => "body_too_large",
                        FetchFailureKind::InvalidRedirect => "invalid_redirect",
                    };
                    if !record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        outcome_label,
                        None,
                        Some(failure.message.clone()),
                        None,
                        None,
                    )
                    .await?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    return self
                        .finish_http_failure_during_verification(
                            claim,
                            current_url,
                            failure.message,
                            None,
                            &attempt_finished,
                            LogLevel::Error,
                        )
                        .await;
                }
            }
        }
    }

    async fn process_asset_claim(
        &mut self,
        claim: ClaimedUrl,
    ) -> Result<ProcessOutcome, CrawlError> {
        let mut current_url =
            Url::parse(&claim.canonical_url).map_err(|error| CrawlError::Storage {
                path: None,
                message: format!("stored canonical asset URL is invalid: {error}"),
            })?;
        if let Some(reason) = self.filters.pattern_precheck(&claim.canonical_url) {
            return self.skip_claimed(&claim, reason).await;
        }
        let mut current_host = claim.host.clone();
        let mut redirects_followed = 0_u32;
        let mut retries_in_hop = claim.retry_count;
        loop {
            if self.control.is_cancelled() {
                self.release_claim(&claim).await?;
                return Ok(ProcessOutcome::Cancelled);
            }
            if self.control.is_paused() {
                self.release_claim(&claim).await?;
                return Ok(ProcessOutcome::Paused);
            }
            if self.control.is_host_excluded(&claim.host)
                || self.store.is_host_excluded(&claim.host)?
            {
                return Ok(ProcessOutcome::Continue);
            }
            if current_host != claim.host
                && (self.control.is_host_excluded(&current_host)
                    || self.store.is_host_excluded(&current_host)?)
            {
                return self.skip_claimed(&claim, "target_host_excluded").await;
            }
            let rules = match self
                .rules_for(&current_url, &current_host, &claim.host)
                .await?
            {
                RulesControl::Rules(rules) => rules,
                RulesControl::ClaimStopped(WaitOutcome::Cancelled) => {
                    self.release_claim(&claim).await?;
                    return Ok(ProcessOutcome::Cancelled);
                }
                RulesControl::ClaimStopped(WaitOutcome::Paused) => {
                    self.release_claim(&claim).await?;
                    return Ok(ProcessOutcome::Paused);
                }
                RulesControl::ClaimStopped(_) => return Ok(ProcessOutcome::Continue),
                RulesControl::TargetExcluded => {
                    return self.skip_claimed(&claim, "target_host_excluded").await;
                }
            };
            if let Some(rules) = &rules
                && !rules.is_allowed(&current_url)
            {
                return self.skip_claimed(&claim, "robots_disallowed").await;
            }
            let delay = self.effective_delay(rules.as_ref());
            let origin = origin_key(&current_url);
            let origin_state = self
                .store
                .load_origin_verification(&origin)?
                .unwrap_or_default();
            if origin_state.blocked_challenge {
                return self.skip_claimed(&claim, "blocked_challenge").await;
            }
            if origin_state.browser_only {
                return self.skip_claimed(&claim, "browser_only_asset").await;
            }
            let attempt_started = now_timestamp();
            let mut session_refresh = SessionRefresh {
                store: self.store,
                emitter: self.emitter,
                control: self.control,
                browser: self.browser,
                scope_info: self.scope_info,
                clock: &self.clock,
                fetcher: self.fetcher,
                site_semaphore: self.site_semaphore,
            };
            let (fetch_step, ttl_refreshed) = fetch_once_controlled(
                self.fetcher,
                &current_url,
                self.control,
                &current_host,
                self.gate,
                &self.pacer,
                &origin,
                delay,
                &mut session_refresh,
            )
            .await?;
            let outcome = match fetch_step {
                FetchStep::Paused => {
                    self.release_claim(&claim).await?;
                    return Ok(ProcessOutcome::Paused);
                }
                FetchStep::Cancelled => {
                    self.release_claim(&claim).await?;
                    return Ok(ProcessOutcome::Cancelled);
                }
                FetchStep::HostExcluded => return Ok(ProcessOutcome::Continue),
                FetchStep::Outcome(outcome) => outcome,
            };
            let attempt_finished = now_timestamp();
            match outcome {
                AttemptOutcome::Response(response) => {
                    if !record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "response",
                        Some(response.status),
                        None,
                        None,
                        None,
                    )
                    .await?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    self.resolve_http_retry_success(&claim, &current_url)
                        .await?;
                    let completion = UrlCompletion {
                        http_status: Some(response.status),
                        content_type: response.content_type.clone(),
                        body_size: Some(response.body_size()),
                        final_url: Some(response.url.to_string()),
                    };
                    if !(200..300).contains(&response.status) {
                        let message = format!(
                            "Fetched asset {} -> HTTP {} (not mirrored)",
                            response.url, response.status
                        );
                        return self
                            .commit_response(
                                &claim,
                                completion,
                                Vec::new(),
                                Vec::new(),
                                CommitExtras::default(),
                                Some(message),
                            )
                            .await;
                    }
                    let mut discovered = Vec::new();
                    let mime = crate::flags::parse_mime(response.content_type.as_deref());
                    if mime.as_deref() == Some("text/css")
                        && claim.css_depth < crate::extract::css::MAX_CSS_RECURSION_DEPTH
                        && !response.body.is_empty()
                    {
                        let decoded = crate::flags::decode_body(
                            response.content_type.as_deref(),
                            &response.body,
                        );
                        let mut seen_refs = HashSet::new();
                        for raw_reference in crate::extract::extract_css_urls(&decoded.text) {
                            let trimmed = raw_reference.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let Ok(joined) = response.url.join(trimmed) else {
                                continue;
                            };
                            let Ok(canonical) = canonicalize_url(joined.as_str()) else {
                                continue;
                            };
                            if !is_in_scope(self.scope_info, &canonical) {
                                continue;
                            }
                            let canonical_url = canonical.to_string();
                            if !seen_refs.insert(canonical_url.clone()) {
                                continue;
                            }
                            let host = canonical.host_str().map(scope_host_key).unwrap_or_default();
                            match self
                                .target_disposition(
                                    &canonical,
                                    &host,
                                    claim.depth,
                                    UrlKind::Asset,
                                    &claim.host,
                                )
                                .await?
                            {
                                TargetCheck::Disposition(disposition) => {
                                    discovered.push(DiscoveredItem {
                                        original_url: canonical_url.clone(),
                                        canonical_url,
                                        host,
                                        depth: claim.depth,
                                        kind: UrlKind::Asset,
                                        disposition,
                                        redirect_hops: 0,
                                        css_depth: claim.css_depth.saturating_add(1),
                                    });
                                }
                                TargetCheck::ClaimStopped(WaitOutcome::Cancelled) => {
                                    self.release_claim(&claim).await?;
                                    return Ok(ProcessOutcome::Cancelled);
                                }
                                TargetCheck::ClaimStopped(_) => {
                                    return Ok(ProcessOutcome::Continue);
                                }
                            }
                        }
                    }
                    let mut extras = CommitExtras::default();
                    if self.spec.mirror_site {
                        let mirror_result = crate::outputs::mirror::stage_mirrored_asset(
                            self.store,
                            &claim,
                            &response.url,
                            response.content_type.as_deref(),
                            &response.body,
                            &current_host,
                        )
                        .await;
                        match mirror_result {
                            Ok(StageOutcome::Staged(staged)) => {
                                extras.staged_artifacts.push(staged);
                            }
                            Ok(StageOutcome::StaleLease) => {
                                self.abandon_staged(&extras.staged_artifacts).await?;
                                if self.control.is_host_excluded(&claim.host)
                                    || self.store.is_host_excluded(&claim.host)?
                                {
                                    return Ok(ProcessOutcome::Continue);
                                }
                                return Err(lease_lost());
                            }
                            Ok(StageOutcome::ExcludedHost) => {
                                self.abandon_staged(&extras.staged_artifacts).await?;
                                return Ok(ProcessOutcome::Continue);
                            }
                            Err(CrawlError::InvalidConfig { field, .. })
                                if field == "mirror_path" =>
                            {
                                emit_log(
                                    self.store,
                                    self.emitter,
                                    LogLevel::Warn,
                                    format!(
                                        "Skipping mirror for unsafe asset URL path: {}",
                                        response.url
                                    ),
                                )
                                .await?;
                            }
                            Err(error) => {
                                self.abandon_staged(&extras.staged_artifacts).await?;
                                return Err(error);
                            }
                        }
                    }
                    if self.control.is_cancelled() {
                        self.abandon_staged(&extras.staged_artifacts).await?;
                        self.release_claim(&claim).await?;
                        return Ok(ProcessOutcome::Cancelled);
                    }
                    if self.control.is_host_excluded(&claim.host)
                        || self.store.is_host_excluded(&claim.host)?
                        || self.control.is_host_excluded(&current_host)
                        || self.store.is_host_excluded(&current_host)?
                    {
                        self.abandon_staged(&extras.staged_artifacts).await?;
                        if !(self.control.is_host_excluded(&claim.host)
                            || self.store.is_host_excluded(&claim.host)?)
                        {
                            self.release_claim(&claim).await?;
                        }
                        return Ok(ProcessOutcome::Continue);
                    }
                    let message = format!(
                        "Fetched asset {} -> HTTP {} ({} bytes, {} new assets)",
                        response.url,
                        response.status,
                        response.body_size(),
                        discovered.len()
                    );
                    return self
                        .commit_response(
                            &claim,
                            completion,
                            Vec::new(),
                            discovered,
                            extras,
                            Some(message),
                        )
                        .await;
                }
                AttemptOutcome::Redirect { status, target } => {
                    if !record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "redirect",
                        Some(status),
                        None,
                        None,
                        None,
                    )
                    .await?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    let target = match canonicalize_url(target.as_str()) {
                        Ok(target) => target,
                        Err(error) => {
                            let message = format!("invalid redirect target: {error}");
                            return self
                                .finish_http_failure_during_verification(
                                    claim,
                                    current_url,
                                    message,
                                    Some(status),
                                    &attempt_finished,
                                    LogLevel::Error,
                                )
                                .await;
                        }
                    };
                    self.resolve_http_retry_success(&claim, &current_url)
                        .await?;
                    if !is_in_scope(self.scope_info, &target) {
                        return self.skip_claimed(&claim, "external_redirect").await;
                    }
                    if let Some(reason) = self.filters.pattern_precheck(target.as_str()) {
                        return self.skip_claimed(&claim, reason).await;
                    }
                    let target_host = target.host_str().map(scope_host_key).unwrap_or_default();
                    if self.control.is_host_excluded(&target_host)
                        || self.store.is_host_excluded(&target_host)?
                    {
                        return self.skip_claimed(&claim, "target_host_excluded").await;
                    }
                    let followed_hops = claim.redirect_hops.saturating_add(redirects_followed);
                    if followed_hops >= MAX_REDIRECT_HOPS as u32 {
                        let message = format!("redirect limit exceeded ({MAX_REDIRECT_HOPS} hops)");
                        let failed = self
                            .store
                            .fail_url_claim(
                                &claim.url_key,
                                &claim.lease_token,
                                &message,
                                Some(status),
                                &attempt_finished,
                            )
                            .await?;
                        if failed {
                            emit_log(self.store, self.emitter, LogLevel::Warn, message).await?;
                        }
                        return Ok(ProcessOutcome::Continue);
                    }
                    redirects_followed += 1;
                    retries_in_hop = 0;
                    current_url = target;
                    current_host = target_host;
                    emit_log(
                        self.store,
                        self.emitter,
                        LogLevel::Debug,
                        format!("Following asset redirect {status} to {current_url}"),
                    )
                    .await?;
                }
                AttemptOutcome::Retryable(failure) => {
                    retries_in_hop += 1;
                    if retries_in_hop >= MAX_ATTEMPTS {
                        let summary = failure.summary();
                        let message = format!(
                            "{summary} after {MAX_ATTEMPTS} attempts: {}",
                            failure.message
                        );
                        if !record_attempt(
                            self.store,
                            &claim,
                            &attempt_started,
                            &attempt_finished,
                            "retry_exhausted",
                            failure.status,
                            Some(summary),
                            None,
                            None,
                        )
                        .await?
                        {
                            return Ok(ProcessOutcome::Continue);
                        }
                        return self
                            .finish_http_failure_during_verification(
                                claim,
                                current_url,
                                message,
                                failure.status,
                                &attempt_finished,
                                LogLevel::Error,
                            )
                            .await;
                    }
                    let delay = failure
                        .retry_after
                        .unwrap_or_else(|| {
                            jittered_backoff(
                                retries_in_hop,
                                jitter_seed(&attempt_finished, &claim.url_key, retries_in_hop),
                            )
                        })
                        .min(MAX_RETRY_AFTER);
                    let next_attempt_at = timestamp_after(&attempt_finished, delay);
                    let summary = failure.summary();
                    if !record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "retry",
                        failure.status,
                        Some(summary.clone()),
                        Some(delay),
                        Some(next_attempt_at.clone()),
                    )
                    .await?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    emit_log(
                        self.store,
                        self.emitter,
                        LogLevel::Warn,
                        format!(
                            "Asset attempt {retries_in_hop}/{MAX_ATTEMPTS} for {current_url} failed ({summary}); retrying in {} ms",
                            delay.as_millis()
                        ),
                    )
                    .await?;
                    if self.control.is_cancelled() {
                        self.release_claim(&claim).await?;
                        return Ok(ProcessOutcome::Cancelled);
                    }
                    if self.control.is_host_excluded(&claim.host)
                        || self.store.is_host_excluded(&claim.host)?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    let parked = self
                        .store
                        .park_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            &next_attempt_at,
                            &attempt_finished,
                        )
                        .await?;
                    if !parked {
                        if self.control.is_host_excluded(&claim.host)
                            || self.store.is_host_excluded(&claim.host)?
                        {
                            return Ok(ProcessOutcome::Continue);
                        }
                        return Err(lease_lost());
                    }
                    return Ok(ProcessOutcome::Parked);
                }
                AttemptOutcome::Challenge(signal) => {
                    let reason_label = challenge_reason_label(signal.reason);
                    if !record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "challenge",
                        Some(signal.status),
                        Some(format!("{reason_label}: {}", signal.evidence)),
                        None,
                        None,
                    )
                    .await?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    match self
                        .handle_http_challenge(
                            &claim,
                            &current_url,
                            &current_host,
                            &origin,
                            signal,
                            ttl_refreshed,
                        )
                        .await?
                    {
                        ChallengeDecision::Retry | ChallengeDecision::BrowserOnly => {
                            retries_in_hop = 0;
                            continue;
                        }
                        ChallengeDecision::Deferred => {
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Continue);
                        }
                        ChallengeDecision::Continue | ChallengeDecision::Excluded => {
                            return Ok(ProcessOutcome::Continue);
                        }
                        ChallengeDecision::Paused => {
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Paused);
                        }
                        ChallengeDecision::Cancelled => {
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Cancelled);
                        }
                    }
                }
                AttemptOutcome::Failure(failure) => {
                    let outcome_label = match failure.kind {
                        FetchFailureKind::BodyTooLarge => "body_too_large",
                        FetchFailureKind::InvalidRedirect => "invalid_redirect",
                    };
                    if !record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        outcome_label,
                        None,
                        Some(failure.message.clone()),
                        None,
                        None,
                    )
                    .await?
                    {
                        return Ok(ProcessOutcome::Continue);
                    }
                    return self
                        .finish_http_failure_during_verification(
                            claim,
                            current_url,
                            failure.message,
                            None,
                            &attempt_finished,
                            LogLevel::Error,
                        )
                        .await;
                }
            }
        }
    }
}

#[derive(Debug)]
enum StopReason {
    Paused,
    Cancelled,
    Error(CrawlError),
}

struct RunOwnershipLock {
    _file: std::fs::File,
}

fn acquire_run_ownership(run_dir: &Path, state: RunState) -> Result<RunOwnershipLock, CrawlError> {
    let lock_path = run_dir.join(".crawler.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| CrawlError::Storage {
            path: Some(lock_path),
            message: error.to_string(),
        })?;
    match file.try_lock_exclusive() {
        Ok(()) => Ok(RunOwnershipLock { _file: file }),
        Err(_) => Err(CrawlError::InvalidStateTransition {
            state,
            action: "start or resume a run that already has an active supervisor".to_owned(),
        }),
    }
}

fn is_link_like(metadata: &std::fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn collect_temp_files(
    current: &Path,
    relative: &str,
    out: &mut Vec<String>,
    errors: &mut Vec<String>,
) {
    let entries = match std::fs::read_dir(current) {
        Ok(entries) => entries,
        Err(error) => {
            errors.push(format!("{}: {error}", current.display()));
            return;
        }
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                errors.push(format!("{}: {error}", path.display()));
                continue;
            }
        };
        if is_link_like(&metadata) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let child_relative = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        if metadata.is_dir() {
            collect_temp_files(&path, &child_relative, out, errors);
        } else if metadata.is_file() && name.starts_with(".tmp-") {
            out.push(child_relative);
        }
    }
}

async fn cleanup_pending_artifacts(
    store: &Store,
    run_dir: &Path,
    emitter: &EventEmitter,
) -> Result<(), CrawlError> {
    let pending = store.pending_artifact_cleanup_rows()?;
    let mut errors = Vec::new();
    for (artifact_id, artifact) in pending {
        let mut removed = true;
        if let Some(temp_path) = &artifact.temp_path
            && let Err(error) = crate::outputs::safe_fs::remove_relative_file(run_dir, temp_path)
        {
            removed = false;
            errors.push(format!("{temp_path}: {error}"));
        }
        if let Err(error) =
            crate::outputs::safe_fs::remove_relative_file(run_dir, &artifact.relative_path)
        {
            removed = false;
            errors.push(format!("{}: {error}", artifact.relative_path));
        }
        if removed {
            let _ = store.mark_artifact_removed(&artifact_id).await?;
        }
    }
    let mut temp_files = Vec::new();
    collect_temp_files(run_dir, "", &mut temp_files, &mut errors);
    for relative in temp_files {
        if let Err(error) = crate::outputs::safe_fs::remove_relative_file(run_dir, &relative) {
            errors.push(format!("{relative}: {error}"));
        }
    }
    for error in errors {
        let _ = emit_log(
            store,
            emitter,
            LogLevel::Warn,
            format!("Failed to clean up pending artifact: {error}"),
        )
        .await;
    }
    Ok(())
}

fn manifest_is_stale(_store: &Store, run_dir: &Path, run: &crate::store::StoredRun) -> bool {
    const REQUIRED_OUTPUTS: [&str; 5] = [
        "links/internal.csv",
        "links/external.csv",
        "links/excluded.csv",
        "flags/matches.jsonl",
        "logs/run.log",
    ];
    let path = run_dir::manifest_path(run_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return true;
    };
    let Ok(manifest) = serde_json::from_slice::<crate::outputs::RunManifest>(&bytes) else {
        return true;
    };
    if manifest.state != run.state
        || manifest.pause_reason != run.pause_reason
        || manifest.error_summary != run.error_summary
        || manifest.finished_at != run.finished_at
        || manifest.export_generation != run.export_generation
    {
        return true;
    }
    if REQUIRED_OUTPUTS.iter().any(|required| {
        !manifest
            .outputs
            .iter()
            .any(|output| output.path == *required)
    }) {
        return true;
    }
    for output in &manifest.outputs {
        if !crate::paths::is_safe_relative_path(&output.path) {
            return true;
        }
        let Ok(bytes) = std::fs::read(run_dir.join(&output.path)) else {
            return true;
        };
        if bytes.len() as u64 != output.size_bytes {
            return true;
        }
        let digest = Sha256::digest(&bytes);
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            hex.push_str(&format!("{byte:02x}"));
        }
        if !hex.eq_ignore_ascii_case(&output.sha256) {
            return true;
        }
    }
    false
}

async fn close_verification_for_stop(
    browser: &SharedBrowser,
    store: &Store,
    emitter: &EventEmitter,
) -> Result<(), CrawlError> {
    if !browser.verification_open() {
        return Ok(());
    }
    if let Err(error) = browser.close_verification_if_open().await {
        emit_log(
            store,
            emitter,
            LogLevel::Warn,
            store.redact_text(&format!(
                "Failed to close verification browser while stopping the run: {}",
                error.message()
            )),
        )
        .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn restore_persisted_session(
    store: &Store,
    emitter: &EventEmitter,
    browser: &SharedBrowser,
    control: &RunControl,
    fetcher: &HttpSession,
    clock: &Arc<dyn Clock>,
    registrable_domain: &str,
    root_origin: &str,
) -> Result<(), CrawlError> {
    let metadata = store.session_metadata()?;
    let mut origins = store.distinct_origins().unwrap_or_default();
    if !origins.iter().any(|origin| origin == root_origin) {
        origins.push(root_origin.to_owned());
    }
    let mut restored_any = false;
    if metadata.harvested_at.is_some() {
        let gateway = browser
            .ensure_gateway(store, emitter, registrable_domain, control)
            .await?;
        let mut restored = false;
        if let Some(gateway) = gateway {
            let request = ProfileHarvestRequest {
                profile_dir: profile_directory(registrable_domain),
            };
            match gateway.harvest_profile_session(request).await {
                Ok(snapshot) => {
                    if let Some(jar) = fetcher.jar().cloned() {
                        for origin in &origins {
                            let redaction = jar.apply_harvest(origin, &snapshot, clock.now());
                            store.add_cookie_redaction(redaction);
                        }
                    }
                    let user_agent = snapshot
                        .user_agent
                        .clone()
                        .or_else(|| metadata.user_agent.clone());
                    fetcher.restore_user_agent(user_agent.as_deref());
                    store
                        .set_session_metadata(SessionMetadata {
                            harvested_at: Some(clock.now_timestamp()),
                            user_agent,
                        })
                        .await?;
                    emit_log(
                        store,
                        emitter,
                        LogLevel::Info,
                        format!(
                            "Restored browser session from the persistent profile ({} cookie(s))",
                            snapshot.cookies.len()
                        ),
                    )
                    .await?;
                    restored = true;
                }
                Err(error) => {
                    let message = store.redact_text(&format!(
                        "Browser session restore harvest failed after resume: {}",
                        error.message()
                    ));
                    emit_log(store, emitter, LogLevel::Warn, message).await?;
                }
            }
        } else {
            emit_log(
                store,
                emitter,
                LogLevel::Warn,
                "Browser session restore harvest skipped after resume: no Chromium browser is available; next request will retry the persistent profile harvest",
            )
            .await?;
        }
        if !restored && let Some(jar) = fetcher.jar().cloned() {
            for origin in &origins {
                jar.mark_ttl_due(origin, clock.now());
            }
        }
        restored_any = restored;
    }
    if !restored_any && metadata.user_agent.is_some() {
        fetcher.restore_user_agent(metadata.user_agent.as_deref());
        emit_log(
            store,
            emitter,
            LogLevel::Info,
            "Restored browser user agent from persisted session metadata",
        )
        .await?;
    }
    Ok(())
}

async fn finalize_pause(
    store: &Store,
    run_dir: &Path,
    emitter: &EventEmitter,
    control: &RunControl,
    browser: &SharedBrowser,
    reason: PauseReason,
) -> Result<(), CrawlError> {
    close_verification_for_stop(browser, store, emitter).await?;
    let now = now_timestamp();
    store.requeue_in_flight(&now).await?;
    cleanup_pending_artifacts(store, run_dir, emitter).await?;
    control.bump_verification_epoch();
    control
        .reject_verification_requests(
            RunState::Paused,
            "apply verification command while the run is paused",
        )
        .await;
    emit_log(store, emitter, LogLevel::Info, "Run paused").await?;
    store
        .set_state(RunState::Paused, Some(reason), None, &now)
        .await?;
    emit_state_changed(store, emitter, RunState::Paused, Some(reason), None, &now).await?;
    match store.export_snapshot().await {
        Ok(_) => Ok(()),
        Err(error) => {
            let failure_at = now_timestamp();
            let summary = format!("finalization failed: {error}");
            let _ = store
                .set_state(
                    RunState::Paused,
                    Some(PauseReason::StorageError),
                    Some(summary.clone()),
                    &failure_at,
                )
                .await;
            let _ = emit_state_changed(
                store,
                emitter,
                RunState::Paused,
                Some(PauseReason::StorageError),
                Some(summary),
                &failure_at,
            )
            .await;
            let _ = emit_log(
                store,
                emitter,
                LogLevel::Error,
                format!("Finalization failed: {error}"),
            )
            .await;
            Err(error)
        }
    }
}

async fn finalize_cancel(
    store: &Store,
    run_dir: &Path,
    emitter: &EventEmitter,
    control: &RunControl,
    browser: Option<&SharedBrowser>,
) -> Result<(), CrawlError> {
    if let Some(browser) = browser {
        close_verification_for_stop(browser, store, emitter).await?;
    }
    let now = now_timestamp();
    store.requeue_in_flight(&now).await?;
    cleanup_pending_artifacts(store, run_dir, emitter).await?;
    let pending = store.snapshot()?.pending_verification;
    if let Some(pending) = pending {
        control.bump_verification_epoch();
        store.set_pending_verification(None).await?;
        emit_verification_resolved(
            store,
            emitter,
            pending.host,
            VerificationOutcome::Skipped,
            &now,
        )
        .await?;
    }
    control
        .reject_verification_requests(
            RunState::Cancelled,
            "apply verification command after the run was cancelled",
        )
        .await;
    emit_log(store, emitter, LogLevel::Warn, "Run cancelled").await?;
    store
        .set_state(RunState::Cancelled, None, None, &now)
        .await?;
    if let Err(error) = store.export_snapshot().await {
        let failure_at = now_timestamp();
        let summary = format!("finalization failed: {error}");
        let _ = store
            .set_state(
                RunState::Paused,
                Some(PauseReason::StorageError),
                Some(summary.clone()),
                &failure_at,
            )
            .await;
        let _ = emit_state_changed(
            store,
            emitter,
            RunState::Paused,
            Some(PauseReason::StorageError),
            Some(summary),
            &failure_at,
        )
        .await;
        let _ = emit_log(
            store,
            emitter,
            LogLevel::Error,
            format!("Finalization failed: {error}"),
        )
        .await;
        return Err(error);
    }
    emit_state_changed(store, emitter, RunState::Cancelled, None, None, &now).await?;
    let final_snapshot = store.snapshot()?;
    let progress_at = now_timestamp();
    emit_progress(
        store,
        emitter,
        RunState::Cancelled,
        final_snapshot.progress.clone(),
        &progress_at,
    )
    .await?;
    emitter.flush_all(store).await?;
    let run_id = emitter.run_id().clone();
    let output_dir = run_dir.to_path_buf();
    let final_progress = final_snapshot.progress;
    let event_at = now_timestamp();
    emitter
        .emit(store, &event_at, move |seq| RunEvent::RunFinished {
            run_id,
            seq,
            state: RunState::Cancelled,
            output_dir,
            progress: final_progress,
        })
        .await?;
    Ok(())
}

async fn finalize_storage_pause(
    store: &Store,
    run_dir: &Path,
    emitter: &EventEmitter,
    control: &RunControl,
    browser: &SharedBrowser,
    error: &CrawlError,
) -> Result<(), CrawlError> {
    let _ = close_verification_for_stop(browser, store, emitter).await;
    let now = now_timestamp();
    let _ = store.requeue_in_flight(&now).await;
    let _ = cleanup_pending_artifacts(store, run_dir, emitter).await;
    control.bump_verification_epoch();
    control
        .reject_verification_requests(
            RunState::Paused,
            "apply verification command while the run is paused",
        )
        .await;
    let summary = error.to_string();
    let _ = emit_log(
        store,
        emitter,
        LogLevel::Error,
        format!("Run paused due to storage error: {error}"),
    )
    .await;
    store
        .set_state(
            RunState::Paused,
            Some(PauseReason::StorageError),
            Some(summary.clone()),
            &now,
        )
        .await?;
    emit_state_changed(
        store,
        emitter,
        RunState::Paused,
        Some(PauseReason::StorageError),
        Some(summary),
        &now,
    )
    .await?;
    let _ = store.export_snapshot().await;
    Ok(())
}

async fn finalize_failed(
    store: &Store,
    emitter: &EventEmitter,
    control: &RunControl,
    browser: &SharedBrowser,
    error: &CrawlError,
) -> Result<(), CrawlError> {
    let _ = close_verification_for_stop(browser, store, emitter).await;
    let now = now_timestamp();
    let _ = store.requeue_in_flight(&now).await;
    control.bump_verification_epoch();
    let _ = store.set_pending_verification(None).await;
    let summary = error.to_string();
    store
        .set_state(RunState::Failed, None, Some(summary.clone()), &now)
        .await?;
    emit_state_changed(store, emitter, RunState::Failed, None, Some(summary), &now).await?;
    Ok(())
}

async fn finalize_terminal(
    store: &Store,
    run_dir: &Path,
    emitter: &EventEmitter,
    control: &RunControl,
) -> Result<(), CrawlError> {
    let pending_before_terminal = store.snapshot()?.pending_verification;
    if pending_before_terminal.is_some() {
        control.bump_verification_epoch();
        store.set_pending_verification(None).await?;
    }
    let snapshot = store.snapshot()?;
    let blocked_challenges = store.count_skipped_reason("blocked_challenge")?;
    let terminal_state = if snapshot.progress.failed > 0 || blocked_challenges > 0 {
        RunState::CompletedWithErrors
    } else {
        RunState::Completed
    };
    control
        .reject_verification_requests(
            terminal_state,
            "apply verification command after the run reached a terminal state",
        )
        .await;
    let final_log = format!("Run finished with state {}", terminal_state.as_str());
    emit_log(
        store,
        emitter,
        if terminal_state == RunState::Completed {
            LogLevel::Info
        } else {
            LogLevel::Warn
        },
        final_log,
    )
    .await?;
    let finished_at = now_timestamp();
    store
        .set_state(terminal_state, None, None, &finished_at)
        .await?;
    if let Err(error) = store.export_snapshot().await {
        let failure_at = now_timestamp();
        let summary = format!("finalization failed: {error}");
        store
            .set_state(
                RunState::Paused,
                Some(PauseReason::StorageError),
                Some(summary.clone()),
                &failure_at,
            )
            .await?;
        emit_state_changed(
            store,
            emitter,
            RunState::Paused,
            Some(PauseReason::StorageError),
            Some(summary),
            &failure_at,
        )
        .await?;
        let _ = emit_log(
            store,
            emitter,
            LogLevel::Error,
            format!("Finalization failed: {error}"),
        )
        .await;
        return Err(error);
    }
    let final_snapshot = store.snapshot()?;
    emit_state_changed(store, emitter, terminal_state, None, None, &finished_at).await?;
    let progress_at = now_timestamp();
    emit_progress(
        store,
        emitter,
        terminal_state,
        final_snapshot.progress.clone(),
        &progress_at,
    )
    .await?;
    emitter.flush_all(store).await?;
    let run_id = emitter.run_id().clone();
    let output_dir = run_dir.to_path_buf();
    let final_progress = final_snapshot.progress;
    let event_at = now_timestamp();
    emitter
        .emit(store, &event_at, move |seq| RunEvent::RunFinished {
            run_id,
            seq,
            state: terminal_state,
            output_dir,
            progress: final_progress,
        })
        .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_supervisor(
    store: &Store,
    run_dir: &Path,
    spec: &CrawlRunSpec,
    secrets: &RunSecrets,
    compiled_flags: &CompiledPatternSets,
    browser: &SharedBrowser,
    gate: &Arc<RequestGate>,
    emitter: &EventEmitter,
    control: &RunControl,
    resumed: bool,
) -> Result<(), CrawlError> {
    let startup_run = store.load_run()?;
    let startup_snapshot = store.snapshot()?;
    let startup_pending = startup_snapshot.pending_verification.clone();
    let startup_trigger_key = startup_run.pending_trigger_url_key.clone();
    let startup_trigger_url = startup_run.pending_trigger_url.clone();
    let started_at = now_timestamp();
    let startup_state = if startup_pending.is_some() {
        RunState::AwaitingVerification
    } else {
        RunState::Running
    };
    if startup_run.state != startup_state {
        store
            .set_state(startup_state, None, None, &started_at)
            .await?;
        emit_state_changed(store, emitter, startup_state, None, None, &started_at).await?;
    }
    emit_log(
        store,
        emitter,
        LogLevel::Info,
        if resumed {
            "Run resumed"
        } else {
            "Run started"
        },
    )
    .await?;
    let (mode, unavailable, disabled) = browser.mode_flags().await;
    if mode == JsMode::Auto && !browser.has_gateway().await && unavailable && !disabled {
        emit_log(
            store,
            emitter,
            LogLevel::Warn,
            "No Chromium browser detected (Chrome, Edge, or Chromium); JavaScript app shells will be crawled over HTTP without rendering. Install Chrome, Edge, or Chromium to enable rendering.",
        )
        .await?;
    } else if let Some(version) = browser.version().await {
        emit_log(
            store,
            emitter,
            LogLevel::Info,
            format!("Detected browser: {version}"),
        )
        .await?;
    }
    if !compiled_flags.is_empty() {
        let summaries = compiled_flags
            .summaries()
            .into_iter()
            .map(|(name, count)| format!("{name} ({count} patterns)"))
            .collect::<Vec<_>>()
            .join(", ");
        emit_log(
            store,
            emitter,
            LogLevel::Info,
            format!(
                "Flag scanning configured: {} pattern sets ({summaries})",
                compiled_flags.set_count()
            ),
        )
        .await?;
    }
    let running_progress = startup_snapshot.progress.clone();
    let progress_at = now_timestamp();
    emit_progress(
        store,
        emitter,
        startup_state,
        running_progress,
        &progress_at,
    )
    .await?;

    let config = store.config()?;
    let root_url = Url::parse(&config.root_url).map_err(|error| CrawlError::Storage {
        path: None,
        message: format!("stored root URL is invalid: {error}"),
    })?;
    if root_url.host_str().is_none() {
        return Err(CrawlError::Storage {
            path: None,
            message: "stored root URL has no host".to_owned(),
        });
    }
    let root_origin = origin_key(&root_url);
    let scope_info = ScopeInfo {
        registrable_domain: config.registrable_domain.clone(),
        scope: config.scope,
    };
    let filters = FrontierPolicy::new(spec)?;
    let metrics = store.metrics().unwrap_or_default();
    let fetcher = HttpSession::new_with_metrics(spec, secrets, Arc::clone(&metrics))?;
    let robots = if spec.respect_robots_txt {
        Some(RobotsLoader::new_with_metrics(spec, Arc::clone(&metrics))?)
    } else {
        None
    };
    let run_clock = clock_for_domain(&config.registrable_domain);
    restore_persisted_session(
        store,
        emitter,
        browser,
        control,
        &fetcher,
        &run_clock,
        &scope_info.registrable_domain,
        &root_origin,
    )
    .await?;
    let site_semaphore = tokio::sync::Semaphore::new(spec.per_site_concurrency as usize);
    let render_slot = Arc::new(tokio::sync::Mutex::new(()));
    let verification_lock = Arc::new(tokio::sync::Mutex::new(()));
    let verification_gate = Arc::new(VerificationGate::new());
    let pacer = Arc::new(OriginPacer::new(Arc::clone(&run_clock)));
    let base_context = RunContext {
        store,
        emitter,
        control,
        spec,
        scope_info: &scope_info,
        filters: &filters,
        compiled_flags,
        fetcher: &fetcher,
        robots: robots.as_ref(),
        gate,
        pacer: Arc::clone(&pacer),
        browser,
        site_semaphore: &site_semaphore,
        render_slot,
        verification_lock,
        verification_gate: Arc::clone(&verification_gate),
        clock: run_clock,
        verification_retry: Arc::new(std::sync::Mutex::new(None)),
        deferred_responders: Vec::new(),
    };

    let mut stop_reason: Option<StopReason> = None;
    if let Some(pending) = startup_pending {
        let mut pending_ctx = base_context.fork();
        match pending_ctx
            .resume_pending_verification(pending, startup_trigger_key, startup_trigger_url)
            .await
        {
            Ok(WaitAction::Paused) => stop_reason = Some(StopReason::Paused),
            Ok(WaitAction::Cancelled) => stop_reason = Some(StopReason::Cancelled),
            Ok(_) => {}
            Err(error) => stop_reason = Some(StopReason::Error(error)),
        }
    }

    let mut workers = FuturesUnordered::new();
    let max_workers = (spec.per_site_concurrency as usize).max(1);
    let mut after_host = String::new();
    let mut after_depth = 0_u32;
    let mut flush_ticker = tokio::time::interval(Duration::from_millis(100));
    flush_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    flush_ticker.tick().await;
    let hook_context = run_dir.display().to_string();

    while stop_reason.is_none() {
        if control.is_cancelled() {
            stop_reason = Some(StopReason::Cancelled);
            break;
        }
        if control.is_paused() {
            stop_reason = Some(StopReason::Paused);
            break;
        }
        while stop_reason.is_none()
            && workers.len() < max_workers
            && !control.is_cancelled()
            && !control.is_paused()
        {
            let special_retry = verification_gate.phase() == VerificationGatePhase::Retrying;
            let claim = if special_retry {
                let Some((_origin, _host, url_key, _trigger_url, _previous)) =
                    base_context.verification_session_snapshot()
                else {
                    break;
                };
                if url_key.is_empty() {
                    break;
                }
                let schedule = match store.url_claim_schedule(&url_key) {
                    Ok(schedule) => schedule,
                    Err(error) => {
                        stop_reason = Some(StopReason::Error(error));
                        break;
                    }
                };
                match schedule {
                    Some((state, _)) if matches!(state.as_str(), "queued" | "in_flight") => {
                        let lease_token = Uuid::now_v7().to_string();
                        let claim_now = now_timestamp();
                        let lease_expires_at = timestamp_after(&claim_now, LEASE_DURATION);
                        match store
                            .claim_url_by_key_fenced(
                                &url_key,
                                &lease_token,
                                &claim_now,
                                &lease_expires_at,
                            )
                            .await
                        {
                            Ok(claim) => claim,
                            Err(error) => {
                                stop_reason = Some(StopReason::Error(error));
                                break;
                            }
                        }
                    }
                    Some(_) | None => break,
                }
            } else if verification_gate.is_active() {
                break;
            } else {
                let lease_token = Uuid::now_v7().to_string();
                let claim_now = now_timestamp();
                let lease_expires_at = timestamp_after(&claim_now, LEASE_DURATION);
                let mut claim = match store
                    .claim_next_url_fair(
                        &lease_token,
                        &claim_now,
                        &lease_expires_at,
                        &after_host,
                        after_depth,
                    )
                    .await
                {
                    Ok(claim) => claim,
                    Err(error) => {
                        stop_reason = Some(StopReason::Error(error));
                        break;
                    }
                };
                if claim.is_none() && spec.mirror_site {
                    claim = match store
                        .claim_next_asset(&lease_token, &claim_now, &lease_expires_at)
                        .await
                    {
                        Ok(claim) => claim,
                        Err(error) => {
                            stop_reason = Some(StopReason::Error(error));
                            break;
                        }
                    };
                }
                claim
            };
            let Some(claim) = claim else {
                break;
            };
            if let Err(error) = crate::test_hooks::point("claim", &hook_context) {
                let _ = store
                    .release_url_claim(&claim.url_key, &claim.lease_token, &now_timestamp())
                    .await;
                stop_reason = Some(StopReason::Error(error));
                break;
            }
            if !special_retry {
                after_host = claim.host.clone();
                after_depth = claim.depth;
            }
            if control.is_cancelled() {
                let _ = store
                    .release_url_claim(&claim.url_key, &claim.lease_token, &now_timestamp())
                    .await;
                stop_reason = Some(StopReason::Cancelled);
                break;
            }
            if control.is_paused() {
                let _ = store
                    .release_url_claim(&claim.url_key, &claim.lease_token, &now_timestamp())
                    .await;
                stop_reason = Some(StopReason::Paused);
                break;
            }
            let host_excluded = match store.is_host_excluded(&claim.host) {
                Ok(excluded) => excluded,
                Err(error) => {
                    stop_reason = Some(StopReason::Error(error));
                    break;
                }
            };
            if control.is_host_excluded(&claim.host) || host_excluded {
                let _ = store
                    .release_url_claim(&claim.url_key, &claim.lease_token, &now_timestamp())
                    .await;
                continue;
            }
            let mut worker_ctx = base_context.fork();
            let claim_key = claim.url_key.clone();
            workers.push(async move {
                let cancelled_claim = worker_ctx.control.is_cancelled();
                let outcome = match claim.kind {
                    UrlKind::Asset => worker_ctx.process_asset_claim(claim).await,
                    UrlKind::Page => worker_ctx.process_claim(claim).await,
                };
                match outcome {
                    Ok(outcome) => {
                        let owner_cancelled =
                            cancelled_claim || matches!(outcome, ProcessOutcome::Cancelled);
                        let settle =
                            if matches!(outcome, ProcessOutcome::Parked | ProcessOutcome::Paused) {
                                Ok(())
                            } else {
                                worker_ctx
                                    .settle_verification_retry(
                                        owner_cancelled,
                                        None,
                                        Some(&claim_key),
                                    )
                                    .await
                            };
                        worker_ctx.control.mark_excluded_hosts_handled();
                        settle.map(|()| outcome)
                    }
                    Err(error) => {
                        let _ = worker_ctx
                            .settle_verification_retry(true, Some(&error), Some(&claim_key))
                            .await;
                        worker_ctx.control.mark_excluded_hosts_handled();
                        Err(error)
                    }
                }
            });
        }
        if stop_reason.is_some() {
            break;
        }
        if workers.is_empty() {
            if verification_gate.is_active() {
                let mut sleep_for = Duration::from_millis(25);
                if verification_gate.phase() == VerificationGatePhase::Retrying {
                    let session = base_context.verification_session_snapshot();
                    match session {
                        Some((_origin, _host, url_key, _trigger_url, _previous))
                            if !url_key.is_empty() =>
                        {
                            match store.url_claim_schedule(&url_key) {
                                Ok(Some((state, next_attempt))) if state == "queued" => {
                                    if let Some(next_attempt) = next_attempt
                                        && let Some(due) = parse_timestamp(&next_attempt)
                                    {
                                        let wait = (due - Utc::now()).to_std().unwrap_or_default();
                                        if !wait.is_zero() {
                                            sleep_for = wait.min(Duration::from_millis(250));
                                        }
                                    }
                                }
                                Ok(Some((state, _)))
                                    if !matches!(state.as_str(), "queued" | "in_flight") =>
                                {
                                    let mut stop_ctx = base_context.fork();
                                    if let Err(error) =
                                        stop_ctx.settle_verification_retry(false, None, None).await
                                    {
                                        stop_reason = Some(StopReason::Error(error));
                                    }
                                    continue;
                                }
                                Ok(None) => {
                                    let mut stop_ctx = base_context.fork();
                                    if let Err(error) =
                                        stop_ctx.settle_verification_retry(false, None, None).await
                                    {
                                        stop_reason = Some(StopReason::Error(error));
                                    }
                                    continue;
                                }
                                Ok(Some(_)) => {}
                                Err(error) => {
                                    stop_reason = Some(StopReason::Error(error));
                                    break;
                                }
                            }
                        }
                        Some((_origin, _host, url_key, _trigger_url, _previous))
                            if url_key.is_empty() =>
                        {
                            let mut stop_ctx = base_context.fork();
                            if let Err(error) =
                                stop_ctx.settle_verification_retry(false, None, None).await
                            {
                                stop_reason = Some(StopReason::Error(error));
                            }
                            continue;
                        }
                        Some(_) | None => {}
                    }
                }
                let mut receiver = control.subscribe();
                let sleep = tokio::time::sleep(sleep_for);
                tokio::pin!(sleep);
                let mut flush_error = None;
                tokio::select! {
                    () = &mut sleep => {}
                    changed = receiver.changed() => {
                        if changed.is_err() {
                            tokio::task::yield_now().await;
                        }
                    }
                    _ = flush_ticker.tick() => {
                        if let Err(error) = queue_current_progress(store, emitter) {
                            flush_error = Some(error);
                        } else if let Err(error) = emitter.flush_pending(store).await {
                            flush_error = Some(error);
                        }
                    }
                }
                if let Some(error) = flush_error {
                    stop_reason = Some(StopReason::Error(error));
                }
                continue;
            }
            let next_parked = match store.next_parked_at(spec.mirror_site) {
                Ok(next) => next,
                Err(error) => {
                    stop_reason = Some(StopReason::Error(error));
                    break;
                }
            };
            let Some(next_at) = next_parked else {
                break;
            };
            let wait = parse_timestamp(&next_at)
                .map(|due| (due - Utc::now()).to_std().unwrap_or_default())
                .unwrap_or_default();
            let mut receiver = control.subscribe();
            let sleep_for = if wait.is_zero() {
                Duration::from_millis(25)
            } else {
                wait.min(Duration::from_millis(250))
            };
            let sleep = tokio::time::sleep(sleep_for);
            tokio::pin!(sleep);
            let mut flush_error = None;
            tokio::select! {
                () = &mut sleep => {}
                changed = receiver.changed() => {
                    if changed.is_err() {
                        tokio::task::yield_now().await;
                    }
                }
                _ = flush_ticker.tick() => {
                    if let Err(error) = queue_current_progress(store, emitter) {
                        flush_error = Some(error);
                    } else if let Err(error) = emitter.flush_pending(store).await {
                        flush_error = Some(error);
                    }
                }
            }
            if let Some(error) = flush_error {
                stop_reason = Some(StopReason::Error(error));
            }
            continue;
        }
        let mut receiver = control.subscribe();
        let mut worker_result = None;
        let mut flush_error = None;
        tokio::select! {
            maybe = workers.next() => { worker_result = maybe; }
            changed = receiver.changed() => {
                if changed.is_err() {
                    tokio::task::yield_now().await;
                }
            }
            _ = flush_ticker.tick() => {
                if let Err(error) = queue_current_progress(store, emitter) {
                    flush_error = Some(error);
                } else if let Err(error) = emitter.try_flush_pending(store).await {
                    flush_error = Some(error);
                }
            }
        }
        if let Some(error) = flush_error {
            stop_reason = Some(StopReason::Error(error));
            break;
        }
        if let Some(result) = worker_result {
            match result {
                Ok(ProcessOutcome::Continue | ProcessOutcome::Parked) => match store.snapshot() {
                    Ok(snapshot) => {
                        let progress_at = now_timestamp();
                        if let Err(error) = emit_progress(
                            store,
                            emitter,
                            snapshot.state,
                            snapshot.progress,
                            &progress_at,
                        )
                        .await
                        {
                            stop_reason = Some(StopReason::Error(error));
                        }
                    }
                    Err(error) => stop_reason = Some(StopReason::Error(error)),
                },
                Ok(ProcessOutcome::Paused) => {
                    stop_reason = Some(StopReason::Paused);
                }
                Ok(ProcessOutcome::Cancelled) => {
                    stop_reason = Some(StopReason::Cancelled);
                }
                Err(error) => {
                    stop_reason = Some(StopReason::Error(error));
                }
            }
        }
    }

    match stop_reason {
        None => finalize_terminal(store, run_dir, emitter, control).await,
        Some(StopReason::Paused) => {
            quiesce_workers(&mut workers, Duration::from_millis(1200)).await;
            drop(workers);
            if control.is_cancelled() {
                let mut stop_ctx = base_context.fork();
                let _ = stop_ctx.settle_verification_retry(true, None, None).await;
                finalize_cancel(store, run_dir, emitter, control, Some(browser)).await
            } else {
                let _ = base_context.clear_verification_runtime();
                let reason = control.pause_reason().unwrap_or(PauseReason::User);
                finalize_pause(store, run_dir, emitter, control, browser, reason).await
            }
        }
        Some(StopReason::Cancelled) => {
            quiesce_workers(&mut workers, Duration::from_millis(500)).await;
            drop(workers);
            let mut stop_ctx = base_context.fork();
            let _ = stop_ctx.settle_verification_retry(true, None, None).await;
            finalize_cancel(store, run_dir, emitter, control, Some(browser)).await
        }
        Some(StopReason::Error(error)) => {
            if matches!(error, CrawlError::Storage { .. }) && !control.is_cancelled() {
                drop(workers);
                finalize_storage_pause(store, run_dir, emitter, control, browser, &error).await?;
                Err(error)
            } else if control.is_cancelled() {
                quiesce_workers(&mut workers, Duration::from_millis(500)).await;
                drop(workers);
                let mut stop_ctx = base_context.fork();
                let _ = stop_ctx.settle_verification_retry(true, None, None).await;
                finalize_cancel(store, run_dir, emitter, control, Some(browser)).await
            } else {
                drop(workers);
                finalize_failed(store, emitter, control, browser, &error).await?;
                Err(error)
            }
        }
    }
}

async fn quiesce_workers<F>(workers: &mut FuturesUnordered<F>, grace: Duration)
where
    F: std::future::Future,
{
    let deadline = tokio::time::Instant::now() + grace;
    while !workers.is_empty() {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        match tokio::time::timeout(deadline - now, workers.next()).await {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => break,
        }
    }
}

fn is_html_content_type(content_type: Option<&str>) -> bool {
    let Some(content_type) = content_type else {
        return false;
    };
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    matches!(mime.as_str(), "text/html" | "application/xhtml+xml")
}

#[allow(clippy::too_many_arguments)]
async fn record_attempt(
    store: &Store,
    claim: &ClaimedUrl,
    started_at: &str,
    finished_at: &str,
    outcome: &str,
    http_status: Option<u16>,
    error: Option<String>,
    delay: Option<Duration>,
    next_attempt_at: Option<Timestamp>,
) -> Result<bool, CrawlError> {
    Ok(store
        .record_attempt(AttemptRecord {
            url_key: claim.url_key.clone(),
            lease_token: claim.lease_token.clone(),
            started_at: started_at.to_owned(),
            finished_at: finished_at.to_owned(),
            outcome: outcome.to_owned(),
            http_status,
            error,
            retry_after_ms: delay.map(|value| value.as_millis() as u64),
            next_attempt_at,
        })
        .await?
        .is_some())
}

fn clean_id(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn lease_lost() -> CrawlError {
    CrawlError::InvalidStateTransition {
        state: RunState::Running,
        action: "commit a completion with a stale lease".to_owned(),
    }
}

fn challenge_reason_label(reason: crate::events::VerificationReason) -> &'static str {
    match reason {
        crate::events::VerificationReason::Challenge => "challenge",
        crate::events::VerificationReason::Login => "login",
    }
}

fn jitter_seed(attempt_finished: &str, url_key: &str, attempt: u32) -> u64 {
    let mut seed = 0xcbf2_9ce4_8422_2325_u64;
    for byte in attempt_finished.bytes().chain(url_key.bytes()) {
        seed ^= u64::from(byte);
        seed = seed.wrapping_mul(0x0000_0100_0000_01b3);
    }
    seed ^ u64::from(attempt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::queries::{PendingArtifact, PendingArtifactOutcome};

    struct TestRunDir(PathBuf);

    impl Drop for TestRunDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn excluded_cross_host_commit_releases_still_active_claim() {
        let run_dir =
            std::env::temp_dir().join(format!("mc-run-commit-excluded-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&run_dir).expect("run dir");
        let _cleanup = TestRunDir(run_dir.clone());
        let spec = CrawlRunSpec {
            run_id: Some("01900000-0000-7000-8000-000000000201".to_owned()),
            root_url: "http://example.test/".to_owned(),
            js_mode: JsMode::Never,
            ..CrawlRunSpec::default()
        };
        let store = Store::open_in_run_dir(&run_dir).expect("store");
        store
            .initialize_run(NewRun {
                run_id: spec.run_id.clone().expect("run id"),
                site_id: spec.site_id.clone(),
                batch_id: spec.batch_id.clone(),
                original_root_url: spec.root_url.clone(),
                config: spec.snapshot().expect("snapshot"),
                created_at: "2026-12-16T00:00:00.000Z".to_owned(),
            })
            .await
            .expect("initialize run");
        let claim = store
            .claim_next_url(
                "lease-token",
                "2026-12-16T00:00:01.000Z",
                "2026-12-16T00:05:01.000Z",
            )
            .await
            .expect("claim root")
            .expect("root queued");
        let relative_path = "mirror/blog.example.test~p80/landing.html";
        let temp_path = "mirror/blog.example.test~p80/.tmp-artifact";
        assert_eq!(
            store
                .begin_pending_artifact(PendingArtifact {
                    artifact_id: "pending-artifact".to_owned(),
                    url_key: claim.url_key.clone(),
                    lease_token: claim.lease_token.clone(),
                    host: "blog.example.test".to_owned(),
                    kind: "mirror".to_owned(),
                    relative_path: relative_path.to_owned(),
                    temp_path: Some(temp_path.to_owned()),
                    sha256: "abc".to_owned(),
                    size_bytes: 3,
                    content_type: Some("text/html; charset=utf-8".to_owned()),
                    created_at: "2026-12-16T00:00:01.000Z".to_owned(),
                })
                .await
                .expect("begin pending"),
            PendingArtifactOutcome::Inserted
        );
        let excluded = store
            .exclude_host(
                "blog.example.test",
                "example.test",
                "2026-12-16T00:00:02.000Z",
            )
            .await
            .expect("exclude blog");
        assert_eq!(excluded.pending_artifacts.len(), 1);

        let (events_tx, _events_rx) = mpsc::channel(8);
        let emitter = EventEmitter::new(spec.run_id.clone().expect("run id"), events_tx, 0);
        let control = RunControl::new();
        let scope_info =
            crate::url_scope::resolve_scope_for_url(&Url::parse(&spec.root_url).expect("root url"))
                .expect("scope");
        let filters = FrontierPolicy::new(&spec).expect("filters");
        let compiled_flags = CompiledPatternSets::compile(&spec.pattern_sets).expect("flags");
        let fetcher = HttpSession::for_robots(&spec).expect("fetcher");
        let gate = RequestGate::new(1);
        let run_clock = clock_for_domain("example.test");
        let pacer = Arc::new(OriginPacer::new(Arc::clone(&run_clock)));
        let browser = SharedBrowser::new(BrowserRuntime {
            mode: JsMode::Never,
            gateway: None,
            version: None,
            unavailable: false,
            crashes: 0,
            disabled: false,
            disabled_warning_emitted: false,
        });
        let site_semaphore = tokio::sync::Semaphore::new(1);
        let context = RunContext {
            store: &store,
            emitter: &emitter,
            control: &control,
            spec: &spec,
            scope_info: &scope_info,
            filters: &filters,
            compiled_flags: &compiled_flags,
            fetcher: &fetcher,
            robots: None,
            gate: &gate,
            pacer,
            browser: &browser,
            site_semaphore: &site_semaphore,
            render_slot: Arc::new(tokio::sync::Mutex::new(())),
            verification_lock: Arc::new(tokio::sync::Mutex::new(())),
            verification_gate: Arc::new(VerificationGate::new()),
            clock: run_clock,
            verification_retry: Arc::new(std::sync::Mutex::new(None)),
            deferred_responders: Vec::new(),
        };
        let extras = CommitExtras {
            staged_artifacts: vec![StagedArtifact {
                artifact_id: "pending-artifact".to_owned(),
                relative_path: relative_path.to_owned(),
                temp_path: Some(temp_path.to_owned()),
            }],
            ..CommitExtras::default()
        };
        let outcome = context
            .commit_response(
                &claim,
                UrlCompletion {
                    http_status: Some(200),
                    content_type: Some("text/html; charset=utf-8".to_owned()),
                    body_size: Some(3),
                    final_url: Some("http://blog.example.test/landing".to_owned()),
                },
                Vec::new(),
                Vec::new(),
                extras,
                Some("rendered".to_owned()),
            )
            .await
            .expect("commit response");
        assert!(matches!(outcome, ProcessOutcome::Continue));
        let query_key = claim.url_key.clone();
        let row = store
            .read(move |connection| {
                connection
                    .query_row(
                        "SELECT state, lease_token FROM urls WHERE url_key = ?1",
                        rusqlite::params![query_key],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                    )
                    .map_err(|error| CrawlError::Storage {
                        path: None,
                        message: error.to_string(),
                    })
            })
            .expect("query claim row");
        assert_eq!(row, ("queued".to_owned(), None));
    }

    #[tokio::test]
    async fn verification_retry_failure_without_fallback_is_truthful_and_clears_pending() {
        let run_dir = std::env::temp_dir().join(format!("mc-run-retry-fail-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&run_dir).expect("run dir");
        let _cleanup = TestRunDir(run_dir.clone());
        let spec = CrawlRunSpec {
            run_id: Some("01900000-0000-7000-8000-000000000202".to_owned()),
            root_url: "http://verify-fail.example.test/start".to_owned(),
            js_mode: JsMode::Never,
            browser_fallback_enabled: false,
            ..CrawlRunSpec::default()
        };
        let store = Store::open_in_run_dir(&run_dir).expect("store");
        store
            .initialize_run(NewRun {
                run_id: spec.run_id.clone().expect("run id"),
                site_id: spec.site_id.clone(),
                batch_id: spec.batch_id.clone(),
                original_root_url: spec.root_url.clone(),
                config: spec.snapshot().expect("snapshot"),
                created_at: "2026-12-16T00:00:00.000Z".to_owned(),
            })
            .await
            .expect("initialize run");
        let claim = store
            .claim_next_url(
                "lease-token",
                "2026-12-16T00:00:01.000Z",
                "2026-12-16T00:05:01.000Z",
            )
            .await
            .expect("claim root")
            .expect("root queued");
        let url = Url::parse(&claim.canonical_url).expect("url");
        let origin = origin_key(&url);
        let pending = PendingVerification {
            host: claim.host.clone(),
            origin: origin.clone(),
            attempt: 2,
            reason: crate::events::VerificationReason::Challenge,
        };
        store
            .set_state(
                RunState::AwaitingVerification,
                None,
                None,
                "2026-12-16T00:00:02.000Z",
            )
            .await
            .expect("awaiting state");
        store
            .set_origin_verification(
                OriginVerificationState {
                    origin: origin.clone(),
                    host: claim.host.clone(),
                    consecutive_attempts: 2,
                    browser_only: false,
                    blocked_challenge: false,
                },
                "2026-12-16T00:00:02.000Z",
            )
            .await
            .expect("origin state");
        store
            .set_pending_verification_with_trigger(
                Some(pending.clone()),
                Some(claim.url_key.clone()),
                Some(url.to_string()),
            )
            .await
            .expect("pending verification");

        let (events_tx, mut events_rx) = mpsc::channel(64);
        let emitter = EventEmitter::new(spec.run_id.clone().expect("run id"), events_tx, 0);
        let control = RunControl::new();
        let scope_info = crate::url_scope::resolve_scope_for_url(&url).expect("scope");
        let filters = FrontierPolicy::new(&spec).expect("filters");
        let compiled_flags = CompiledPatternSets::compile(&spec.pattern_sets).expect("flags");
        let fetcher = HttpSession::for_robots(&spec).expect("fetcher");
        let gate = RequestGate::new(1);
        let run_clock = clock_for_domain(&claim.host);
        let pacer = Arc::new(OriginPacer::new(Arc::clone(&run_clock)));
        let browser = SharedBrowser::new(BrowserRuntime {
            mode: JsMode::Never,
            gateway: None,
            version: None,
            unavailable: false,
            crashes: 0,
            disabled: false,
            disabled_warning_emitted: false,
        });
        let site_semaphore = tokio::sync::Semaphore::new(1);
        let mut context = RunContext {
            store: &store,
            emitter: &emitter,
            control: &control,
            spec: &spec,
            scope_info: &scope_info,
            filters: &filters,
            compiled_flags: &compiled_flags,
            fetcher: &fetcher,
            robots: None,
            gate: &gate,
            pacer,
            browser: &browser,
            site_semaphore: &site_semaphore,
            render_slot: Arc::new(tokio::sync::Mutex::new(())),
            verification_lock: Arc::new(tokio::sync::Mutex::new(())),
            verification_gate: Arc::new(VerificationGate::new()),
            clock: run_clock,
            verification_retry: Arc::new(std::sync::Mutex::new(None)),
            deferred_responders: Vec::new(),
        };
        context.verification_gate.set_retrying();
        context.control.set_verification_accepting(true);
        let (responder_tx, responder_rx) = tokio::sync::oneshot::channel();
        context.set_verification_session(VerificationRetryState {
            origin: origin.clone(),
            host: claim.host.clone(),
            url_key: claim.url_key.clone(),
            trigger_url: url.to_string(),
            previous_attempt: 2,
            responder: Some(responder_tx),
        });

        let resolution = context
            .resolve_http_retry_failure(&claim, &url, "truncated body after 3 attempts")
            .await
            .expect("resolve retry failure");
        assert!(matches!(resolution, RetryFailureResolution::SettledFailure));
        let responder_result = responder_rx.await.expect("responder delivered");
        match responder_result {
            Err(CrawlError::Verification { message }) => {
                assert!(message.contains("truncated body after 3 attempts"));
                assert!(!message.contains("succeeded"));
            }
            other => panic!("expected typed verification error, got {other:?}"),
        }
        let snapshot = store.snapshot().expect("snapshot");
        assert_eq!(snapshot.state, RunState::Running);
        assert_eq!(snapshot.pause_reason, None);
        assert_eq!(snapshot.pending_verification, None);
        let state = store
            .load_origin_verification(&origin)
            .expect("load origin verification")
            .expect("origin verification row");
        assert_eq!(state.consecutive_attempts, 2);
        assert!(!state.browser_only);
        assert!(!state.blocked_challenge);
        assert_eq!(
            context.verification_gate.phase(),
            VerificationGatePhase::Idle
        );
        assert!(
            context
                .verification_retry
                .lock()
                .expect("retry lock")
                .is_none()
        );
        assert!(context.deferred_responders.is_empty());
        let logs = store.list_logs(None, 20).expect("logs");
        let messages: Vec<&str> = logs
            .items
            .iter()
            .map(|entry| entry.message.as_str())
            .collect();
        assert!(
            messages.iter().any(|message| {
                message.contains("Verification retry for")
                    && message.contains("failed")
                    && message.contains("truncated body after 3 attempts")
            }),
            "{messages:?}"
        );
        assert!(
            !messages
                .iter()
                .any(|message| message.contains("succeeded")
                    || message.contains("Verification resumed")),
            "{messages:?}"
        );
        let mut events = Vec::new();
        while let Ok(event) = events_rx.try_recv() {
            events.push(event);
        }
        assert!(events.iter().any(|event| matches!(
            event,
            RunEvent::RunStateChanged {
                state: RunState::Running,
                pause_reason: None,
                ..
            }
        )));
        assert!(events.iter().any(|event| matches!(
            event,
            RunEvent::VerificationResolved {
                outcome: VerificationOutcome::Failed,
                ..
            }
        )));
        let (stale_tx, _stale_rx) = tokio::sync::oneshot::channel();
        let stale = context.control.request_verification(
            VerificationCommand::Complete,
            pending,
            0,
            stale_tx,
        );
        assert!(matches!(
            stale,
            Err(CrawlError::InvalidStateTransition { .. })
        ));
    }

    #[test]
    fn origin_pacer_tracks_clock_advances_and_wall_fallback() {
        let clock = crate::clock::TestClock::new("2026-12-16T00:00:00.000Z");
        let pacer = OriginPacer::new(clock.clone() as Arc<dyn Clock>);
        pacer.mark("http://pace.example.test");
        assert!(
            !pacer
                .remaining("http://pace.example.test", Duration::from_millis(1000))
                .is_zero()
        );
        clock.advance(Duration::from_millis(1500));
        assert_eq!(
            pacer.remaining("http://pace.example.test", Duration::from_millis(1000)),
            Duration::ZERO
        );
        assert!(
            pacer
                .reserve_if_due("http://pace.example.test", Duration::from_millis(1000))
                .is_none()
        );
    }

    #[tokio::test]
    async fn event_emitter_batches_logs_and_throttles_progress_and_data() {
        let dir = std::env::temp_dir().join(format!("mc-emitter-unit-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let store = Store::open_in_run_dir(&dir).expect("open store");
        let (sender, mut receiver) = mpsc::channel(32);
        let emitter = EventEmitter::new("unit-run".to_owned(), sender, 0);
        let at = now_timestamp();
        emitter.queue_log(LogEntry {
            seq: 1,
            at: at.clone(),
            level: LogLevel::Info,
            message: "first".to_owned(),
        });
        emitter.queue_log(LogEntry {
            seq: 2,
            at: at.clone(),
            level: LogLevel::Info,
            message: "second".to_owned(),
        });
        emitter.queue_progress(
            RunState::Running,
            RunProgress {
                queued: 1,
                ..RunProgress::default()
            },
        );
        emitter.queue_data_changed(vec![DataKind::Links]);
        emitter.flush_pending(&store).await.expect("flush pending");
        let mut first = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            first.push(event);
        }
        assert_eq!(first.len(), 3);
        assert!(matches!(
            &first[0],
            RunEvent::RunLog { entries, .. } if entries.len() == 2
        ));
        assert!(matches!(first[1], RunEvent::RunProgress { .. }));
        assert!(
            matches!(&first[2], RunEvent::RunDataChanged { kinds, .. } if kinds == &vec![DataKind::Links])
        );

        emitter.queue_progress(
            RunState::Running,
            RunProgress {
                queued: 2,
                ..RunProgress::default()
            },
        );
        emitter.queue_data_changed(vec![DataKind::Links, DataKind::Matches]);
        emitter
            .flush_pending(&store)
            .await
            .expect("throttled flush");
        assert!(
            receiver.try_recv().is_err(),
            "progress/data must be throttled within the coalescing window"
        );
        tokio::time::sleep(Duration::from_millis(320)).await;
        emitter.flush_all(&store).await.expect("flush all");
        let mut later = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            later.push(event);
        }
        assert!(later.iter().any(|event| matches!(
            event,
            RunEvent::RunProgress { progress, .. } if progress.queued == 2
        )));
        assert!(later.iter().any(|event| matches!(
            event,
            RunEvent::RunDataChanged { kinds, .. }
                if kinds == &vec![DataKind::Links, DataKind::Matches]
        )));
        drop(emitter);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
