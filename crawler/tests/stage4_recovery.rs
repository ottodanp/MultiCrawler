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
use multicrawler_crawler::store::queries::OriginVerificationState;
use multicrawler_crawler::{
    CrawlError, CrawlHandle, CrawlRun, CrawlRunSpec, JsMode, LinkClassification, LinkQuery,
    MatchQuery, PauseReason, PendingVerification, RequestGate, RunEvent, RunReader, RunSecrets,
    RunSnapshot, RunState, TestHookAction, VerificationOutcome, install_test_hook,
};
use rusqlite::OpenFlags;
use session_gateway::{FakePage, SessionGateway};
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
