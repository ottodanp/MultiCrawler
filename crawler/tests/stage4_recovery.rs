mod fixture_server;
mod session_gateway;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::browser::session::{BrowserCookie, SessionSnapshot};
use multicrawler_crawler::browser::{BrowserGateway, register_test_browser_gateway};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::store::Store;
use multicrawler_crawler::store::queries::{OriginVerificationState, SessionMetadata};
use multicrawler_crawler::{
    CrawlError, CrawlHandle, CrawlRun, CrawlRunSpec, JsMode, LinkClassification, LinkQuery,
    MatchQuery, Pattern, PatternKind, PatternSet, PauseReason, PendingVerification, RequestGate,
    RunEvent, RunReader, RunSecrets, RunSnapshot, RunState, TestHookAction, VerificationOutcome,
    install_test_hook,
};
use rusqlite::OpenFlags;
use session_gateway::{FakePage, FakeSessionError, SessionGateway};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use uuid::Uuid;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("mc-{prefix}-{}", Uuid::now_v7()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn run_dir(&self, name: &str) -> PathBuf {
        let run_dir = self.path.join(name);
        fs::create_dir_all(&run_dir).expect("create run dir");
        run_dir
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn base_url(fixture: &FixtureServer, host: &str, path: &str) -> String {
    format!("http://{host}:{}{path}", fixture.addr.port())
}

fn spec_for(root_url: &str) -> CrawlRunSpec {
    CrawlRunSpec {
        run_id: Some("01900000-0000-7000-8000-000000000a01".to_owned()),
        site_id: Some("01900000-0000-7000-8000-000000000a02".to_owned()),
        batch_id: Some("01900000-0000-7000-8000-000000000a03".to_owned()),
        root_url: root_url.to_owned(),
        ..CrawlRunSpec::default()
    }
}

async fn start_run(
    run_dir: &Path,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(2048);
    let handle = CrawlRun::start(run_dir, spec, secrets, RequestGate::new(4), events_tx)
        .await
        .expect("start run");
    (handle, events_rx)
}

async fn resume_run(
    run_dir: &Path,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
) -> Result<(CrawlHandle, mpsc::Receiver<RunEvent>), CrawlError> {
    let (events_tx, events_rx) = mpsc::channel(2048);
    let handle = CrawlRun::resume(run_dir, spec, secrets, RequestGate::new(4), events_tx).await?;
    Ok((handle, events_rx))
}

async fn wait_run(handle: &CrawlHandle, timeout: Duration) -> RunSnapshot {
    tokio::time::timeout(timeout, handle.wait())
        .await
        .expect("run wait timed out")
        .expect("run result")
}

fn read_manifest(run_dir: &Path) -> RunManifest {
    serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read run.json"))
        .expect("parse manifest")
}

async fn wait_for_count(fixture: &FixtureServer, path: &str, count: usize, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while fixture.request_count(path) < count && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        fixture.request_count(path) >= count,
        "expected {count} requests to {path}, got {}",
        fixture.request_count(path)
    );
}

async fn wait_for_host_path(
    fixture: &FixtureServer,
    host: &str,
    path: &str,
    count: usize,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let seen = fixture
            .requests_for_host(host)
            .into_iter()
            .filter(|request| request.path == path)
            .count();
        if seen >= count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "expected {count} requests for {host}{path}, saw {seen}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

async fn wait_for_snapshot<F>(handle: &CrawlHandle, timeout: Duration, predicate: F) -> RunSnapshot
where
    F: Fn(&RunSnapshot) -> bool,
{
    let deadline = Instant::now() + timeout;
    loop {
        let snapshot = handle.snapshot().await.expect("snapshot");
        if predicate(&snapshot) {
            return snapshot;
        }
        assert!(Instant::now() < deadline, "snapshot predicate timed out");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

async fn wait_for_required(
    rx: &mut mpsc::Receiver<RunEvent>,
    history: &mut Vec<RunEvent>,
    timeout: Duration,
) -> PendingVerification {
    tokio::time::timeout(timeout, async {
        loop {
            if let Some(pending) = history.iter().rev().find_map(|event| match event {
                RunEvent::VerificationRequired { pending, .. } => Some(pending.clone()),
                _ => None,
            }) {
                return pending;
            }
            if let Some(event) = rx.recv().await {
                history.push(event);
            } else {
                tokio::task::yield_now().await;
            }
        }
    })
    .await
    .expect("timed out waiting for verification_required")
}

async fn wait_for_resolution(
    rx: &mut mpsc::Receiver<RunEvent>,
    history: &mut Vec<RunEvent>,
    outcome: VerificationOutcome,
    timeout: Duration,
) {
    tokio::time::timeout(timeout, async {
        loop {
            if history.iter().any(|event| {
                matches!(
                    event,
                    RunEvent::VerificationResolved {
                        outcome: seen,
                        ..
                    } if *seen == outcome
                )
            }) {
                return;
            }
            if let Some(event) = rx.recv().await {
                history.push(event);
            } else {
                tokio::task::yield_now().await;
            }
        }
    })
    .await
    .expect("timed out waiting for verification_resolved");
}

fn query_i64(run_dir: &Path, sql: &str) -> i64 {
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open run.db read-only");
    connection
        .query_row(sql, [], |row| row.get(0))
        .expect("query scalar")
}

fn max_event_seq(run_dir: &Path) -> u64 {
    query_i64(run_dir, "SELECT COALESCE(MAX(seq), 0) FROM run_events") as u64
}

fn origin_of(url: &str) -> String {
    let parsed = url::Url::parse(url).expect("parse URL");
    format!(
        "{}://{}:{}",
        parsed.scheme(),
        parsed.host_str().unwrap_or_default(),
        parsed.port_or_known_default().unwrap_or(80)
    )
}

fn origin_state(run_dir: &Path, origin: &str) -> Option<OriginVerificationState> {
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open run.db read-only");
    connection
        .query_row(
            "SELECT origin, host, consecutive_attempts, browser_only, blocked_challenge
             FROM origin_verification WHERE origin = ?1",
            [origin],
            |row| {
                Ok(OriginVerificationState {
                    origin: row.get(0)?,
                    host: row.get(1)?,
                    consecutive_attempts: row.get::<_, i64>(2)? as u8,
                    browser_only: row.get::<_, i64>(3)? != 0,
                    blocked_challenge: row.get::<_, i64>(4)? != 0,
                })
            },
        )
        .ok()
}

fn collect_files(root: &Path) -> Vec<PathBuf> {
    fn walk(current: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(root, &mut files);
    files.sort();
    files
}

fn relative_files(root: &Path) -> Vec<String> {
    collect_files(root)
        .into_iter()
        .map(|path| {
            path.strip_prefix(root)
                .expect("strip prefix")
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect()
}

fn temp_files(root: &Path) -> Vec<PathBuf> {
    collect_files(root)
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".tmp-"))
        })
        .collect()
}

fn cookie(name: &str, value: &str, domain: &str) -> BrowserCookie {
    BrowserCookie {
        name: name.to_owned(),
        value: value.to_owned(),
        domain: domain.to_owned(),
        host_only: true,
        path: "/".to_owned(),
        expires_unix: None,
        secure: false,
        http_only: true,
    }
}

fn snapshot(cookies: Vec<BrowserCookie>) -> SessionSnapshot {
    SessionSnapshot {
        cookies,
        user_agent: Some("SessionFixture/1.0".to_owned()),
        client_hints: vec![("sec-ch-ua-mobile".to_owned(), "?0".to_owned())],
    }
}

fn register_gateway(domain: &str, gateway: &Arc<SessionGateway>) {
    let dynamic: Arc<dyn BrowserGateway> = gateway.clone();
    register_test_browser_gateway(domain, dynamic);
}

fn challenge_route() -> RouteSpec {
    RouteSpec::html(
        "<html><head><title>Just a moment...</title></head><body>Checking your browser before accessing the site</body></html>",
    )
    .status(403)
    .header("cf-mitigated", "challenge")
}

#[tokio::test]
async fn pause_quiesces_requeues_exports_paused_and_resume_finishes_without_duplicates() {
    let fixture = FixtureServer::start().await;
    let host = "rec-pause.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body><a href="/slow">slow</a><a href="/fast">fast</a></body></html>"#,
    );
    fixture.set_sequence(
        host,
        "/slow",
        vec![
            RouteSpec::html("<html><body>slow</body></html>").delay_ms(5000),
            RouteSpec::html("<html><body>slow resumed</body></html>"),
        ],
    );
    fixture.set_page(host, "/fast", "<html><body>fast</body></html>");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 2;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-pause");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_count(&fixture, "/slow", 1, Duration::from_secs(5)).await;
    wait_for_snapshot(&handle, Duration::from_secs(5), |snapshot| {
        snapshot.progress.done >= 2
    })
    .await;

    let started = Instant::now();
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "pause should quiesce within the grace window: {:?}",
        started.elapsed()
    );
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    assert_eq!(paused.progress.in_flight, 0);
    assert_eq!(paused.progress.done, 2);
    assert_eq!(paused.progress.queued, 1);
    assert_eq!(paused.pending_verification, None);
    assert_eq!(
        query_i64(
            &run_dir,
            "SELECT COUNT(*) FROM urls WHERE state = 'in_flight'"
        ),
        0
    );
    let (state, lease, next_attempt): (String, Option<String>, Option<String>) = {
        let connection = rusqlite::Connection::open_with_flags(
            run_dir.join("run.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open db");
        connection
            .query_row(
                "SELECT state, lease_token, next_attempt_at FROM urls WHERE canonical_url = ?1",
                [format!("{root}slow")],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("slow row")
    };
    assert_eq!(state, "queued");
    assert_eq!(lease, None);
    assert_eq!(next_attempt, None);
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.state, RunState::Paused);
    assert_eq!(manifest.pause_reason, Some(PauseReason::User));
    assert_eq!(manifest.counts.in_flight, 0);
    assert_eq!(manifest.counts.queued, 1);

    // RunReader and live handle queries answer from the same durable state and
    // opening the reader does not start work or write files.
    let manifest_bytes = fs::read(run_dir.join("run.json")).expect("manifest bytes");
    let files_before = relative_files(&run_dir);
    let requests_before = fixture.requests().len();
    let max_before_resume = max_event_seq(&run_dir);
    let reader = RunReader::open(&run_dir).expect("open reader");
    let reader_snapshot = reader.snapshot().expect("reader snapshot");
    assert_eq!(reader_snapshot, paused);
    assert_eq!(
        reader.config().expect("reader config"),
        handle.config().await.expect("handle config")
    );
    assert_eq!(
        reader.subdomains().expect("reader subdomains"),
        handle.subdomains().await.expect("handle subdomains")
    );
    let link_query = LinkQuery::new(LinkClassification::Internal);
    assert_eq!(
        reader.links(link_query.clone()).expect("reader links"),
        handle.links(link_query).await.expect("handle links")
    );
    let match_query = MatchQuery::default();
    assert_eq!(
        reader.matches(match_query.clone()).expect("reader matches"),
        handle.matches(match_query).await.expect("handle matches")
    );
    assert_eq!(
        reader.files(None).expect("reader files"),
        handle.files(None).await.expect("handle files")
    );
    assert_eq!(
        reader.logs(None, 1000).expect("reader logs"),
        handle.logs(None, 1000).await.expect("handle logs")
    );
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        fixture.requests().len(),
        requests_before,
        "paused resumable state must not make network requests"
    );
    assert_eq!(
        fs::read(run_dir.join("run.json")).expect("manifest bytes after reader"),
        manifest_bytes
    );
    assert_eq!(
        relative_files(&run_dir),
        files_before,
        "RunReader must not create files"
    );

    let (resumed, mut resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume paused run");
    let completed = wait_run(&resumed, Duration::from_secs(10)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 3);
    assert_eq!(completed.progress.in_flight, 0);
    assert_eq!(fixture.request_count("/"), 1);
    assert_eq!(fixture.request_count("/fast"), 1);
    assert_eq!(fixture.request_count("/slow"), 2);
    assert_eq!(read_manifest(&run_dir).state, RunState::Completed);
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot"),
        completed
    );
    let first_resumed = resume_rx.try_recv().expect("resumed event");
    assert!(
        first_resumed.seq() > max_before_resume,
        "first resumed event seq {} must exceed prior max {}",
        first_resumed.seq(),
        max_before_resume
    );
}

#[tokio::test]
async fn pause_while_awaiting_verification_keeps_pending_and_resume_reemits_it() {
    let fixture = FixtureServer::start().await;
    let host = "rec-verify.test";
    let root = base_url(&fixture, host, "/start");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>resumed after pause</body></html>"),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    let temp = TempDir::new("stage4-rec-verify");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(pending.attempt, 1);
    handle.begin_verification().await.expect("begin");
    assert!(gateway.is_open());
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    assert_eq!(paused.pending_verification, Some(pending.clone()));
    assert!(!gateway.is_open());
    assert!(gateway.close_verification_calls() >= 1);
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot")
            .pending_verification,
        Some(pending.clone())
    );
    let max_before_resume = max_event_seq(&run_dir);
    assert_eq!(fixture.request_count("/start"), 1);

    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "session",
        "resumed-pause-cookie",
        host,
    )])));
    let (resumed, mut resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume paused pending run");
    let mut resume_events = Vec::new();
    let reemitted =
        wait_for_required(&mut resume_rx, &mut resume_events, Duration::from_secs(5)).await;
    assert_eq!(reemitted, pending);
    assert!(
        resume_events
            .first()
            .is_some_and(|event| event.seq() > max_before_resume),
        "first resumed event must exceed pre-pause max"
    );
    let awaiting = resumed.snapshot().await.expect("snapshot");
    assert_eq!(awaiting.state, RunState::AwaitingVerification);
    assert_eq!(awaiting.pending_verification, Some(pending.clone()));
    resumed.begin_verification().await.expect("begin resumed");
    tokio::time::timeout(Duration::from_secs(5), resumed.complete_verification())
        .await
        .expect("complete timeout")
        .expect("complete verification");
    wait_for_resolution(
        &mut resume_rx,
        &mut resume_events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let completed = wait_run(&resumed, Duration::from_secs(10)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 1);
    assert_eq!(completed.pending_verification, None);
    assert_eq!(fixture.request_count("/start"), 2);
    let state = origin_state(&run_dir, &origin_of(&root)).expect("origin state");
    assert_eq!(state.consecutive_attempts, 0);
    assert!(!state.browser_only);
    assert!(!state.blocked_challenge);
}

#[tokio::test]
async fn normal_start_emits_running_state_changed_once() {
    let fixture = FixtureServer::start().await;
    let host = "rec-normal-start.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>normal start</body></html>");
    let temp = TempDir::new("stage4-rec-normal-start");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    match events.first().expect("normal start emitted events") {
        RunEvent::RunStateChanged {
            state,
            pause_reason,
            error_summary,
            seq,
            ..
        } => {
            assert_eq!(*state, RunState::Running);
            assert_eq!(*pause_reason, None);
            assert!(error_summary.is_none());
            assert!(*seq > 0);
        }
        other => panic!("first normal-start event must be state_changed Running, got {other:?}"),
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                RunEvent::RunStateChanged {
                    state: RunState::Running,
                    ..
                }
            ))
            .count(),
        1,
        "normal start must emit exactly one Running state change: {events:?}"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                RunEvent::RunStateChanged {
                    state: RunState::Completed,
                    ..
                }
            ))
            .count(),
        1,
        "terminal state change should also occur once"
    );
}

#[tokio::test]
async fn resume_paused_run_sets_running_before_return_and_emits_one_state_event() {
    let fixture = FixtureServer::start().await;
    let host = "rec-imm-running.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body><a href="/slow">slow</a></body></html>"#,
    );
    fixture.set_sequence(
        host,
        "/slow",
        vec![
            RouteSpec::html("<html><body>slow first</body></html>").delay_ms(5000),
            RouteSpec::html("<html><body>slow resumed</body></html>"),
        ],
    );
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    let temp = TempDir::new("stage4-rec-imm-running");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_host_path(&fixture, host, "/slow", 1, Duration::from_secs(5)).await;
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot")
            .state,
        RunState::Paused
    );
    let max_before_resume = max_event_seq(&run_dir);

    let (resumed, mut resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume paused run");
    // Immediate snapshot after resume must observe the resumed state, not the
    // pre-resume Paused row waiting for the spawned supervisor to start.
    let immediate = resumed.snapshot().await.expect("immediate snapshot");
    assert_eq!(immediate.state, RunState::Running);
    assert_eq!(immediate.pause_reason, None);
    assert_eq!(immediate.pending_verification, None);
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader after resume")
            .snapshot()
            .expect("reader snapshot after resume")
            .state,
        RunState::Running
    );

    let first = tokio::time::timeout(Duration::from_secs(2), resume_rx.recv())
        .await
        .expect("first resumed event timed out")
        .expect("resumed event sender closed");
    match &first {
        RunEvent::RunStateChanged {
            state,
            pause_reason,
            error_summary,
            seq,
            ..
        } => {
            assert_eq!(*state, RunState::Running);
            assert_eq!(*pause_reason, None);
            assert!(error_summary.is_none());
            assert!(
                *seq > max_before_resume,
                "first resumed seq {seq} must exceed pre-pause max {max_before_resume}"
            );
        }
        other => {
            panic!("first resumed event must be state_changed Running, got {other:?}")
        }
    }
    let completed = wait_run(&resumed, Duration::from_secs(10)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 2);

    let mut resumed_events = vec![first];
    while let Ok(event) = resume_rx.try_recv() {
        resumed_events.push(event);
    }
    let running_states = resumed_events
        .iter()
        .filter(|event| {
            matches!(
                event,
                RunEvent::RunStateChanged {
                    state: RunState::Running,
                    ..
                }
            )
        })
        .count();
    assert_eq!(
        running_states, 1,
        "resumed run must not emit duplicate Running state_changed events: {resumed_events:?}"
    );
    let mut previous = max_before_resume;
    for event in &resumed_events {
        assert!(
            event.seq() > previous,
            "resumed event seq {} must exceed prior {}: {resumed_events:?}",
            event.seq(),
            previous
        );
        previous = event.seq();
    }
}

#[tokio::test]
async fn resume_paused_verification_sets_awaiting_immediately_before_reemit() {
    let fixture = FixtureServer::start().await;
    let host = "rec-imm-verify.test";
    let root = base_url(&fixture, host, "/start");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>resumed after pause</body></html>"),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    let temp = TempDir::new("stage4-rec-imm-verify");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(pending.attempt, 1);
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pending_verification, Some(pending.clone()));
    let max_before_resume = max_event_seq(&run_dir);

    let (resumed, mut resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume paused pending run");
    let immediate = resumed.snapshot().await.expect("immediate snapshot");
    assert_eq!(immediate.state, RunState::AwaitingVerification);
    assert_eq!(immediate.pause_reason, None);
    assert_eq!(immediate.pending_verification, Some(pending.clone()));
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader after resume")
            .snapshot()
            .expect("reader snapshot after resume"),
        immediate
    );

    let mut resume_events = Vec::new();
    let reemitted =
        wait_for_required(&mut resume_rx, &mut resume_events, Duration::from_secs(5)).await;
    assert_eq!(reemitted, pending);
    let state_pos = resume_events
        .iter()
        .position(|event| {
            matches!(
                event,
                RunEvent::RunStateChanged {
                    state: RunState::AwaitingVerification,
                    ..
                }
            )
        })
        .expect("awaiting state_changed event");
    let required_pos = resume_events
        .iter()
        .position(|event| matches!(event, RunEvent::VerificationRequired { .. }))
        .expect("verification_required event");
    assert_eq!(state_pos, 0, "first resumed event must be state_changed");
    assert!(
        state_pos < required_pos,
        "awaiting state_changed must precede verification_required: {resume_events:?}"
    );
    match &resume_events[state_pos] {
        RunEvent::RunStateChanged {
            pause_reason,
            error_summary,
            seq,
            ..
        } => {
            assert_eq!(*pause_reason, None);
            assert!(error_summary.is_none());
            assert!(
                *seq > max_before_resume,
                "resumed awaiting seq {seq} must exceed pre-pause max {max_before_resume}"
            );
        }
        other => panic!("unexpected state event: {other:?}"),
    }
    assert_eq!(
        resume_events
            .iter()
            .filter(|event| matches!(
                event,
                RunEvent::RunStateChanged {
                    state: RunState::AwaitingVerification,
                    ..
                }
            ))
            .count(),
        1,
        "pending resume must not emit duplicate AwaitingVerification state events"
    );

    resumed
        .skip_verification()
        .await
        .expect("skip resumed verification");
    let completed = wait_run(&resumed, Duration::from_secs(5)).await;
    assert_eq!(completed.state, RunState::CompletedWithErrors);
    assert_eq!(completed.pending_verification, None);
    while let Ok(event) = resume_rx.try_recv() {
        resume_events.push(event);
    }
    assert_eq!(
        resume_events
            .iter()
            .filter(|event| matches!(
                event,
                RunEvent::RunStateChanged {
                    state: RunState::AwaitingVerification,
                    ..
                }
            ))
            .count(),
        1,
        "no duplicate awaiting state_changed events over resumed lifetime"
    );
    let mut previous = max_before_resume;
    for event in &resume_events {
        assert!(
            event.seq() > previous,
            "resumed event seq {} must exceed prior {}: {resume_events:?}",
            event.seq(),
            previous
        );
        previous = event.seq();
    }
}

#[tokio::test]
async fn cancel_stops_active_and_paused_runs_finalizes_cancelled_and_rejects_resume() {
    let fixture = FixtureServer::start().await;
    let host = "rec-cancel.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body><a href="/fast">fast</a><a href="/slow">slow</a></body></html>"#,
    );
    fixture.set_page(host, "/fast", "<html><body>fast</body></html>");
    fixture.set_route(
        host,
        "/slow",
        RouteSpec::html("<html><body>slow</body></html>").delay_ms(5000),
    );
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 2;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-cancel");
    let run_dir = temp.run_dir("active");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_count(&fixture, "/slow", 1, Duration::from_secs(5)).await;
    wait_for_snapshot(&handle, Duration::from_secs(5), |snapshot| {
        snapshot.progress.done >= 2
    })
    .await;
    let started = Instant::now();
    let cancelled = tokio::time::timeout(Duration::from_secs(2), handle.cancel())
        .await
        .expect("cancel timeout")
        .expect("cancel result");
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "cancel should stop promptly: {:?}",
        started.elapsed()
    );
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert_eq!(cancelled.pending_verification, None);
    assert_eq!(cancelled.progress.in_flight, 0);
    assert_eq!(
        query_i64(
            &run_dir,
            "SELECT COUNT(*) FROM urls WHERE state = 'in_flight'"
        ),
        0
    );
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.state, RunState::Cancelled);
    assert!(manifest.counts.done >= 2);
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot")
            .state,
        RunState::Cancelled
    );
    assert!(matches!(
        handle.cancel().await,
        Err(CrawlError::InvalidStateTransition { .. })
    ));
    let resume_error = resume_run(&run_dir, spec.clone(), RunSecrets::default())
        .await
        .expect_err("cancelled run cannot resume");
    assert!(matches!(
        resume_error,
        CrawlError::InvalidStateTransition {
            state: RunState::Cancelled,
            ..
        }
    ));

    // Cancelling a run paused through the same handle also finalizes it.
    let host2 = "rec-cancel-paused.test";
    let root2 = base_url(&fixture, host2, "/");
    fixture.set_page(
        host2,
        "/",
        r#"<html><body><a href="/slow">slow</a></body></html>"#,
    );
    fixture.set_route(
        host2,
        "/slow",
        RouteSpec::html("<html><body>slow</body></html>").delay_ms(5000),
    );
    let mut spec2 = spec_for(&root2);
    spec2.per_site_concurrency = 1;
    spec2.js_mode = JsMode::Never;
    let run_dir2 = temp.run_dir("paused");
    let (handle2, _rx2) = start_run(&run_dir2, spec2.clone(), RunSecrets::default()).await;
    let deadline2 = Instant::now() + Duration::from_secs(5);
    while !fixture
        .requests_for_host(host2)
        .iter()
        .any(|request| request.path == "/slow")
        && Instant::now() < deadline2
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        fixture
            .requests_for_host(host2)
            .iter()
            .any(|request| request.path == "/slow")
    );
    let paused = tokio::time::timeout(Duration::from_secs(5), handle2.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    let cancelled2 = tokio::time::timeout(Duration::from_secs(5), handle2.cancel())
        .await
        .expect("paused cancel timeout")
        .expect("paused cancel result");
    assert_eq!(cancelled2.state, RunState::Cancelled);
    assert_eq!(read_manifest(&run_dir2).state, RunState::Cancelled);
    let resume_error2 = resume_run(&run_dir2, spec2, RunSecrets::default())
        .await
        .expect_err("cancelled paused run cannot resume");
    assert!(matches!(
        resume_error2,
        CrawlError::InvalidStateTransition {
            state: RunState::Cancelled,
            ..
        }
    ));
}

#[tokio::test]
async fn crash_at_claim_recovers_orphaned_in_flight_without_refetching_committed_pages() {
    let fixture = FixtureServer::start().await;
    let host = "rec-claim.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body><a href="/a">a</a><a href="/b">b</a></body></html>"#,
    );
    fixture.set_page(host, "/a", "<html><body>a</body></html>");
    fixture.set_page(host, "/b", "<html><body>b</body></html>");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-claim");
    let run_dir = temp.run_dir("run");
    let target = run_dir.display().to_string();
    let claims = Arc::new(AtomicUsize::new(0));
    let crashed = Arc::new(AtomicBool::new(false));
    let hook_claims = Arc::clone(&claims);
    let hook_crashed = Arc::clone(&crashed);
    let hook_target = target.clone();
    let guard = install_test_hook(Arc::new(move |point, context| {
        if point == "claim" && context == hook_target {
            let seen = hook_claims.fetch_add(1, Ordering::SeqCst);
            if seen == 1 {
                hook_crashed.store(true, Ordering::SeqCst);
                return TestHookAction::Crash;
            }
        }
        TestHookAction::Continue
    }));
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !crashed.load(Ordering::SeqCst) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        crashed.load(Ordering::SeqCst),
        "claim crash hook did not fire"
    );
    drop(guard);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        query_i64(&run_dir, "SELECT COUNT(*) FROM urls WHERE state = 'done'"),
        1,
        "root should have committed before the crash"
    );
    assert_eq!(
        query_i64(
            &run_dir,
            "SELECT COUNT(*) FROM urls WHERE state = 'in_flight'"
        ),
        1,
        "crashed claim leaves an orphaned in-flight row"
    );
    assert_eq!(fixture.request_count("/"), 1);
    assert_eq!(fixture.request_count("/a"), 0);
    drop(handle);

    let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume crashed run");
    let completed = wait_run(&resumed, Duration::from_secs(10)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 3);
    assert_eq!(
        query_i64(
            &run_dir,
            "SELECT COUNT(*) FROM urls WHERE state = 'in_flight'"
        ),
        0
    );
    assert_eq!(fixture.request_count("/"), 1);
    assert_eq!(fixture.request_count("/a"), 1);
    assert_eq!(fixture.request_count("/b"), 1);
}

#[tokio::test]
async fn crash_at_artifact_write_and_commit_cleans_tmp_and_pending_final_files() {
    let fixture = FixtureServer::start().await;
    let host = "rec-artifact.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>artifact crash</body></html>");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    spec.save_raw_responses = true;
    let temp = TempDir::new("stage4-rec-artifact");
    let run_dir = temp.run_dir("artifact");
    let target = run_dir.display().to_string();
    let crashed = Arc::new(AtomicBool::new(false));
    let hook_crashed = Arc::clone(&crashed);
    let hook_target = target.clone();
    let guard = install_test_hook(Arc::new(move |point, context| {
        if point == "artifact_write" && context == hook_target {
            hook_crashed.store(true, Ordering::SeqCst);
            return TestHookAction::Crash;
        }
        TestHookAction::Continue
    }));
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !crashed.load(Ordering::SeqCst) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(crashed.load(Ordering::SeqCst));
    drop(guard);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !temp_files(&run_dir.join("saved")).is_empty(),
        "aborted artifact write leaves a temp file to recover"
    );
    drop(handle);
    let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume artifact crash");
    let completed = wait_run(&resumed, Duration::from_secs(10)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 1);
    assert_eq!(fixture.request_count("/"), 2);
    assert!(
        temp_files(&run_dir).is_empty(),
        "recovery must clean all .tmp-* files"
    );
    let saved = resumed.files(Some("saved")).await.expect("saved files");
    assert_eq!(saved.total_files, 1);
    assert_eq!(read_manifest(&run_dir).counts.saved_files, 1);

    let host2 = "rec-commit.test";
    let root2 = base_url(&fixture, host2, "/");
    fixture.set_page(host2, "/", "<html><body>commit crash</body></html>");
    let mut spec2 = spec_for(&root2);
    spec2.run_id = Some("01900000-0000-7000-8000-000000000a11".to_owned());
    spec2.per_site_concurrency = 1;
    spec2.js_mode = JsMode::Never;
    spec2.save_raw_responses = true;
    let run_dir2 = temp.run_dir("commit");
    let target2 = run_dir2.display().to_string();
    let crashed2 = Arc::new(AtomicBool::new(false));
    let hook_crashed2 = Arc::clone(&crashed2);
    let guard2 = install_test_hook(Arc::new(move |point, context| {
        if point == "commit" && context == target2 {
            hook_crashed2.store(true, Ordering::SeqCst);
            return TestHookAction::Crash;
        }
        TestHookAction::Continue
    }));
    let (handle2, _rx2) = start_run(&run_dir2, spec2.clone(), RunSecrets::default()).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !crashed2.load(Ordering::SeqCst) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(crashed2.load(Ordering::SeqCst));
    drop(guard2);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let final_files: Vec<PathBuf> = collect_files(&run_dir2.join("saved"));
    assert!(
        !final_files.is_empty(),
        "staged final artifact must exist before recovery"
    );
    fs::write(run_dir2.join("saved/.tmp-manual-junk"), b"junk").expect("write junk temp");
    fs::write(run_dir2.join("links/.tmp-manual-junk"), b"junk").expect("write junk temp");
    assert_eq!(
        query_i64(
            &run_dir2,
            "SELECT COUNT(*) FROM artifacts WHERE state = 'pending'"
        ),
        1
    );
    drop(handle2);
    let (resumed2, _resume_rx2) = resume_run(&run_dir2, spec2, RunSecrets::default())
        .await
        .expect("resume commit crash");
    let completed2 = wait_run(&resumed2, Duration::from_secs(10)).await;
    assert_eq!(completed2.state, RunState::Completed);
    assert_eq!(completed2.progress.done, 1);
    let root2_requests: Vec<_> = fixture
        .requests_for_host(host2)
        .into_iter()
        .filter(|request| request.path == "/")
        .collect();
    assert_eq!(
        root2_requests.len(),
        2,
        "crashing before commit causes exactly one recovery refetch for the root host"
    );
    assert!(temp_files(&run_dir2).is_empty());
    assert_eq!(
        query_i64(
            &run_dir2,
            "SELECT COUNT(*) FROM artifacts WHERE state = 'pending'"
        ),
        0
    );
    let saved2 = resumed2.files(Some("saved")).await.expect("saved files");
    assert_eq!(saved2.total_files, 1);
    assert_eq!(
        collect_files(&run_dir2.join("saved"))
            .into_iter()
            .filter(|path| !path.is_dir())
            .count(),
        1
    );
}

#[tokio::test]
async fn storage_failures_pause_with_storage_error_and_resume_retries_failed_step() {
    let fixture = FixtureServer::start().await;
    let host = "rec-storage.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>storage artifact</body></html>");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    spec.save_raw_responses = true;
    let temp = TempDir::new("stage4-rec-storage");
    let run_dir = temp.run_dir("artifact-fail");
    let target = run_dir.display().to_string();
    let failed = Arc::new(AtomicBool::new(false));
    let hook_failed = Arc::clone(&failed);
    let guard = install_test_hook(Arc::new(move |point, context| {
        if point == "artifact_write"
            && context == target
            && !hook_failed.swap(true, Ordering::SeqCst)
        {
            return TestHookAction::FailStorage("disk full".to_owned());
        }
        TestHookAction::Continue
    }));
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let error = tokio::time::timeout(Duration::from_secs(5), handle.wait())
        .await
        .expect("wait timeout")
        .expect_err("artifact storage failure surfaces from wait");
    assert!(matches!(error, CrawlError::Storage { .. }));
    assert!(failed.load(Ordering::SeqCst));
    let paused = handle.snapshot().await.expect("paused snapshot");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::StorageError));
    assert!(paused.error_summary.is_some());
    assert_eq!(paused.progress.in_flight, 0);
    let paused_manifest = read_manifest(&run_dir);
    assert_eq!(paused_manifest.state, RunState::Paused);
    assert_eq!(
        paused_manifest.pause_reason,
        Some(PauseReason::StorageError)
    );
    assert_eq!(
        query_i64(&run_dir, "SELECT COUNT(*) FROM urls WHERE state = 'queued'"),
        1
    );
    drop(guard);
    let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume artifact storage failure");
    let completed = wait_run(&resumed, Duration::from_secs(10)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.pause_reason, None);
    assert_eq!(fixture.request_count("/"), 2);
    assert_eq!(
        resumed
            .files(Some("saved"))
            .await
            .expect("files")
            .total_files,
        1
    );
    assert_eq!(read_manifest(&run_dir).state, RunState::Completed);

    let host2 = "rec-exportfail.test";
    let root2 = base_url(&fixture, host2, "/");
    fixture.set_page(host2, "/", "<html><body>export failure</body></html>");
    let mut spec2 = spec_for(&root2);
    spec2.run_id = Some("01900000-0000-7000-8000-000000000a21".to_owned());
    spec2.per_site_concurrency = 1;
    spec2.js_mode = JsMode::Never;
    let run_dir2 = temp.run_dir("export-fail");
    let target2 = run_dir2.display().to_string();
    let failed2 = Arc::new(AtomicBool::new(false));
    let hook_failed2 = Arc::clone(&failed2);
    let guard2 = install_test_hook(Arc::new(move |point, context| {
        if point == "export" && context == target2 && !hook_failed2.swap(true, Ordering::SeqCst) {
            return TestHookAction::FailStorage("export disk full".to_owned());
        }
        TestHookAction::Continue
    }));
    let (handle2, _rx2) = start_run(&run_dir2, spec2.clone(), RunSecrets::default()).await;
    let error2 = tokio::time::timeout(Duration::from_secs(5), handle2.wait())
        .await
        .expect("wait timeout")
        .expect_err("export failure surfaces from wait");
    assert!(matches!(error2, CrawlError::Storage { .. }));
    assert!(failed2.load(Ordering::SeqCst));
    let paused2 = handle2.snapshot().await.expect("paused snapshot");
    assert_eq!(paused2.state, RunState::Paused);
    assert_eq!(paused2.pause_reason, Some(PauseReason::StorageError));
    assert!(
        paused2
            .error_summary
            .as_deref()
            .is_some_and(|summary| summary.contains("finalization failed"))
    );
    assert_ne!(paused2.state, RunState::Completed);
    assert!(!run_dir2.join("run.json").exists());
    drop(guard2);
    let (resumed2, _resume_rx2) = resume_run(&run_dir2, spec2, RunSecrets::default())
        .await
        .expect("resume export storage failure");
    let completed2 = wait_run(&resumed2, Duration::from_secs(10)).await;
    assert_eq!(completed2.state, RunState::Completed);
    assert_eq!(completed2.progress.done, 1);
    assert_eq!(
        fixture
            .requests_for_host(host2)
            .into_iter()
            .filter(|request| request.path == "/")
            .count(),
        1,
        "committed page must not be refetched"
    );
    assert_eq!(read_manifest(&run_dir2).state, RunState::Completed);
}

#[tokio::test]
async fn terminal_export_crash_recovers_manifest_and_still_rejects_resume() {
    let fixture = FixtureServer::start().await;
    let host = "rec-terminal.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>terminal crash</body></html>");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-terminal");
    let run_dir = temp.run_dir("run");
    let target = run_dir.display().to_string();
    let crashed = Arc::new(AtomicBool::new(false));
    let hook_crashed = Arc::clone(&crashed);
    let guard = install_test_hook(Arc::new(move |point, context| {
        if point == "export" && context == target && !hook_crashed.swap(true, Ordering::SeqCst) {
            return TestHookAction::Crash;
        }
        TestHookAction::Continue
    }));
    let (_handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !crashed.load(Ordering::SeqCst) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(crashed.load(Ordering::SeqCst));
    drop(guard);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("snapshot")
            .state,
        RunState::Completed,
        "terminal state was committed before the export crash"
    );
    assert!(
        !run_dir.join("run.json").exists(),
        "export crash must leave the manifest missing"
    );
    let resume_error = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect_err("terminal run still rejects resume");
    assert!(matches!(
        resume_error,
        CrawlError::InvalidStateTransition {
            state: RunState::Completed,
            ..
        }
    ));
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.state, RunState::Completed);
    assert!(manifest.export_generation >= 1);
    assert!(!manifest.outputs.is_empty());
}

#[tokio::test]
async fn fresh_store_resume_initializes_missing_run_db_and_rejects_terminal_resume() {
    let fixture = FixtureServer::start().await;
    let host = "rec-fresh.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>fresh store</body></html>");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-fresh");
    let run_dir = temp.run_dir("fresh");
    assert!(!run_dir.join("run.db").exists());
    assert!(matches!(
        RunReader::open(&run_dir),
        Err(CrawlError::NotFound { .. })
    ));
    let (handle, _rx) = resume_run(&run_dir, spec.clone(), RunSecrets::default())
        .await
        .expect("fresh-store resume initializes");
    let completed = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 1);
    assert_eq!(fixture.request_count("/"), 1);
    assert!(run_dir.join("run.db").is_file());
    assert_eq!(read_manifest(&run_dir).state, RunState::Completed);
    let error = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect_err("completed run cannot resume");
    assert!(matches!(
        error,
        CrawlError::InvalidStateTransition {
            state: RunState::Completed,
            ..
        }
    ));
}

#[tokio::test]
async fn session_state_restores_from_profile_on_resume_without_secret_leaks() {
    let fixture = FixtureServer::start().await;
    let host = "rec-session.test";
    let root = base_url(&fixture, host, "/start");
    let slow = base_url(&fixture, host, "/slow");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html(&format!(
                r#"<html><body>resumed root<a href="{slow}">slow</a></body></html>"#
            )),
        ],
    );
    fixture.set_sequence(
        host,
        "/slow",
        vec![
            RouteSpec::html("<html><body>slow first</body></html>").delay_ms(5000),
            RouteSpec::html("<html><body>slow after resume</body></html>"),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "session",
        "initial-canary-value",
        host,
    )])));
    gateway.push_profile_harvest(Ok(snapshot(vec![cookie(
        "session",
        "refreshed-canary-value",
        host,
    )])));
    register_gateway(host, &gateway);
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Auto;
    let temp = TempDir::new("stage4-rec-session");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    tokio::time::timeout(Duration::from_secs(5), handle.complete_verification())
        .await
        .expect("complete timeout")
        .expect("complete verification");
    wait_for_count(&fixture, "/slow", 1, Duration::from_secs(5)).await;
    wait_for_snapshot(&handle, Duration::from_secs(5), |snapshot| {
        snapshot.progress.done >= 1
    })
    .await;
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    let paused_meta = Store::open_in_run_dir(&run_dir)
        .expect("store")
        .session_metadata()
        .expect("session metadata");
    assert!(paused_meta.harvested_at.is_some());
    assert_eq!(
        paused_meta.user_agent.as_deref(),
        Some("SessionFixture/1.0")
    );
    assert_eq!(fixture.request_count("/slow"), 1);

    let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume session run");
    let completed = wait_run(&resumed, Duration::from_secs(10)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 2);
    assert!(gateway.profile_harvest_calls() >= 1);
    let slow_requests = fixture.requests_for_host(host);
    let resumed_slow: Vec<_> = slow_requests
        .iter()
        .filter(|request| request.path == "/slow")
        .collect();
    assert_eq!(resumed_slow.len(), 2);
    let resumed_cookie = resumed_slow[1].cookie.as_deref().unwrap_or_default();
    assert!(
        resumed_cookie.contains("refreshed-canary-value"),
        "resumed request must use re-harvested profile cookie: {resumed_cookie}"
    );
    assert_eq!(
        resumed_slow[1].user_agent.as_deref(),
        Some("SessionFixture/1.0")
    );
    let logs = resumed.logs(None, 1000).await.expect("logs");
    let log_text = logs
        .items
        .iter()
        .map(|entry| entry.message.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!log_text.contains("initial-canary-value"));
    assert!(!log_text.contains("refreshed-canary-value"));
    let manifest_text = fs::read_to_string(run_dir.join("run.json")).expect("manifest text");
    assert!(!manifest_text.contains("initial-canary-value"));
    assert!(!manifest_text.contains("refreshed-canary-value"));
    let run_log_text = fs::read_to_string(run_dir.join("logs/run.log")).expect("run log text");
    assert!(!run_log_text.contains("initial-canary-value"));
    assert!(!run_log_text.contains("refreshed-canary-value"));
}

#[tokio::test]
async fn resume_preserves_browser_only_origin_state() {
    let fixture = FixtureServer::start().await;
    let host = "rec-origin.test";
    let root = base_url(&fixture, host, "/start");
    fixture.set_route(
        host,
        "/start",
        RouteSpec::html("<html><body>slow initial</body></html>").delay_ms(5000),
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom("<html><body>browser only rendered</body></html>"),
    );
    register_gateway(host, &gateway);
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-origin");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_count(&fixture, "/start", 1, Duration::from_secs(5)).await;
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    let origin = origin_of(&root);
    {
        let store = Store::open_in_run_dir(&run_dir).expect("store");
        store
            .set_origin_verification(
                OriginVerificationState {
                    origin: origin.clone(),
                    host: host.to_owned(),
                    consecutive_attempts: 2,
                    browser_only: true,
                    blocked_challenge: false,
                },
                "2026-12-16T00:00:02.000Z",
            )
            .await
            .expect("persist origin state");
    }
    let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume origin run");
    let completed = wait_run(&resumed, Duration::from_secs(10)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 1);
    assert_eq!(fixture.request_count("/start"), 1);
    assert!(
        gateway.render_calls().iter().any(|url| url == &root),
        "browser_only origin should use gateway after resume"
    );
    let state = origin_state(&run_dir, &origin).expect("origin state");
    assert!(state.browser_only);
    assert_eq!(state.consecutive_attempts, 2);
    assert!(!state.blocked_challenge);
}

#[tokio::test]
async fn pause_with_reason_app_close_updates_snapshot_manifest_events_and_errors_on_invalid_states()
{
    let fixture = FixtureServer::start().await;
    let host = "rec-appclose.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_route(
        host,
        "/",
        RouteSpec::html("<html><body>slow</body></html>").delay_ms(5000),
    );
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-appclose");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_host_path(&fixture, host, "/", 1, Duration::from_secs(5)).await;
    let error = handle
        .pause_with_reason(PauseReason::StorageError)
        .await
        .expect_err("public pause_with_reason rejects internal storage_error reason");
    assert!(matches!(
        error,
        CrawlError::InvalidConfig { ref field, .. } if field == "pause_reason"
    ));
    assert_eq!(
        handle.snapshot().await.expect("still running").state,
        RunState::Running
    );
    let paused = tokio::time::timeout(
        Duration::from_secs(5),
        handle.pause_with_reason(PauseReason::AppClose),
    )
    .await
    .expect("pause timeout")
    .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::AppClose));
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.state, RunState::Paused);
    assert_eq!(manifest.pause_reason, Some(PauseReason::AppClose));
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert!(events.iter().any(|event| matches!(
        event,
        RunEvent::RunStateChanged {
            state: RunState::Paused,
            pause_reason: Some(PauseReason::AppClose),
            ..
        }
    )));
    assert_eq!(
        handle.wait().await.expect("wait paused").pause_reason,
        Some(PauseReason::AppClose),
        "paused handle wait returns paused snapshot for monitors"
    );
    for error in [
        handle.pause().await.expect_err("pause paused rejected"),
        handle
            .pause_with_reason(PauseReason::User)
            .await
            .expect_err("pause_with_reason paused rejected"),
    ] {
        assert!(matches!(
            error,
            CrawlError::InvalidStateTransition {
                state: RunState::Paused,
                ..
            }
        ));
    }
    let error = handle
        .pause_with_reason(PauseReason::StorageError)
        .await
        .expect_err("storage_error pause reason stays rejected even when paused");
    assert!(matches!(
        error,
        CrawlError::InvalidConfig { ref field, .. } if field == "pause_reason"
    ));
    fixture.set_page(host, "/", "<html><body>resumed</body></html>");
    let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume app_close run");
    let completed = wait_run(&resumed, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.pause_reason, None);
    assert_eq!(read_manifest(&run_dir).pause_reason, None);
    let error = resumed
        .pause_with_reason(PauseReason::AppClose)
        .await
        .expect_err("pause terminal rejected");
    assert!(matches!(
        error,
        CrawlError::InvalidStateTransition {
            state: RunState::Completed,
            ..
        }
    ));

    let host2 = "rec-appclose-await.test";
    let root2 = base_url(&fixture, host2, "/start");
    fixture.set_route(host2, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host2, &gateway);
    let mut spec2 = spec_for(&root2);
    spec2.per_site_concurrency = 1;
    let run_dir2 = temp.run_dir("awaiting");
    let (handle2, mut rx2) = start_run(&run_dir2, spec2, RunSecrets::default()).await;
    let mut events2 = Vec::new();
    let pending = wait_for_required(&mut rx2, &mut events2, Duration::from_secs(5)).await;
    handle2.begin_verification().await.expect("begin");
    assert!(gateway.is_open());
    let paused2 = tokio::time::timeout(
        Duration::from_secs(5),
        handle2.pause_with_reason(PauseReason::AppClose),
    )
    .await
    .expect("pause awaiting timeout")
    .expect("pause awaiting result");
    assert_eq!(paused2.state, RunState::Paused);
    assert_eq!(paused2.pause_reason, Some(PauseReason::AppClose));
    assert_eq!(paused2.pending_verification, Some(pending));
    assert!(!gateway.is_open());
    assert!(gateway.close_verification_calls() >= 1);
    let manifest2 = read_manifest(&run_dir2);
    assert_eq!(manifest2.state, RunState::Paused);
    assert_eq!(manifest2.pause_reason, Some(PauseReason::AppClose));
}

#[tokio::test]
async fn exclude_pending_host_on_paused_and_interrupted_runs_returns_promptly() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage4-rec-exclude-inactive");
    for (domain, interrupted) in [("rec-excl-paused.test", false), ("rec-excl-int.test", true)] {
        let blocked_host = format!("blocked.{domain}");
        let root = base_url(&fixture, domain, "/");
        let blocked_url = base_url(&fixture, &blocked_host, "/challenge");
        fixture.set_page(
            domain,
            "/",
            &format!(r#"<html><body><a href="{blocked_url}">blocked</a></body></html>"#),
        );
        fixture.set_route(&blocked_host, "/challenge", challenge_route());
        let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
        register_gateway(domain, &gateway);
        let mut spec = spec_for(&root);
        spec.per_site_concurrency = 1;
        let run_dir = temp.run_dir(if interrupted { "interrupted" } else { "paused" });
        let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
        let mut events = Vec::new();
        let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
        assert_eq!(pending.host, blocked_host);
        let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
            .await
            .expect("pause timeout")
            .expect("pause result");
        assert_eq!(paused.state, RunState::Paused);
        if interrupted {
            Store::open_in_run_dir(&run_dir)
                .expect("store")
                .set_state(
                    RunState::Interrupted,
                    None,
                    None,
                    "2026-12-16T00:00:02.000Z",
                )
                .await
                .expect("mark interrupted");
        }
        let started = Instant::now();
        let record = tokio::time::timeout(
            Duration::from_secs(2),
            handle.exclude_subdomain(&blocked_host),
        )
        .await
        .expect("exclude on inactive run must not wait for supervisor ack")
        .expect("exclude result");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "inactive exclusion must return promptly: {:?}",
            started.elapsed()
        );
        assert_eq!(record.host, blocked_host);
        let reader = RunReader::open(&run_dir).expect("reader");
        assert_eq!(
            reader.snapshot().expect("snapshot").pending_verification,
            None
        );
        let manifest = read_manifest(&run_dir);
        assert_eq!(
            manifest.state,
            if interrupted {
                RunState::Interrupted
            } else {
                RunState::Paused
            }
        );
        assert!(manifest.counts.links_excluded >= 1);
        let mut all_events = events;
        while let Ok(event) = rx.try_recv() {
            all_events.push(event);
        }
        assert!(all_events.iter().any(|event| matches!(
            event,
            RunEvent::RunDataChanged { kinds, .. } if kinds.contains(&multicrawler_crawler::DataKind::Links)
        )));
    }
}

#[tokio::test]
async fn resume_restores_profile_cookie_for_js_never_and_retries_failed_restore() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage4-rec-restore");
    let host = "rec-never.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_route(
        host,
        "/",
        RouteSpec::html("<html><body>slow</body></html>").delay_ms(5000),
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let run_dir = temp.run_dir("never");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_host_path(&fixture, host, "/", 1, Duration::from_secs(5)).await;
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    {
        let store = Store::open_in_run_dir(&run_dir).expect("store");
        store
            .set_session_metadata(SessionMetadata {
                harvested_at: Some("2026-12-16T00:00:02.000Z".to_owned()),
                user_agent: Some("PersistedUA/1.0".to_owned()),
            })
            .await
            .expect("set session metadata");
    }
    fixture.set_page(host, "/", "<html><body>never restored</body></html>");
    gateway.push_profile_harvest(Ok(snapshot(vec![cookie(
        "session",
        "never-restored-cookie",
        host,
    )])));
    let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume js never");
    let completed = wait_run(&resumed, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 1);
    assert!(
        gateway.profile_harvest_calls() >= 1,
        "js_mode=never resume must still attempt the profile harvest"
    );
    let requests: Vec<_> = fixture
        .requests_for_host(host)
        .into_iter()
        .filter(|request| request.path == "/")
        .collect();
    assert_eq!(requests.len(), 2);
    let cookie_header = requests[1].cookie.as_deref().unwrap_or_default();
    assert!(
        cookie_header.contains("never-restored-cookie"),
        "resumed js_mode=never request must use restored cookie: {cookie_header}"
    );
    assert_eq!(
        requests[1].user_agent.as_deref(),
        Some("SessionFixture/1.0")
    );
    let logs = resumed
        .logs(None, 1000)
        .await
        .expect("logs")
        .items
        .into_iter()
        .map(|entry| entry.message)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!logs.contains("never-restored-cookie"));

    let host2 = "rec-retryrestore.test";
    let root2 = base_url(&fixture, host2, "/");
    fixture.set_route(
        host2,
        "/",
        RouteSpec::html("<html><body>slow</body></html>").delay_ms(5000),
    );
    let gateway2 = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host2, &gateway2);
    let mut spec2 = spec_for(&root2);
    spec2.run_id = Some("01900000-0000-7000-8000-000000000b11".to_owned());
    spec2.per_site_concurrency = 1;
    spec2.js_mode = JsMode::Never;
    let run_dir2 = temp.run_dir("retry-restore");
    let (handle2, _rx2) = start_run(&run_dir2, spec2.clone(), RunSecrets::default()).await;
    wait_for_host_path(&fixture, host2, "/", 1, Duration::from_secs(5)).await;
    let paused2 = tokio::time::timeout(Duration::from_secs(5), handle2.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused2.state, RunState::Paused);
    {
        let store = Store::open_in_run_dir(&run_dir2).expect("store");
        store
            .set_session_metadata(SessionMetadata {
                harvested_at: Some("2026-12-16T00:00:02.000Z".to_owned()),
                user_agent: Some("FallbackUA/1.0".to_owned()),
            })
            .await
            .expect("metadata");
    }
    fixture.set_page(host2, "/", "<html><body>retried harvest</body></html>");
    gateway2.push_profile_harvest(Err(FakeSessionError::Failed));
    gateway2.push_profile_harvest(Ok(snapshot(vec![cookie(
        "session",
        "retried-restore-cookie",
        host2,
    )])));
    let (resumed2, _resume_rx2) = resume_run(&run_dir2, spec2, RunSecrets::default())
        .await
        .expect("resume failed-restore run");
    let completed2 = wait_run(&resumed2, Duration::from_secs(8)).await;
    assert_eq!(completed2.state, RunState::Completed);
    assert!(
        gateway2.profile_harvest_calls() >= 2,
        "failed restore must be retried before the next request"
    );
    let requests2: Vec<_> = fixture
        .requests_for_host(host2)
        .into_iter()
        .filter(|request| request.path == "/")
        .collect();
    assert_eq!(requests2.len(), 2);
    let cookie2 = requests2[1].cookie.as_deref().unwrap_or_default();
    assert!(
        cookie2.contains("retried-restore-cookie"),
        "next request after failed restore must use retried harvest: {cookie2}"
    );
}

#[tokio::test]
async fn terminal_resume_repairs_truncated_and_missing_outputs() {
    let fixture = FixtureServer::start().await;
    let host = "rec-staleout.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>outputs</body></html>");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-staleout");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let completed = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::Completed);
    let initial = read_manifest(&run_dir);
    fs::write(run_dir.join("links/internal.csv"), b"corrupt").expect("corrupt csv");
    let error = resume_run(&run_dir, spec.clone(), RunSecrets::default())
        .await
        .expect_err("terminal resume still rejects");
    assert!(matches!(
        error,
        CrawlError::InvalidStateTransition {
            state: RunState::Completed,
            ..
        }
    ));
    let repaired = read_manifest(&run_dir);
    assert!(repaired.export_generation > initial.export_generation);
    let internal = repaired
        .outputs
        .iter()
        .find(|output| output.path == "links/internal.csv")
        .expect("internal output");
    let bytes = fs::read(run_dir.join("links/internal.csv")).expect("repaired csv");
    assert_eq!(bytes.len() as u64, internal.size_bytes);
    assert_eq!(sha256_hex(&bytes), internal.sha256);

    fs::remove_file(run_dir.join("flags/matches.jsonl")).expect("remove jsonl");
    let error = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect_err("terminal resume still rejects after missing output");
    assert!(matches!(
        error,
        CrawlError::InvalidStateTransition {
            state: RunState::Completed,
            ..
        }
    ));
    let repaired_jsonl = fs::read(run_dir.join("flags/matches.jsonl")).expect("repaired jsonl");
    let manifest_after = read_manifest(&run_dir);
    let jsonl_output = manifest_after
        .outputs
        .iter()
        .find(|output| output.path == "flags/matches.jsonl")
        .expect("jsonl output");
    assert_eq!(sha256_hex(&repaired_jsonl), jsonl_output.sha256);
}

#[tokio::test]
async fn pause_cleanup_retains_pending_artifact_row_when_removal_fails() {
    let fixture = FixtureServer::start().await;
    let host = "rec-cleanup.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_route(
        host,
        "/",
        RouteSpec::html("<html><body>slow</body></html>").delay_ms(5000),
    );
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-cleanup");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_host_path(&fixture, host, "/", 1, Duration::from_secs(5)).await;
    let url_key = {
        let connection = rusqlite::Connection::open_with_flags(
            run_dir.join("run.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open db");
        connection
            .query_row(
                "SELECT url_key FROM urls WHERE canonical_url = ?1",
                [&root],
                |row| row.get::<_, String>(0),
            )
            .expect("url key")
    };
    fs::create_dir_all(run_dir.join("saved")).expect("saved dir");
    {
        let store = Store::open_in_run_dir(&run_dir).expect("store");
        store
            .write(move |connection| {
                connection
                    .execute(
                        "INSERT INTO artifacts (
                            artifact_id, url_key, kind, relative_path, temp_path, sha256,
                            size_bytes, state, host, excluded, created_at, committed_at, content_type
                         ) VALUES ('pending-dir', ?1, 'raw', 'saved', NULL, 'hash', 1, 'pending', ?2, 0, '2026-12-16T00:00:01.000Z', NULL, NULL)",
                        rusqlite::params![url_key, host],
                    )
                    .map_err(|error| CrawlError::Storage {
                        path: None,
                        message: error.to_string(),
                    })?;
                Ok(())
            })
            .await
            .expect("insert pending artifact");
    }
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(
        query_i64(
            &run_dir,
            "SELECT COUNT(*) FROM artifacts WHERE state = 'pending'"
        ),
        1,
        "failed deletion must retain the pending artifact row for retry"
    );
    fs::remove_dir(run_dir.join("saved")).expect("remove blocking dir");
    fixture.set_page(host, "/", "<html><body>resumed</body></html>");
    let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume cleanup run");
    let completed = wait_run(&resumed, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(
        query_i64(
            &run_dir,
            "SELECT COUNT(*) FROM artifacts WHERE state = 'pending'"
        ),
        0
    );
    assert_eq!(
        query_i64(
            &run_dir,
            "SELECT COUNT(*) FROM artifacts WHERE artifact_id = 'pending-dir' AND state = 'removed'"
        ),
        1
    );
}

#[tokio::test]
async fn ownership_lock_rejects_contention_and_recovers_from_stale_lock_file() {
    let fixture = FixtureServer::start().await;
    let host = "rec-lock.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_route(
        host,
        "/",
        RouteSpec::html("<html><body>slow</body></html>").delay_ms(5000),
    );
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-lock");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_host_path(&fixture, host, "/", 1, Duration::from_secs(5)).await;
    let error = resume_run(&run_dir, spec.clone(), RunSecrets::default())
        .await
        .expect_err("active run lock rejects concurrent resume");
    assert!(matches!(error, CrawlError::InvalidStateTransition { .. }));
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    fs::write(run_dir.join(".crawler.lock"), b"stale lock content").expect("write stale lock");
    fixture.set_page(host, "/", "<html><body>resumed lock</body></html>");
    let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("stale lock file does not block resume");
    let completed = wait_run(&resumed, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::Completed);
}

#[tokio::test]
async fn storage_failures_during_pause_and_cancel_finalization_move_to_paused_storage_error() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage4-rec-finalize-fail");
    for (domain, cancel) in [
        ("rec-pause-exportfail.test", false),
        ("rec-cancel-exportfail.test", true),
    ] {
        let root = base_url(&fixture, domain, "/");
        fixture.set_route(
            domain,
            "/",
            RouteSpec::html("<html><body>slow</body></html>").delay_ms(5000),
        );
        let mut spec = spec_for(&root);
        spec.run_id = Some(format!(
            "01900000-0000-7000-8000-{:012x}",
            if cancel { 12 } else { 13 }
        ));
        spec.per_site_concurrency = 1;
        spec.js_mode = JsMode::Never;
        let run_dir = temp.run_dir(if cancel { "cancel" } else { "pause" });
        let target = run_dir.display().to_string();
        let failed = Arc::new(AtomicBool::new(false));
        let hook_failed = Arc::clone(&failed);
        let guard = install_test_hook(Arc::new(move |point, context| {
            if point == "export" && context == target && !hook_failed.swap(true, Ordering::SeqCst) {
                return TestHookAction::FailStorage("finalize export disk full".to_owned());
            }
            TestHookAction::Continue
        }));
        let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
        wait_for_host_path(&fixture, domain, "/", 1, Duration::from_secs(5)).await;
        let result = if cancel {
            tokio::time::timeout(Duration::from_secs(5), handle.cancel()).await
        } else {
            tokio::time::timeout(Duration::from_secs(5), handle.pause()).await
        };
        let error = result
            .expect("finalization timeout")
            .expect_err("finalization export failure surfaces");
        assert!(matches!(error, CrawlError::Storage { .. }));
        assert!(failed.load(Ordering::SeqCst));
        let snapshot = handle.snapshot().await.expect("paused snapshot");
        assert_eq!(snapshot.state, RunState::Paused);
        assert_eq!(snapshot.pause_reason, Some(PauseReason::StorageError));
        assert!(
            snapshot
                .error_summary
                .as_deref()
                .is_some_and(|summary| summary.contains("finalization failed"))
        );
        drop(guard);
        fixture.set_page(domain, "/", "<html><body>recovered</body></html>");
        let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
            .await
            .expect("resume finalization failure");
        let completed = wait_run(&resumed, Duration::from_secs(8)).await;
        assert_eq!(completed.state, RunState::Completed);
    }
}

#[tokio::test]
async fn crash_between_terminal_state_and_partial_manifest_repairs_outputs() {
    let fixture = FixtureServer::start().await;
    let host = "rec-partial.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>partial export</body></html>");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-partial");
    let run_dir = temp.run_dir("run");
    let target = run_dir.display().to_string();
    let crashed = Arc::new(AtomicBool::new(false));
    let hook_crashed = Arc::clone(&crashed);
    let guard = install_test_hook(Arc::new(move |point, context| {
        if point == "export_before_manifest"
            && context == target
            && !hook_crashed.swap(true, Ordering::SeqCst)
        {
            return TestHookAction::Crash;
        }
        TestHookAction::Continue
    }));
    let (_handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !crashed.load(Ordering::SeqCst) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(crashed.load(Ordering::SeqCst));
    drop(guard);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("snapshot")
            .state,
        RunState::Completed
    );
    assert!(!run_dir.join("run.json").exists());
    assert!(run_dir.join("links/internal.csv").is_file());
    let error = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect_err("terminal run rejects resume after partial export");
    assert!(matches!(
        error,
        CrawlError::InvalidStateTransition {
            state: RunState::Completed,
            ..
        }
    ));
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.state, RunState::Completed);
    for output in &manifest.outputs {
        let bytes = fs::read(run_dir.join(&output.path)).expect("output file");
        assert_eq!(bytes.len() as u64, output.size_bytes);
        assert_eq!(sha256_hex(&bytes), output.sha256);
    }
}

#[tokio::test]
async fn storage_failures_at_pending_artifact_insert_and_commit_clean_staged_files() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage4-rec-artifact-stage-fail");
    for (domain, point_name) in [
        ("rec-pendingfail.test", "artifact_pending_inserted"),
        ("rec-commitfail.test", "commit"),
    ] {
        let root = base_url(&fixture, domain, "/");
        fixture.set_page(domain, "/", "<html><body>raw</body></html>");
        let mut spec = spec_for(&root);
        spec.run_id = Some(format!(
            "01900000-0000-7000-8000-{:012x}",
            if point_name == "commit" { 22 } else { 21 }
        ));
        spec.per_site_concurrency = 1;
        spec.js_mode = JsMode::Never;
        spec.save_raw_responses = true;
        let run_dir = temp.run_dir(if point_name == "commit" {
            "commit"
        } else {
            "pending"
        });
        let target = run_dir.display().to_string();
        let failed = Arc::new(AtomicBool::new(false));
        let hook_failed = Arc::clone(&failed);
        let guard = install_test_hook(Arc::new(move |point, context| {
            if point == point_name && context == target && !hook_failed.swap(true, Ordering::SeqCst)
            {
                return TestHookAction::FailStorage("artifact stage disk full".to_owned());
            }
            TestHookAction::Continue
        }));
        let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
        let error = tokio::time::timeout(Duration::from_secs(5), handle.wait())
            .await
            .expect("wait timeout")
            .expect_err("artifact storage failure surfaces");
        assert!(matches!(error, CrawlError::Storage { .. }));
        assert!(failed.load(Ordering::SeqCst));
        let paused = handle.snapshot().await.expect("paused snapshot");
        assert_eq!(paused.state, RunState::Paused);
        assert_eq!(paused.pause_reason, Some(PauseReason::StorageError));
        assert_eq!(
            query_i64(
                &run_dir,
                "SELECT COUNT(*) FROM artifacts WHERE state = 'pending'"
            ),
            0
        );
        assert!(
            temp_files(&run_dir).is_empty(),
            "staged temp files must be cleaned after failure"
        );
        drop(guard);
        let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
            .await
            .expect("resume artifact stage failure");
        let completed = wait_run(&resumed, Duration::from_secs(8)).await;
        assert_eq!(completed.state, RunState::Completed);
        assert_eq!(
            resumed
                .files(Some("saved"))
                .await
                .expect("files")
                .total_files,
            1
        );
        assert!(temp_files(&run_dir).is_empty());
    }
}

#[tokio::test]
async fn pause_resume_keeps_high_frequency_events_rate_limited() {
    let fixture = FixtureServer::start().await;
    let host = "rec-throttle.test";
    let root = base_url(&fixture, host, "/");
    let mut links = String::new();
    for index in 0..8 {
        links.push_str(&format!(r#"<a href="/p{index}">p{index}</a>"#));
        fixture.set_route(
            host,
            &format!("/p{index}"),
            RouteSpec::html("<html><body>p</body></html>").delay_ms(400),
        );
    }
    fixture.set_page(host, "/", &format!("<html><body>{links}</body></html>"));
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 4;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-throttle");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_host_path(&fixture, host, "/", 1, Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    let (resumed, _resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume throttle run");
    let completed = wait_run(&resumed, Duration::from_secs(10)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 9);
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open db");
    for kind in ["run_progress", "run_data_changed"] {
        let mut statement = connection
            .prepare("SELECT at FROM run_events WHERE kind = ?1 ORDER BY seq ASC")
            .expect("prepare");
        let times: Vec<i64> = statement
            .query_map([kind], |row| row.get::<_, String>(0))
            .expect("query")
            .map(|row| {
                chrono::DateTime::parse_from_rfc3339(&row.expect("row"))
                    .expect("timestamp")
                    .timestamp_millis()
            })
            .collect();
        for window in times.windows(2) {
            assert!(
                window[1] - window[0] >= 250,
                "{kind} events must stay coalesced across pause/resume: {times:?}"
            );
        }
    }
}

#[tokio::test]
async fn upgrading_v5_database_to_v6_preserves_pending_verification() {
    let temp = TempDir::new("stage4-upgrade-v6");
    let run_dir = temp.run_dir("run");
    let spec = spec_for("https://migrate-v6.example.test/");
    {
        let store = Store::open_in_run_dir(&run_dir).expect("store");
        store
            .initialize_run(multicrawler_crawler::store::queries::NewRun {
                run_id: spec.run_id.clone().expect("run id"),
                site_id: spec.site_id.clone(),
                batch_id: spec.batch_id.clone(),
                original_root_url: spec.root_url.clone(),
                config: spec.snapshot().expect("snapshot"),
                created_at: "2026-12-16T00:00:00.000Z".to_owned(),
            })
            .await
            .expect("initialize");
        store
            .set_pending_verification(Some(PendingVerification {
                host: "migrate-v6.example.test".to_owned(),
                origin: "https://migrate-v6.example.test".to_owned(),
                attempt: 2,
                reason: multicrawler_crawler::VerificationReason::Challenge,
            }))
            .await
            .expect("set pending");
    }
    {
        let connection = rusqlite::Connection::open(run_dir.join("run.db")).expect("open");
        connection
            .execute_batch(
                "ALTER TABLE run DROP COLUMN pending_trigger_url_key;
                 ALTER TABLE run DROP COLUMN pending_trigger_url;
                 PRAGMA user_version = 5;",
            )
            .expect("downgrade to v5 shape");
    }
    let upgraded = Store::open_in_run_dir(&run_dir).expect("upgrade store");
    let version: i64 = upgraded
        .read(|connection| {
            connection
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .map_err(|error| CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })
        })
        .expect("user_version");
    assert_eq!(version, 6);
    let run = upgraded.load_run().expect("run");
    assert_eq!(
        run.pending_verification.expect("pending preserved").attempt,
        2
    );
    assert_eq!(run.pending_trigger_url_key, None);
    let columns: Vec<String> = upgraded
        .read(|connection| {
            let mut statement = connection
                .prepare("PRAGMA table_info(run)")
                .map_err(|error| CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(1))
                .map_err(|error| CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            let mut names = Vec::new();
            for row in rows {
                names.push(row.map_err(|error| CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?);
            }
            Ok(names)
        })
        .expect("columns");
    assert!(columns.iter().any(|name| name == "pending_trigger_url_key"));
    assert!(columns.iter().any(|name| name == "pending_trigger_url"));
}

#[tokio::test]
async fn direct_set_pending_verification_clears_stale_trigger_columns() {
    let temp = TempDir::new("stage4-rec-clear-trigger");
    let run_dir = temp.run_dir("run");
    let spec = spec_for("https://clear-trigger.example.test/");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    store
        .initialize_run(multicrawler_crawler::store::queries::NewRun {
            run_id: spec.run_id.clone().expect("run id"),
            site_id: spec.site_id.clone(),
            batch_id: spec.batch_id.clone(),
            original_root_url: spec.root_url.clone(),
            config: spec.snapshot().expect("snapshot"),
            created_at: "2026-12-16T00:00:00.000Z".to_owned(),
        })
        .await
        .expect("initialize");
    let first = PendingVerification {
        host: "clear-trigger.example.test".to_owned(),
        origin: "https://clear-trigger.example.test".to_owned(),
        attempt: 1,
        reason: multicrawler_crawler::VerificationReason::Challenge,
    };
    let second = PendingVerification {
        host: "clear-trigger.example.test".to_owned(),
        origin: "https://clear-trigger.example.test".to_owned(),
        attempt: 2,
        reason: multicrawler_crawler::VerificationReason::Login,
    };
    store
        .set_pending_verification(Some(first))
        .await
        .expect("set initial pending");
    store
        .write(|connection| {
            connection
                .execute(
                    "UPDATE run
                     SET pending_trigger_url_key = 'stale-trigger-key',
                         pending_trigger_url = 'https://clear-trigger.example.test/stale'
                     WHERE id = 1",
                    [],
                )
                .map_err(|error| CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            Ok(())
        })
        .await
        .expect("seed stale trigger binding");
    let seeded = store.load_run().expect("seeded run");
    assert_eq!(
        seeded.pending_trigger_url_key.as_deref(),
        Some("stale-trigger-key")
    );
    assert_eq!(
        seeded.pending_trigger_url.as_deref(),
        Some("https://clear-trigger.example.test/stale")
    );

    store
        .set_pending_verification(Some(second.clone()))
        .await
        .expect("replace pending without trigger");
    let cleared = store.load_run().expect("cleared run");
    assert_eq!(cleared.pending_verification, Some(second));
    assert_eq!(cleared.pending_trigger_url_key, None);
    assert_eq!(cleared.pending_trigger_url, None);
}

#[tokio::test]
async fn run_reader_opens_legacy_pre_v6_database_without_migrating() {
    let fixture = FixtureServer::start().await;
    let domain = "rec-legacyreader.test";
    let host = format!("root.{domain}");
    let blocked_host = format!("blocked.{domain}");
    let root = base_url(&fixture, &host, "/");
    let blocked_url = base_url(&fixture, &blocked_host, "/start");
    fixture.set_page(
        &host,
        "/",
        &format!(
            r#"<html><body><p>legacy-token marker</p><a href="{blocked_url}">blocked</a></body></html>"#
        ),
    );
    fixture.set_route(&blocked_host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(domain, &gateway);
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    spec.save_raw_responses = true;
    spec.pattern_sets = vec![PatternSet {
        pattern_set_id: "01900000-0000-7000-8000-000000000b31".to_owned(),
        name: "Legacy".to_owned(),
        patterns: vec![Pattern {
            kind: PatternKind::Literal,
            pattern: "legacy-token".to_owned(),
            case_sensitive: false,
        }],
        created_at: "2026-12-16T00:00:00.000Z".to_owned(),
        updated_at: "2026-12-16T00:00:00.000Z".to_owned(),
    }];
    let temp = TempDir::new("stage4-rec-legacy-reader");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    let paused = handle.pause().await.expect("pause legacy fixture run");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pending_verification, Some(pending.clone()));
    // Drop the live handle/store so the raw downgrade below has exclusive use
    // of the database file.
    drop(handle);
    drop(rx);

    let db_path = run_dir.join("run.db");
    {
        let connection = rusqlite::Connection::open(&db_path).expect("open raw database");
        let (trigger_key, trigger_url): (Option<String>, Option<String>) = connection
            .query_row(
                "SELECT pending_trigger_url_key, pending_trigger_url FROM run WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("v6 trigger binding");
        assert!(trigger_key.is_some());
        assert!(trigger_url.is_some());
        connection
            .execute_batch(
                "ALTER TABLE run DROP COLUMN pending_trigger_url_key;
                 ALTER TABLE run DROP COLUMN pending_trigger_url;
                 PRAGMA user_version = 5;",
            )
            .expect("downgrade to v5 shape");
    }

    let assert_legacy_reader = |expected_version: i64| {
        let bytes_before = fs::read(&db_path).expect("database bytes before reader");
        let files_before = relative_files(&run_dir);
        let reader = RunReader::open(&run_dir).expect("RunReader opens legacy run.db");
        let snapshot = reader.snapshot().expect("legacy snapshot");
        assert_eq!(snapshot, paused);
        assert_eq!(snapshot.pending_verification, Some(pending.clone()));
        assert_eq!(reader.config().expect("legacy config").root_url, root);
        let subdomains = reader.subdomains().expect("legacy subdomains");
        assert!(!subdomains.active.is_empty());
        let links = reader
            .links(LinkQuery::new(LinkClassification::Internal))
            .expect("legacy links");
        assert!(!links.items.is_empty());
        let matches = reader
            .matches(MatchQuery::default())
            .expect("legacy matches");
        assert!(!matches.items.is_empty());
        let files = reader.files(None).expect("legacy files");
        assert!(files.total_files >= 1);
        let logs = reader.logs(None, 1000).expect("legacy logs");
        assert!(!logs.items.is_empty());

        let connection =
            rusqlite::Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .expect("read-only legacy database");
        let stored = multicrawler_crawler::store::queries::load_run(&connection)
            .expect("load legacy stored run");
        assert_eq!(stored.pending_verification, Some(pending.clone()));
        assert_eq!(stored.pending_trigger_url_key, None);
        assert_eq!(stored.pending_trigger_url, None);
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .expect("legacy user_version");
        assert_eq!(version, expected_version);
        let mut statement = connection
            .prepare("PRAGMA table_info(run)")
            .expect("legacy run table_info");
        let columns: Vec<String> = statement
            .query_map([], |row| row.get(1))
            .expect("legacy columns")
            .map(|row| row.expect("column row"))
            .collect();
        assert!(!columns.iter().any(|name| name == "pending_trigger_url_key"));
        assert!(!columns.iter().any(|name| name == "pending_trigger_url"));
        drop(statement);
        drop(connection);
        drop(reader);

        assert_eq!(
            fs::read(&db_path).expect("database bytes after reader"),
            bytes_before,
            "RunReader must not modify the database file"
        );
        let mut files_after = relative_files(&run_dir);
        // Opening a WAL-mode database read-only may let SQLite create empty
        // shared-memory/WAL sidecars, but it must never create migration files,
        // manifests, outputs, or rewrite the database itself.
        files_after.retain(|path| path != "run.db-shm" && path != "run.db-wal");
        assert_eq!(
            files_after, files_before,
            "RunReader must not create non-WAL files or migrate the run directory"
        );
    };

    assert_legacy_reader(5);

    {
        let connection = rusqlite::Connection::open(&db_path).expect("open raw database");
        connection
            .execute_batch(
                "DROP TABLE origin_verification;
                 DROP TABLE session_state;
                 PRAGMA user_version = 4;",
            )
            .expect("downgrade to v4 shape");
    }
    assert_legacy_reader(4);
}

#[tokio::test]
async fn pause_during_verification_retry_window_preserves_pending_for_resume() {
    let fixture = FixtureServer::start().await;
    let host = "rec-pause-retry.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_sequence(
        host,
        "/",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>slow retry</body></html>").delay_ms(5000),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "pause-retry-cookie",
        host,
    )])));
    register_gateway(host, &gateway);
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    let temp = TempDir::new("stage4-rec-pause-retry");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    let complete_handle = handle.clone();
    let complete_task = tokio::spawn(async move { complete_handle.complete_verification().await });
    wait_for_host_path(&fixture, host, "/", 2, Duration::from_secs(5)).await;
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pending_verification, Some(pending.clone()));
    let complete_result = tokio::time::timeout(Duration::from_secs(3), complete_task)
        .await
        .expect("complete task did not resolve after pause")
        .expect("complete task joined");
    assert!(
        complete_result.is_err(),
        "paused verification retry command should not report success"
    );
    fixture.set_page(host, "/", "<html><body>resumed pending</body></html>");
    let (resumed, mut resume_rx) = resume_run(&run_dir, spec, RunSecrets::default())
        .await
        .expect("resume paused retry run");
    let mut resume_events = Vec::new();
    let reemitted =
        wait_for_required(&mut resume_rx, &mut resume_events, Duration::from_secs(5)).await;
    assert_eq!(reemitted, pending);
    resumed.skip_verification().await.expect("skip resumed");
    let completed = wait_run(&resumed, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::CompletedWithErrors);
    assert_eq!(completed.pending_verification, None);
}

#[tokio::test]
async fn critical_events_survive_briefly_saturated_event_channel() {
    let fixture = FixtureServer::start().await;
    let host = "rec-sat.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>saturated</body></html>");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-rec-saturated");
    let run_dir = temp.run_dir("run");
    let (events_tx, mut events_rx) = mpsc::channel(1);
    let handle = CrawlRun::start(
        &run_dir,
        spec,
        RunSecrets::default(),
        RequestGate::new(4),
        events_tx,
    )
    .await
    .expect("start saturated run");
    tokio::time::sleep(Duration::from_millis(150)).await;
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "saturated channel stalled supervisor");
        match tokio::time::timeout(remaining, events_rx.recv()).await {
            Ok(Some(event)) => {
                let finished = matches!(event, RunEvent::RunFinished { .. });
                events.push(event);
                if finished {
                    break;
                }
            }
            Ok(None) => break,
            Err(_) => panic!("saturated channel stalled supervisor"),
        }
    }
    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(events.iter().any(|event| matches!(
        event,
        RunEvent::RunStateChanged {
            state: RunState::Completed,
            ..
        }
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, RunEvent::RunFinished { .. }))
    );
}
