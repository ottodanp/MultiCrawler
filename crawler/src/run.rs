//! Seed-only run supervisor and event bridge for Stage 1 single-page runs.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::{Mutex, mpsc, watch};
use url::Url;
use uuid::Uuid;

use crate::api::{CrawlHandle, HandleInner, LinkKind, LinkRow};
use crate::clock::{now_timestamp, timestamp_after};
use crate::config::{CrawlRunSpec, RunSecrets};
use crate::error::CrawlError;
use crate::events::{LogEntry, LogLevel, PauseReason, RunEvent, RunProgress, RunState};
use crate::gate::RequestGate;
use crate::http::{
    AttemptOutcome, FetchFailureKind, HttpSession, MAX_ATTEMPTS, MAX_REDIRECT_HOPS,
    MAX_RETRY_AFTER, jittered_backoff,
};
use crate::run_dir;
use crate::store::Store;
use crate::store::queries::{AttemptRecord, NewRun, UrlCompletion};
use crate::url_scope::{ScopeInfo, is_in_scope};
use crate::{RunId, Timestamp};

const LEASE_DURATION: Duration = Duration::from_secs(300);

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
        // Events are hints; a slow or dropped subscriber must not stall the run.
        let _ = self.sender.try_send(event.clone());
        Ok(event)
    }

    fn run_id(&self) -> &RunId {
        &self.run_id
    }
}

async fn emit_log(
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

async fn emit_state_changed(
    store: &Store,
    emitter: &EventEmitter,
    state: RunState,
    pause_reason: Option<PauseReason>,
    error_summary: Option<String>,
    at: &Timestamp,
) -> Result<(), CrawlError> {
    let run_id = emitter.run_id().clone();
    let summary = error_summary.clone();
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

async fn emit_progress(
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

/// Start a seed-only run and spawn its supervisor task.
pub(crate) async fn start_run(
    run_dir: &Path,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
    gate: Arc<RequestGate>,
    events: mpsc::Sender<RunEvent>,
) -> Result<CrawlHandle, CrawlError> {
    let config = spec.snapshot()?;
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

    let persisted_max_seq = store.max_event_seq()?;
    let emitter = EventEmitter::new(run_id.clone(), events, persisted_max_seq);
    let (completion_tx, _completion_rx) = watch::channel::<Option<Result<(), CrawlError>>>(None);
    let handle = CrawlHandle {
        inner: Arc::new(HandleInner {
            store: store.clone(),
            run_id: run_id.clone(),
            output_dir: run_dir.to_path_buf(),
            completion: completion_tx.clone(),
        }),
    };

    let task_store = store;
    let task_run_dir = run_dir.to_path_buf();
    let task_spec = spec;
    let task_secrets = secrets;
    tokio::spawn(async move {
        let result = run_with_fallback(
            task_store,
            task_run_dir,
            task_spec,
            task_secrets,
            gate,
            emitter,
        )
        .await;
        let _ = completion_tx.send(Some(result));
    });
    Ok(handle)
}

async fn run_with_fallback(
    store: Store,
    run_dir: PathBuf,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
    gate: Arc<RequestGate>,
    emitter: EventEmitter,
) -> Result<(), CrawlError> {
    let result = run_supervisor(&store, &run_dir, &spec, &secrets, &gate, &emitter).await;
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
            let summary = error.to_string();
            let _ = store
                .set_state(state, pause_reason, Some(summary.clone()), &at)
                .await;
            let _ =
                emit_state_changed(&store, &emitter, state, pause_reason, Some(summary), &at).await;
        }
    }
    result
}

async fn run_supervisor(
    store: &Store,
    run_dir: &Path,
    spec: &CrawlRunSpec,
    secrets: &RunSecrets,
    gate: &Arc<RequestGate>,
    emitter: &EventEmitter,
) -> Result<(), CrawlError> {
    let started_at = now_timestamp();
    store
        .set_state(RunState::Running, None, None, &started_at)
        .await?;
    emit_state_changed(store, emitter, RunState::Running, None, None, &started_at).await?;
    emit_log(store, emitter, LogLevel::Info, "Run started").await?;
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

    let fetcher = HttpSession::new(spec, secrets)?;
    let config = store.config()?;
    let scope_info = ScopeInfo {
        registrable_domain: config.registrable_domain.clone(),
        scope: config.scope,
    };

    let lease_token = Uuid::now_v7().to_string();
    let claim_now = now_timestamp();
    let lease_expires_at = timestamp_after(&claim_now, LEASE_DURATION);
    let claim = store
        .claim_next_url(&lease_token, &claim_now, &lease_expires_at)
        .await?;
    if let Some(claim) = claim {
        process_claim(store, emitter, spec, &fetcher, &scope_info, gate, claim).await?;
    }

    let snapshot_after_url = store.snapshot()?;
    let terminal_state =
        if snapshot_after_url.progress.failed > 0 || snapshot_after_url.progress.skipped > 0 {
            RunState::CompletedWithErrors
        } else {
            RunState::Completed
        };
    emit_log(
        store,
        emitter,
        if terminal_state == RunState::Completed {
            LogLevel::Info
        } else {
            LogLevel::Warn
        },
        format!("Run finished with state {}", terminal_state.as_str()),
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

async fn process_claim(
    store: &Store,
    emitter: &EventEmitter,
    spec: &CrawlRunSpec,
    fetcher: &HttpSession,
    scope_info: &ScopeInfo,
    gate: &Arc<RequestGate>,
    claim: crate::store::ClaimedUrl,
) -> Result<(), CrawlError> {
    let mut current_url =
        Url::parse(&claim.canonical_url).map_err(|error| CrawlError::Storage {
            path: None,
            message: format!("stored canonical URL is invalid: {error}"),
        })?;
    let mut redirects_followed: u32 = 0;
    let mut retries_in_hop: u32 = 0;

    loop {
        let attempt_started = now_timestamp();
        let permit = gate.acquire().await;
        let outcome = fetcher.fetch_once(&current_url).await;
        drop(permit);
        let attempt_finished = now_timestamp();

        match outcome {
            AttemptOutcome::Response(response) => {
                let completion = UrlCompletion {
                    http_status: Some(response.status),
                    content_type: response.content_type.clone(),
                    body_size: Some(response.body_size()),
                    final_url: Some(response.url.to_string()),
                };
                record_attempt(
                    store,
                    &claim.url_key,
                    &attempt_started,
                    &attempt_finished,
                    "response",
                    Some(response.status),
                    None,
                    None,
                    None,
                )
                .await?;
                let committed = store
                    .complete_url_claim(
                        &claim.url_key,
                        &claim.lease_token,
                        completion,
                        &attempt_finished,
                    )
                    .await?;
                if !committed {
                    return Err(lease_lost());
                }
                emit_log(
                    store,
                    emitter,
                    LogLevel::Info,
                    format!(
                        "Fetched {} -> HTTP {} ({} bytes)",
                        response.url,
                        response.status,
                        response.body_size()
                    ),
                )
                .await?;
                return Ok(());
            }
            AttemptOutcome::Redirect { status, target } => {
                record_attempt(
                    store,
                    &claim.url_key,
                    &attempt_started,
                    &attempt_finished,
                    "redirect",
                    Some(status),
                    None,
                    None,
                    None,
                )
                .await?;
                if !is_in_scope(scope_info, &target) {
                    let target_host = target.host_str().unwrap_or_default().to_owned();
                    store
                        .insert_link(LinkRow {
                            source_url: claim.canonical_url.clone(),
                            target_url: target.to_string(),
                            anchor_text: String::new(),
                            kind: LinkKind::Redirect,
                            source_host: claim.host.clone(),
                            target_host,
                            source_depth: claim.depth,
                            exclusion_reason: None,
                        })
                        .await?;
                    let completion = UrlCompletion {
                        http_status: Some(status),
                        content_type: None,
                        body_size: None,
                        final_url: Some(target.to_string()),
                    };
                    let committed = store
                        .complete_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            completion,
                            &attempt_finished,
                        )
                        .await?;
                    if !committed {
                        return Err(lease_lost());
                    }
                    emit_log(
                        store,
                        emitter,
                        LogLevel::Info,
                        format!(
                            "Redirect to out-of-scope target {target} recorded without fetching"
                        ),
                    )
                    .await?;
                    return Ok(());
                }
                if redirects_followed >= MAX_REDIRECT_HOPS as u32 {
                    let message = format!("redirect limit exceeded ({MAX_REDIRECT_HOPS} hops)");
                    let failed = store
                        .fail_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            &message,
                            Some(status),
                            &attempt_finished,
                        )
                        .await?;
                    if !failed {
                        return Err(lease_lost());
                    }
                    emit_log(store, emitter, LogLevel::Warn, message).await?;
                    return Ok(());
                }
                redirects_followed += 1;
                retries_in_hop = 0;
                current_url = target;
                emit_log(
                    store,
                    emitter,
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
                    record_attempt(
                        store,
                        &claim.url_key,
                        &attempt_started,
                        &attempt_finished,
                        "retry_exhausted",
                        failure.status,
                        Some(summary),
                        None,
                        None,
                    )
                    .await?;
                    let failed = store
                        .fail_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            &message,
                            failure.status,
                            &attempt_finished,
                        )
                        .await?;
                    if !failed {
                        return Err(lease_lost());
                    }
                    emit_log(store, emitter, LogLevel::Error, message).await?;
                    return Ok(());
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
                record_attempt(
                    store,
                    &claim.url_key,
                    &attempt_started,
                    &attempt_finished,
                    "retry",
                    failure.status,
                    Some(summary.clone()),
                    Some(delay),
                    Some(next_attempt_at),
                )
                .await?;
                emit_log(
                    store,
                    emitter,
                    LogLevel::Warn,
                    format!(
                        "Attempt {retries_in_hop}/{MAX_ATTEMPTS} for {current_url} failed ({summary}); retrying in {} ms",
                        delay.as_millis()
                    ),
                )
                .await?;
                // Release the request permit while parked and let other work proceed.
                tokio::time::sleep(delay).await;
            }
            AttemptOutcome::Challenge(signal) => {
                let reason_label = challenge_reason_label(signal.reason);
                record_attempt(
                    store,
                    &claim.url_key,
                    &attempt_started,
                    &attempt_finished,
                    "challenge",
                    Some(signal.status),
                    Some(format!("{reason_label}: {}", signal.evidence)),
                    None,
                    None,
                )
                .await?;
                if spec.browser_fallback_enabled {
                    let message = format!(
                        "Challenge detected for {current_url} ({}): {}; browser verification is not available in this stage",
                        reason_label, signal.evidence
                    );
                    let failed = store
                        .fail_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            &message,
                            Some(signal.status),
                            &attempt_finished,
                        )
                        .await?;
                    if !failed {
                        return Err(lease_lost());
                    }
                    emit_log(store, emitter, LogLevel::Warn, message).await?;
                } else {
                    let skipped = store
                        .skip_url_claim(
                            &claim.url_key,
                            &claim.lease_token,
                            "blocked_challenge",
                            &attempt_finished,
                        )
                        .await?;
                    if !skipped {
                        return Err(lease_lost());
                    }
                    emit_log(
                        store,
                        emitter,
                        LogLevel::Warn,
                        format!(
                            "Challenge detected for {current_url} ({}): {}; browser fallback disabled, URL skipped",
                            reason_label, signal.evidence
                        ),
                    )
                    .await?;
                }
                return Ok(());
            }
            AttemptOutcome::Failure(failure) => {
                let outcome_label = match failure.kind {
                    FetchFailureKind::BodyTooLarge => "body_too_large",
                    FetchFailureKind::InvalidRedirect => "invalid_redirect",
                };
                record_attempt(
                    store,
                    &claim.url_key,
                    &attempt_started,
                    &attempt_finished,
                    outcome_label,
                    None,
                    Some(failure.message.clone()),
                    None,
                    None,
                )
                .await?;
                let failed = store
                    .fail_url_claim(
                        &claim.url_key,
                        &claim.lease_token,
                        &failure.message,
                        None,
                        &attempt_finished,
                    )
                    .await?;
                if !failed {
                    return Err(lease_lost());
                }
                emit_log(store, emitter, LogLevel::Error, failure.message).await?;
                return Ok(());
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn record_attempt(
    store: &Store,
    url_key: &str,
    started_at: &str,
    finished_at: &str,
    outcome: &str,
    http_status: Option<u16>,
    error: Option<String>,
    delay: Option<Duration>,
    next_attempt_at: Option<Timestamp>,
) -> Result<u32, CrawlError> {
    store
        .record_attempt(AttemptRecord {
            url_key: url_key.to_owned(),
            started_at: started_at.to_owned(),
            finished_at: finished_at.to_owned(),
            outcome: outcome.to_owned(),
            http_status,
            error,
            retry_after_ms: delay.map(|value| value.as_millis() as u64),
            next_attempt_at,
        })
        .await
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
