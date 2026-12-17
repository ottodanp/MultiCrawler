//! Recursive BFS supervisor, event bridge, cancellation, and pacing for Stage 2.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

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
use crate::clock::{Clock, clock_for_domain, now_timestamp, timestamp_after};
use crate::config::{CrawlRunSpec, JsMode, RunConfigSnapshot, RunSecrets};
use crate::error::CrawlError;
use crate::events::{
    DataKind, LogEntry, LogLevel, PauseReason, PendingVerification, RunEvent, RunProgress,
    RunState, VerificationOutcome,
};
use crate::extract::{ExtractedPage, extract_page};
use crate::flags::{CompiledPatternSets, ScanOutcome};
use crate::frontier::{FrontierPolicy, Precheck};
use crate::gate::{RequestGate, RequestPermit};
use crate::http::{
    AttemptOutcome, ChallengeSignal, FetchFailureKind, HttpSession, MAX_ATTEMPTS,
    MAX_REDIRECT_HOPS, MAX_RETRY_AFTER, detect_rendered_challenge, jittered_backoff,
};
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
    excluded_hosts: RwLock<HashSet<String>>,
    excluded_handled: RwLock<HashSet<String>>,
    revision: watch::Sender<u64>,
    verification_tx: mpsc::UnboundedSender<VerificationRequest>,
    verification_rx: Mutex<mpsc::UnboundedReceiver<VerificationRequest>>,
    verification_epoch: AtomicU64,
    verification_closed: std::sync::Mutex<bool>,
    verification_send_lock: std::sync::Mutex<()>,
}

impl RunControl {
    pub(crate) fn new() -> Self {
        let (revision, _receiver) = watch::channel(0_u64);
        let (verification_tx, verification_rx) = mpsc::unbounded_channel();
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            excluded_hosts: RwLock::new(HashSet::new()),
            excluded_handled: RwLock::new(HashSet::new()),
            revision,
            verification_tx,
            verification_rx: Mutex::new(verification_rx),
            verification_epoch: AtomicU64::new(0),
            verification_closed: std::sync::Mutex::new(false),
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

    pub(crate) fn request_cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.bump();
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

pub(crate) struct EventEmitter {
    run_id: RunId,
    sender: mpsc::Sender<RunEvent>,
    next_seq: AtomicU64,
    lock: Mutex<()>,
}

impl EventEmitter {
    pub(crate) fn new(
        run_id: RunId,
        sender: mpsc::Sender<RunEvent>,
        persisted_max_seq: u64,
    ) -> Self {
        Self {
            run_id,
            sender,
            next_seq: AtomicU64::new(persisted_max_seq),
            lock: Mutex::new(()),
        }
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

    pub(crate) fn run_id(&self) -> &RunId {
        &self.run_id
    }
}

pub(crate) async fn emit_log(
    store: &Store,
    emitter: &EventEmitter,
    level: LogLevel,
    message: impl AsRef<str>,
) -> Result<LogEntry, CrawlError> {
    let entry = store.append_log(level, message.as_ref()).await?;
    let run_id = emitter.run_id().clone();
    let event_entry = entry.clone();
    emitter
        .emit(store, &entry.at, move |seq| RunEvent::RunLog {
            run_id,
            seq,
            entries: vec![event_entry],
        })
        .await?;
    Ok(entry)
}

pub(crate) async fn emit_state_changed(
    store: &Store,
    emitter: &EventEmitter,
    state: RunState,
    pause_reason: Option<PauseReason>,
    error_summary: Option<String>,
    at: &Timestamp,
) -> Result<(), CrawlError> {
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
    store: &Store,
    emitter: &EventEmitter,
    state: RunState,
    progress: RunProgress,
    at: &Timestamp,
) -> Result<(), CrawlError> {
    let run_id = emitter.run_id().clone();
    emitter
        .emit(store, at, move |seq| RunEvent::RunProgress {
            run_id,
            seq,
            state,
            progress,
        })
        .await?;
    Ok(())
}

pub(crate) async fn emit_data_changed(
    store: &Store,
    emitter: &EventEmitter,
    kinds: Vec<DataKind>,
) -> Result<(), CrawlError> {
    let run_id = emitter.run_id().clone();
    let at = now_timestamp();
    emitter
        .emit(store, &at, move |seq| RunEvent::RunDataChanged {
            run_id,
            seq,
            kinds,
        })
        .await?;
    Ok(())
}

pub(crate) async fn emit_verification_required(
    store: &Store,
    emitter: &EventEmitter,
    pending: PendingVerification,
    at: &Timestamp,
) -> Result<(), CrawlError> {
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
            created_at,
        })
        .await?;
    if let Some(version) = provision.version.clone() {
        store.set_browser_version(Some(version)).await?;
    }

    let persisted_max_seq = store.max_event_seq()?;
    let emitter = Arc::new(EventEmitter::new(run_id.clone(), events, persisted_max_seq));
    let control = Arc::new(RunControl::new());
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

    let task_store = store;
    let task_run_dir = run_dir.to_path_buf();
    let task_mode = spec.js_mode;
    let task_spec = spec;
    let task_secrets = secrets;
    let task_compiled_flags = compiled_flags;
    let task_browser = BrowserRuntime::from_provision(task_mode, provision);
    if let Some(gateway) = &task_browser.gateway {
        gateway.set_cancellation_flag(control.cancelled_flag());
    }
    tokio::spawn(async move {
        let result = run_with_fallback(
            task_store,
            task_run_dir,
            task_spec,
            task_secrets,
            task_compiled_flags,
            task_browser,
            gate,
            emitter,
            control,
        )
        .await;
        // `send_replace` updates the watch value even when no receiver is
        // subscribed yet, so a fast run cannot lose its completion result
        // before a later `wait()` subscribes.
        completion_tx.send_replace(Some(result));
    });
    Ok(handle)
}

#[allow(clippy::too_many_arguments)]
async fn run_with_fallback(
    store: Store,
    run_dir: PathBuf,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
    compiled_flags: CompiledPatternSets,
    mut browser: BrowserRuntime,
    gate: Arc<RequestGate>,
    emitter: Arc<EventEmitter>,
    control: Arc<RunControl>,
) -> Result<(), CrawlError> {
    let result = run_supervisor(
        &store,
        &run_dir,
        &spec,
        &secrets,
        &compiled_flags,
        &mut browser,
        &gate,
        &emitter,
        &control,
    )
    .await;
    if let Some(gateway) = browser.gateway.clone() {
        let _ = gateway.shutdown().await;
    }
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

pub(crate) struct OriginPacer {
    last_started: std::sync::Mutex<HashMap<String, Instant>>,
}

impl OriginPacer {
    pub(crate) fn new() -> Self {
        Self {
            last_started: std::sync::Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn mark(&self, origin: &str) {
        if let Ok(mut started) = self.last_started.lock() {
            started.insert(origin.to_owned(), Instant::now());
        }
    }

    pub(crate) fn remaining(&self, origin: &str, delay: Duration) -> Duration {
        if delay.is_zero() {
            return Duration::ZERO;
        }
        let last = self
            .last_started
            .lock()
            .ok()
            .and_then(|started| started.get(origin).copied());
        last.map_or(Duration::ZERO, |last| delay.saturating_sub(last.elapsed()))
    }

    async fn wait(
        &self,
        origin: &str,
        delay: Duration,
        control: &RunControl,
        host: &str,
    ) -> WaitOutcome {
        let mut receiver = control.subscribe();
        if let Some(state) = control_state(control, host) {
            return state;
        }
        let remaining = self.remaining(origin, delay);
        if !remaining.is_zero() {
            return wait_with_control(remaining, control, &mut receiver, host).await;
        }
        WaitOutcome::Ready
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitOutcome {
    Ready,
    Cancelled,
    HostExcluded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessOutcome {
    Continue,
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
    } else if control.is_host_excluded(host) {
        Some(WaitOutcome::HostExcluded)
    } else {
        None
    }
}

async fn wait_with_control(
    duration: Duration,
    control: &RunControl,
    receiver: &mut watch::Receiver<u64>,
    host: &str,
) -> WaitOutcome {
    if let Some(state) = control_state(control, host) {
        return state;
    }
    if duration.is_zero() {
        return WaitOutcome::Ready;
    }
    let sleep = tokio::time::sleep(duration);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            () = &mut sleep => {
                return control_state(control, host).unwrap_or(WaitOutcome::Ready);
            }
            changed = receiver.changed() => {
                if changed.is_err() {
                    return WaitOutcome::Ready;
                }
                if let Some(state) = control_state(control, host) {
                    return state;
                }
            }
        }
    }
}

async fn wait_duration(duration: Duration, control: &RunControl, host: &str) -> WaitOutcome {
    let mut receiver = control.subscribe();
    wait_with_control(duration, control, &mut receiver, host).await
}

enum FetchStep {
    Outcome(AttemptOutcome),
    Cancelled,
    HostExcluded,
}

struct SessionRefresh<'a> {
    store: &'a Store,
    emitter: &'a EventEmitter,
    control: &'a RunControl,
    browser: &'a mut BrowserRuntime,
    scope_info: &'a ScopeInfo,
    clock: &'a Arc<dyn Clock>,
    fetcher: &'a HttpSession,
}

impl SessionRefresh<'_> {
    async fn ensure_gateway(&mut self) -> Result<Option<Arc<dyn BrowserGateway>>, CrawlError> {
        ensure_browser_gateway(
            self.browser,
            self.store,
            self.emitter,
            &self.scope_info.registrable_domain,
            self.control,
        )
        .await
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
    match pacer.wait(origin, delay, control, host).await {
        WaitOutcome::Ready => {}
        WaitOutcome::Cancelled => return Ok((FetchStep::Cancelled, false)),
        WaitOutcome::HostExcluded => return Ok((FetchStep::HostExcluded, false)),
    }
    let permit: RequestPermit<'_> = {
        let acquire = gate.acquire();
        tokio::pin!(acquire);
        loop {
            tokio::select! {
                permit = &mut acquire => break permit,
                changed = receiver.changed() => {
                    if changed.is_err() {
                        return Err(CrawlError::Storage {
                            path: None,
                            message: "run control channel closed while waiting for a slot"
                                .to_owned(),
                        });
                    }
                    if let Some(state) = control_state(control, host) {
                        return Ok((stop_fetch_step(state), false));
                    }
                }
            }
        }
    };
    if let Some(state) = control_state(control, host) {
        drop(permit);
        return Ok((stop_fetch_step(state), false));
    }
    // Re-check pacing after slot acquisition so request starts stay spaced
    // even when the shared gate queued this request. Mark immediately before
    // the request is actually issued.
    let remaining = pacer.remaining(origin, delay);
    if !remaining.is_zero() {
        match wait_with_control(remaining, control, &mut receiver, host).await {
            WaitOutcome::Ready => {}
            WaitOutcome::Cancelled => {
                drop(permit);
                return Ok((FetchStep::Cancelled, false));
            }
            WaitOutcome::HostExcluded => {
                drop(permit);
                return Ok((FetchStep::HostExcluded, false));
            }
        }
    }
    let ttl_refreshed = match session.ensure_fresh(origin).await {
        Ok(refreshed) => refreshed,
        Err(error) => {
            drop(permit);
            return Err(error);
        }
    };
    pacer.mark(origin);
    let fetch_future = fetcher.fetch_once(url);
    tokio::pin!(fetch_future);
    let result = loop {
        tokio::select! {
            outcome = &mut fetch_future => break Some(outcome),
            changed = receiver.changed() => {
                if changed.is_err() {
                    drop(permit);
                    return Err(CrawlError::Storage {
                        path: None,
                        message: "run control channel closed during fetch".to_owned(),
                    });
                }
                if let Some(state) = control_state(control, host) {
                    break match state {
                        WaitOutcome::Cancelled => None,
                        WaitOutcome::HostExcluded => None,
                        WaitOutcome::Ready => None,
                    };
                }
            }
        }
    };
    drop(permit);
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
        WaitOutcome::Cancelled => FetchStep::Cancelled,
        WaitOutcome::HostExcluded | WaitOutcome::Ready => FetchStep::HostExcluded,
    }
}

struct VerificationRetryState {
    origin: String,
    host: String,
    previous_attempt: u8,
    responder: Option<oneshot::Sender<Result<(), CrawlError>>>,
}

enum ChallengeDecision {
    Retry,
    BrowserOnly,
    Continue,
    Cancelled,
    Excluded,
}

enum WaitAction {
    Retry(oneshot::Sender<Result<(), CrawlError>>),
    Skip,
    Excluded,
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
    browser: &'a mut BrowserRuntime,
    clock: Arc<dyn Clock>,
    verification_retry: Option<VerificationRetryState>,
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
        ensure_browser_gateway(
            self.browser,
            self.store,
            self.emitter,
            &self.scope_info.registrable_domain,
            self.control,
        )
        .await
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

    async fn resolve_http_retry_success(&mut self, url: &Url) -> Result<(), CrawlError> {
        let matches = self
            .verification_retry
            .as_ref()
            .is_some_and(|retry| retry.origin == origin_key(url));
        if !matches {
            return Ok(());
        }
        let retry = self
            .verification_retry
            .take()
            .expect("retry state checked above");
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
        if let Some(responder) = retry.responder {
            self.deferred_responders.push(responder);
        }
        Ok(())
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
    ) -> Result<(), CrawlError> {
        let Some(retry) = self.verification_retry.take() else {
            self.respond_deferred(error);
            return Ok(());
        };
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
        let origin = Url::parse(&pending.origin)
            .map_err(|error| format!("invalid pending verification origin: {error}"))?;
        let request = VerificationBrowserRequest {
            origin,
            profile_dir: profile_directory(&self.scope_info.registrable_domain),
            headful: true,
        };
        gateway
            .launch_verification_browser(request)
            .await
            .map_err(|error| error.message().to_owned())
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

        let pending: PendingVerification;
        if let Some(retry) = self.verification_retry.as_ref()
            && retry.origin == origin
        {
            if retry.previous_attempt >= 2 {
                let now = self.clock.now_timestamp();
                self.store
                    .set_origin_verification(
                        OriginVerificationState {
                            origin: origin.to_owned(),
                            host: current_host.to_owned(),
                            consecutive_attempts: retry.previous_attempt,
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
                return Ok(ChallengeDecision::BrowserOnly);
            }
            let previous = self
                .verification_retry
                .take()
                .expect("retry state checked above");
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
                .set_pending_verification(Some(pending.clone()))
                .await?;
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
                .set_pending_verification(Some(pending.clone()))
                .await?;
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

        match self.await_verification_command(claim, &pending).await? {
            WaitAction::Retry(responder) => {
                self.verification_retry = Some(VerificationRetryState {
                    origin: origin.to_owned(),
                    host: current_host.to_owned(),
                    previous_attempt: pending.attempt,
                    responder: Some(responder),
                });
                Ok(ChallengeDecision::Retry)
            }
            WaitAction::Skip => Ok(ChallengeDecision::Continue),
            WaitAction::Excluded => Ok(ChallengeDecision::Excluded),
            WaitAction::Cancelled => Ok(ChallengeDecision::Cancelled),
        }
    }

    async fn await_verification_command(
        &mut self,
        _claim: &ClaimedUrl,
        pending: &PendingVerification,
    ) -> Result<WaitAction, CrawlError> {
        let mut control_rx = self.control.subscribe();
        let mut browser_open = false;
        loop {
            if self.control.is_cancelled() {
                if browser_open && let Ok(Some(gateway)) = self.ensure_gateway().await {
                    let _ = gateway.close_verification_browser().await;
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
            if self.control.is_host_excluded(&pending.host)
                || self.store.is_host_excluded(&pending.host)?
            {
                if browser_open
                    && let Ok(Some(gateway)) = self.ensure_gateway().await
                    && let Err(error) = gateway.close_verification_browser().await
                {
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
                            if let Err(error) = gateway.close_verification_browser().await {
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
                                if let Err(error) = gateway.close_verification_browser().await {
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
        if !self.browser.can_render() {
            return RenderAttempt::Unavailable;
        }
        let Some(gateway) = self.browser.gateway.clone() else {
            return RenderAttempt::Unavailable;
        };
        let control = self.control;
        let gate = self.gate;
        if control.is_cancelled() || control.is_host_excluded(&claim.host) {
            return RenderAttempt::Cancelled;
        }
        let mut receiver = control.subscribe();
        let acquire = gate.acquire();
        tokio::pin!(acquire);
        let permit = loop {
            if control.is_cancelled() || control.is_host_excluded(&claim.host) {
                return RenderAttempt::Cancelled;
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
            return RenderAttempt::Cancelled;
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
        let result = gateway.render(render_request).await;
        drop(permit);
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
                let disabled_now = self.browser.record_failure(&error);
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
        let current_host = current_url
            .host_str()
            .map(scope_host_key)
            .unwrap_or_default();
        if browser_only && self.browser.gateway.is_none() {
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
        if self.control.is_host_excluded(&claim.host) || self.store.is_host_excluded(&claim.host)? {
            return Ok(ProcessOutcome::Continue);
        }
        match attempt {
            RenderAttempt::Cancelled => {
                self.release_claim(&claim).await?;
                if self.control.is_cancelled() {
                    Ok(ProcessOutcome::Cancelled)
                } else {
                    Ok(ProcessOutcome::Continue)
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
                Ok(ProcessOutcome::Continue)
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
                Ok(ProcessOutcome::Continue)
            }
            RenderAttempt::Success {
                outcome,
                redirect_links,
                blocked_count,
            } => {
                if browser_only
                    && let Some((reason, evidence)) = detect_rendered_challenge(&outcome)
                {
                    let reason_label = challenge_reason_label(reason);
                    let _ = record_attempt(
                        self.store,
                        &claim,
                        &attempt_started,
                        &attempt_finished,
                        "challenge",
                        outcome.http_status,
                        Some(format!("{reason_label}: {evidence}")),
                        None,
                        None,
                    )
                    .await?;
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
                    return Ok(ProcessOutcome::Continue);
                }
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
                self.commit_response(&claim, completion, links, discovered, extras, Some(message))
                    .await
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
        let mut retries_in_hop = 0_u32;
        let mut redirect_links: Vec<LinkRow> = Vec::new();

        loop {
            if self.control.is_cancelled() {
                self.release_claim(&claim).await?;
                return Ok(ProcessOutcome::Cancelled);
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
                    self.resolve_http_retry_success(&current_url).await?;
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
                        let render_attempt = self.attempt_render(&claim, &response.url).await;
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
                                } else {
                                    rendered = Some((outcome, blocked_count));
                                }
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
                                        "Browser render failed for {source_url} ({label}): {message}; keeping HTTP result"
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
                            }
                            RenderAttempt::Unavailable => {
                                if self.browser.mode == JsMode::Auto
                                    && self.browser.unavailable
                                    && !self.browser.disabled
                                {
                                    // The actionable warning is emitted once at run start.
                                }
                            }
                        }
                    }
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
                    self.resolve_http_retry_success(&current_url).await?;
                    let target = match canonicalize_url(target.as_str()) {
                        Ok(target) => target,
                        Err(error) => {
                            let message = format!("invalid redirect target: {error}");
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
                                emit_log(self.store, self.emitter, LogLevel::Error, message)
                                    .await?;
                            }
                            return Ok(ProcessOutcome::Continue);
                        }
                    };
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
                        self.resolve_http_retry_success(&current_url).await?;
                        let failed = self
                            .store
                            .fail_url_claim(
                                &claim.url_key,
                                &claim.lease_token,
                                &message,
                                failure.status,
                                &attempt_finished,
                            )
                            .await?;
                        if failed {
                            emit_log(self.store, self.emitter, LogLevel::Error, message).await?;
                        }
                        return Ok(ProcessOutcome::Continue);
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
                        Some(next_attempt_at),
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
                    match wait_duration(delay, self.control, &claim.host).await {
                        WaitOutcome::Cancelled => {
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Cancelled);
                        }
                        WaitOutcome::HostExcluded => return Ok(ProcessOutcome::Continue),
                        WaitOutcome::Ready => {}
                    }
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
                        ChallengeDecision::Continue | ChallengeDecision::Excluded => {
                            return Ok(ProcessOutcome::Continue);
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
                    self.resolve_http_retry_success(&current_url).await?;
                    let failed = self
                        .store
                        .fail_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            &failure.message,
                            None,
                            &attempt_finished,
                        )
                        .await?;
                    if failed {
                        emit_log(self.store, self.emitter, LogLevel::Error, failure.message)
                            .await?;
                    }
                    return Ok(ProcessOutcome::Continue);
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
        let mut retries_in_hop = 0_u32;
        loop {
            if self.control.is_cancelled() {
                self.release_claim(&claim).await?;
                return Ok(ProcessOutcome::Cancelled);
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
                    self.resolve_http_retry_success(&current_url).await?;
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
                    self.resolve_http_retry_success(&current_url).await?;
                    let target = match canonicalize_url(target.as_str()) {
                        Ok(target) => target,
                        Err(error) => {
                            let message = format!("invalid redirect target: {error}");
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
                                emit_log(self.store, self.emitter, LogLevel::Error, message)
                                    .await?;
                            }
                            return Ok(ProcessOutcome::Continue);
                        }
                    };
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
                        self.resolve_http_retry_success(&current_url).await?;
                        let failed = self
                            .store
                            .fail_url_claim(
                                &claim.url_key,
                                &claim.lease_token,
                                &message,
                                failure.status,
                                &attempt_finished,
                            )
                            .await?;
                        if failed {
                            emit_log(self.store, self.emitter, LogLevel::Error, message).await?;
                        }
                        return Ok(ProcessOutcome::Continue);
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
                        Some(next_attempt_at),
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
                    match wait_duration(delay, self.control, &claim.host).await {
                        WaitOutcome::Cancelled => {
                            self.release_claim(&claim).await?;
                            return Ok(ProcessOutcome::Cancelled);
                        }
                        WaitOutcome::HostExcluded => return Ok(ProcessOutcome::Continue),
                        WaitOutcome::Ready => {}
                    }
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
                        ChallengeDecision::Continue | ChallengeDecision::Excluded => {
                            return Ok(ProcessOutcome::Continue);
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
                    self.resolve_http_retry_success(&current_url).await?;
                    let failed = self
                        .store
                        .fail_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            &failure.message,
                            None,
                            &attempt_finished,
                        )
                        .await?;
                    if failed {
                        emit_log(self.store, self.emitter, LogLevel::Error, failure.message)
                            .await?;
                    }
                    return Ok(ProcessOutcome::Continue);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_supervisor(
    store: &Store,
    run_dir: &Path,
    spec: &CrawlRunSpec,
    secrets: &RunSecrets,
    compiled_flags: &CompiledPatternSets,
    browser: &mut BrowserRuntime,
    gate: &Arc<RequestGate>,
    emitter: &EventEmitter,
    control: &RunControl,
) -> Result<(), CrawlError> {
    let started_at = now_timestamp();
    store
        .set_state(RunState::Running, None, None, &started_at)
        .await?;
    emit_state_changed(store, emitter, RunState::Running, None, None, &started_at).await?;
    emit_log(store, emitter, LogLevel::Info, "Run started").await?;
    if spec.js_mode == JsMode::Auto && browser.gateway.is_none() {
        emit_log(
            store,
            emitter,
            LogLevel::Warn,
            "No Chromium browser detected (Chrome, Edge, or Chromium); JavaScript app shells will be crawled over HTTP without rendering. Install Chrome, Edge, or Chromium to enable rendering.",
        )
        .await?;
    } else if let Some(version) = &browser.version {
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
    let running_progress = store.snapshot()?.progress;
    let progress_at = now_timestamp();
    emit_progress(
        store,
        emitter,
        RunState::Running,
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
    let scope_info = ScopeInfo {
        registrable_domain: config.registrable_domain.clone(),
        scope: config.scope,
    };
    let filters = FrontierPolicy::new(spec)?;
    let fetcher = HttpSession::new(spec, secrets)?;
    let robots = if spec.respect_robots_txt {
        Some(RobotsLoader::new(spec)?)
    } else {
        None
    };
    let run_clock = clock_for_domain(&config.registrable_domain);
    let mut context = RunContext {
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
        pacer: Arc::new(OriginPacer::new()),
        browser,
        clock: run_clock,
        verification_retry: None,
        deferred_responders: Vec::new(),
    };

    let mut cancelled = false;
    loop {
        if control.is_cancelled() {
            cancelled = true;
            break;
        }
        let lease_token = Uuid::now_v7().to_string();
        let claim_now = now_timestamp();
        let lease_expires_at = timestamp_after(&claim_now, LEASE_DURATION);
        let mut claim = store
            .claim_next_url(&lease_token, &claim_now, &lease_expires_at)
            .await?;
        if claim.is_none() && spec.mirror_site {
            claim = store
                .claim_next_asset(&lease_token, &claim_now, &lease_expires_at)
                .await?;
        }
        let Some(claim) = claim else {
            break;
        };
        if control.is_cancelled() {
            context.release_claim(&claim).await?;
            cancelled = true;
            break;
        }
        if control.is_host_excluded(&claim.host) || store.is_host_excluded(&claim.host)? {
            let _ = store
                .release_url_claim(&claim.url_key, &claim.lease_token, &claim_now)
                .await;
            continue;
        }
        let cancelled_claim = context.control.is_cancelled();
        let outcome = match claim.kind {
            UrlKind::Asset => context.process_asset_claim(claim).await,
            UrlKind::Page => context.process_claim(claim).await,
        };
        let outcome = match outcome {
            Ok(outcome) => {
                let owner_cancelled =
                    cancelled_claim || matches!(outcome, ProcessOutcome::Cancelled);
                context
                    .settle_verification_retry(owner_cancelled, None)
                    .await?;
                context.control.mark_excluded_hosts_handled();
                outcome
            }
            Err(error) => {
                let _ = context.settle_verification_retry(true, Some(&error)).await;
                context.control.mark_excluded_hosts_handled();
                return Err(error);
            }
        };
        match outcome {
            ProcessOutcome::Continue => {
                let progress = store.snapshot()?.progress;
                let progress_at = now_timestamp();
                emit_progress(store, emitter, RunState::Running, progress, &progress_at).await?;
            }
            ProcessOutcome::Cancelled => {
                cancelled = true;
                break;
            }
        }
    }

    let pending_before_terminal = store.snapshot()?.pending_verification;
    if pending_before_terminal.is_some() {
        control.bump_verification_epoch();
        store.set_pending_verification(None).await?;
    }
    let terminal_state = if cancelled {
        RunState::Cancelled
    } else {
        let snapshot = store.snapshot()?;
        let blocked_challenges = store.count_skipped_reason("blocked_challenge")?;
        if snapshot.progress.failed > 0 || blocked_challenges > 0 {
            RunState::CompletedWithErrors
        } else {
            RunState::Completed
        }
    };
    control
        .reject_verification_requests(
            terminal_state,
            "apply verification command after the run reached a terminal state",
        )
        .await;
    let final_log = if cancelled {
        "Run cancelled".to_owned()
    } else {
        format!("Run finished with state {}", terminal_state.as_str())
    };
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
            Some(summary.clone()),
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
    let run_id = emitter.run_id().clone();
    let output_dir = run_dir.to_path_buf();
    let final_progress = final_snapshot.progress.clone();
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
        let pacer = Arc::new(OriginPacer::new());
        let mut browser = BrowserRuntime {
            mode: JsMode::Never,
            gateway: None,
            version: None,
            unavailable: false,
            crashes: 0,
            disabled: false,
            disabled_warning_emitted: false,
        };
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
            browser: &mut browser,
            clock: clock_for_domain("example.test"),
            verification_retry: None,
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
}
