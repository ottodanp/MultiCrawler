mod fixture_server;
mod session_gateway;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::browser::session::BrowserCookie;
use multicrawler_crawler::browser::{
    BrowserGateway, ProfileHarvestRequest, SessionSnapshot, VerificationBrowserRequest,
};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::store::Store;
use multicrawler_crawler::store::queries::{NewRun, OriginVerificationState, SessionMetadata};
use multicrawler_crawler::{
    CrawlError, CrawlHandle, CrawlRun, CrawlRunSpec, JsMode, LinkClassification, LinkKind,
    LinkQuery, LogLevel, PauseReason, PendingVerification, RequestGate, RunEvent, RunReader,
    RunSecrets, RunSnapshot, RunState, TestHookAction, VerificationOutcome, VerificationReason,
    install_test_hook,
};
use rusqlite::OpenFlags;
use session_gateway::{FakePage, FakeSessionError, SessionGateway};
use tokio::sync::mpsc;
use uuid::Uuid;

// Opt-in real-browser tests share process-global browser hooks.
static REAL_BROWSER_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct RealBrowserHooks;

impl RealBrowserHooks {
    fn install(profile_root: &Path, launch_args: impl IntoIterator<Item = String>) -> Self {
        multicrawler_crawler::browser::set_test_browser_profile_root(Some(profile_root));
        for arg in launch_args {
            multicrawler_crawler::browser::add_test_browser_launch_arg(arg);
        }
        Self
    }
}

impl Drop for RealBrowserHooks {
    fn drop(&mut self) {
        multicrawler_crawler::browser::set_test_browser_profile_root(None);
        multicrawler_crawler::browser::clear_test_browser_launch_args();
    }
}

#[cfg(windows)]
fn browser_processes_matching(marker: &str) -> Vec<(u32, String)> {
    let escaped = marker.replace('\'', "''");
    let script = format!(
        "$needle = '{escaped}'; @(Get-CimInstance Win32_Process | Where-Object {{ $_.Name -match '^(chrome|msedge|chromium)\\.exe$' -and $_.CommandLine -and $_.CommandLine.Contains($needle) }} | ForEach-Object {{ \"$($_.ProcessId)|$($_.CommandLine)\" }})"
    );
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .expect("query browser processes");
    assert!(
        output.status.success(),
        "process query failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim().split_once('|')?;
            Some((pid.parse().ok()?, command.to_owned()))
        })
        .collect()
}

#[cfg(not(windows))]
fn browser_processes_matching(marker: &str) -> Vec<(u32, String)> {
    let output = std::process::Command::new("ps")
        .args(["-eo", "pid=,args="])
        .output()
        .expect("query browser processes");
    assert!(output.status.success(), "process query failed");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains(marker))
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let pid = parts.next()?.parse().ok()?;
            Some((pid, line.to_owned()))
        })
        .collect()
}

async fn assert_no_browser_processes_for_profile(profile_root: &Path) {
    let marker = profile_root.to_string_lossy().into_owned();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let remaining = browser_processes_matching(&marker);
        if remaining.is_empty() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "leftover browser processes for profile {marker}: {remaining:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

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
        let dir = self.path.join(name);
        fs::create_dir_all(&dir).expect("create run dir");
        dir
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

fn origin_of(url: &str) -> String {
    url::Url::parse(url)
        .expect("valid url")
        .origin()
        .ascii_serialization()
}

fn spec_for(root_url: &str) -> CrawlRunSpec {
    CrawlRunSpec {
        run_id: Some(Uuid::now_v7().to_string()),
        site_id: Some(Uuid::now_v7().to_string()),
        batch_id: Some(Uuid::now_v7().to_string()),
        root_url: root_url.to_owned(),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    }
}

async fn start_run(
    run_dir: &Path,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(4096);
    let handle = CrawlRun::start(run_dir, spec, secrets, RequestGate::new(4), events_tx)
        .await
        .expect("start run");
    (handle, events_rx)
}

async fn wait_run(handle: &CrawlHandle, timeout: Duration) -> RunSnapshot {
    tokio::time::timeout(timeout, handle.wait())
        .await
        .expect("run wait timed out")
        .expect("run result")
}

async fn collect_until<F>(
    rx: &mut mpsc::Receiver<RunEvent>,
    history: &mut Vec<RunEvent>,
    timeout: Duration,
    mut predicate: F,
) where
    F: FnMut(&[RunEvent]) -> bool,
{
    tokio::time::timeout(timeout, async {
        loop {
            if predicate(history) {
                return;
            }
            match rx.recv().await {
                Some(event) => history.push(event),
                None => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .expect("timed out waiting for run events");
}

async fn wait_for_required(
    rx: &mut mpsc::Receiver<RunEvent>,
    history: &mut Vec<RunEvent>,
    timeout: Duration,
) -> PendingVerification {
    collect_until(rx, history, timeout, |events| {
        events
            .iter()
            .any(|event| matches!(event, RunEvent::VerificationRequired { .. }))
    })
    .await;
    history
        .iter()
        .rev()
        .find_map(|event| match event {
            RunEvent::VerificationRequired { pending, .. } => Some(pending.clone()),
            _ => None,
        })
        .expect("verification_required event")
}

async fn wait_for_resolution(
    rx: &mut mpsc::Receiver<RunEvent>,
    history: &mut Vec<RunEvent>,
    outcome: VerificationOutcome,
    timeout: Duration,
) {
    collect_until(rx, history, timeout, |events| {
        events.iter().any(|event| {
            matches!(
                event,
                RunEvent::VerificationResolved { outcome: seen, .. } if *seen == outcome
            )
        })
    })
    .await;
}

async fn wait_for_request_count(
    fixture: &FixtureServer,
    path: &str,
    count: usize,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    loop {
        if fixture.request_count(path) >= count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} requests to {path}; got {}",
            fixture.request_count(path)
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn drain_events(rx: &mut mpsc::Receiver<RunEvent>, history: &mut Vec<RunEvent>) {
    while let Ok(event) = rx.try_recv() {
        history.push(event);
    }
}

fn resolutions(events: &[RunEvent]) -> Vec<(&str, VerificationOutcome)> {
    events
        .iter()
        .filter_map(|event| match event {
            RunEvent::VerificationResolved { host, outcome, .. } => Some((host.as_str(), *outcome)),
            _ => None,
        })
        .collect()
}

fn required_attempts(events: &[RunEvent]) -> Vec<u8> {
    events
        .iter()
        .filter_map(|event| match event {
            RunEvent::VerificationRequired { pending, .. } => Some(pending.attempt),
            _ => None,
        })
        .collect()
}

fn register_gateway(domain: &str, gateway: &Arc<SessionGateway>) {
    let dyn_gateway: Arc<dyn BrowserGateway> = gateway.clone();
    multicrawler_crawler::browser::register_test_browser_gateway(domain, dyn_gateway);
}

fn challenge_route() -> RouteSpec {
    RouteSpec::html(
        "<html><head><title>Just a moment...</title></head><body>Checking your browser before accessing the site</body></html>",
    )
    .status(403)
    .header("cf-mitigated", "challenge")
}

fn cookie(
    name: &str,
    value: &str,
    domain: &str,
    host_only: bool,
    path: &str,
    secure: bool,
    http_only: bool,
) -> BrowserCookie {
    BrowserCookie {
        name: name.to_owned(),
        value: value.to_owned(),
        domain: domain.to_owned(),
        host_only,
        path: path.to_owned(),
        expires_unix: None,
        secure,
        http_only,
    }
}

fn snapshot(cookies: Vec<BrowserCookie>) -> SessionSnapshot {
    SessionSnapshot {
        cookies,
        user_agent: Some("SessionFixture/1.0".to_owned()),
        client_hints: vec![("sec-ch-ua-mobile".to_owned(), "?0".to_owned())],
    }
}

fn read_manifest(run_dir: &Path) -> RunManifest {
    serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read run.json"))
        .expect("parse manifest")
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
    files
}

fn assert_canary_absent_from_bytes(run_dir: &Path, canary: &str) {
    let needle = canary.as_bytes();
    for file in collect_files(run_dir) {
        let bytes = fs::read(&file).expect("read run file");
        assert!(
            !bytes.windows(needle.len()).any(|window| window == needle),
            "secret canary leaked into {}",
            file.display()
        );
    }
}

async fn read_logs(handle: &CrawlHandle) -> Vec<String> {
    handle
        .logs(None, 500)
        .await
        .expect("logs")
        .items
        .into_iter()
        .map(|entry| entry.message)
        .collect()
}

fn read_url_rows(run_dir: &Path) -> Vec<(String, String, Option<String>)> {
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open run.db read-only");
    let mut statement = connection
        .prepare("SELECT canonical_url, state, skip_reason FROM urls ORDER BY depth, rowid")
        .expect("prepare urls");
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .expect("query urls");
    rows.map(|row| row.expect("url row")).collect()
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

#[tokio::test]
async fn challenge_detection_persists_pending_record_exposes_it_and_reloads() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-detect.test";
    fixture.set_route(host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-detect");
    let run_dir = temp.run_dir("run");
    let root_url = base_url(&fixture, host, "/start");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    let expected_pending = PendingVerification {
        host: host.to_owned(),
        origin: origin_of(&root_url),
        attempt: 1,
        reason: VerificationReason::Challenge,
    };
    assert_eq!(pending, expected_pending);
    let snapshot = handle.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.state, RunState::AwaitingVerification);
    assert_eq!(
        snapshot.pending_verification,
        Some(expected_pending.clone())
    );
    assert_eq!(snapshot.progress.in_flight, 1);
    let required = events
        .iter()
        .find_map(|event| match event {
            RunEvent::VerificationRequired { pending, seq, .. } => Some((pending.clone(), *seq)),
            _ => None,
        })
        .expect("verification_required event");
    assert_eq!(required.0, expected_pending);
    assert!(required.1 > 0);
    assert!(events.iter().any(|event| matches!(
        event,
        RunEvent::RunStateChanged {
            state: RunState::AwaitingVerification,
            ..
        }
    )));
    assert!(
        gateway.launch_calls().is_empty() && gateway.render_calls().is_empty(),
        "challenge detection must never launch or render a browser automatically"
    );
    assert!(gateway.events().is_empty());
    let logs = read_logs(&handle).await;
    assert!(
        logs.iter()
            .any(|message| message.contains("Challenge detected for")
                && message.contains(&root_url)
                && message.contains("cf-mitigated")),
        "challenge log must include triggering URL and evidence: {logs:?}"
    );
    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(
        reader
            .snapshot()
            .expect("reader snapshot")
            .pending_verification,
        Some(expected_pending.clone())
    );
    assert_eq!(
        reader.snapshot().expect("reader snapshot").state,
        RunState::AwaitingVerification
    );
    // Reload with a brand-new reader after the supervisor is still awaiting.
    let reloaded = RunReader::open(&run_dir).expect("reloaded reader");
    assert_eq!(reloaded.snapshot().expect("reloaded snapshot"), snapshot);
    handle.skip_verification().await.expect("skip");
    let final_snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(final_snapshot.pending_verification, None);
}

#[tokio::test]
async fn challenge_login_401_is_detected_with_login_reason_and_page_marker() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-login.test";
    fixture.set_route(
        host,
        "/login",
        RouteSpec::html(
            "<html><head><title>Sign in</title></head><body><form><input type=\"password\" name=\"password\"></form></body></html>",
        )
        .status(401),
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-login");
    let run_dir = temp.run_dir("run");
    let root_url = base_url(&fixture, host, "/login");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(pending.reason, VerificationReason::Login);
    assert_eq!(pending.attempt, 1);
    assert_eq!(pending.host, host);
    let logs = read_logs(&handle).await;
    assert!(
        logs.iter()
            .any(|message| message.contains("login") && message.contains("page marker")),
        "{logs:?}"
    );
    handle.skip_verification().await.expect("skip");
    wait_run(&handle, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn parallel_run_continues_crawling_while_one_run_awaits_verification() {
    let fixture = FixtureServer::start().await;
    let host_a = "stage4-par-a.test";
    let host_b = "stage4-par-b.test";
    let root_a = base_url(&fixture, host_a, "/start");
    let root_b = base_url(&fixture, host_b, "/ok");
    fixture.set_route(host_a, "/start", challenge_route());
    fixture.set_page(host_b, "/ok", "<html><body>parallel site ok</body></html>");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host_a, &gateway);
    let temp = TempDir::new("stage4-parallel");
    let (handle_a, mut rx_a) = start_run(
        &temp.run_dir("run-a"),
        spec_for(&root_a),
        RunSecrets::default(),
    )
    .await;
    let mut events_a = Vec::new();
    wait_for_required(&mut rx_a, &mut events_a, Duration::from_secs(5)).await;
    let pending_snapshot = handle_a.snapshot().await.expect("pending snapshot");
    assert_eq!(pending_snapshot.state, RunState::AwaitingVerification);

    let (handle_b, _rx_b) = start_run(
        &temp.run_dir("run-b"),
        spec_for(&root_b),
        RunSecrets::default(),
    )
    .await;
    let snapshot_b = wait_run(&handle_b, Duration::from_secs(5)).await;
    assert_eq!(snapshot_b.state, RunState::Completed);
    assert_eq!(fixture.request_count("/ok"), 1);
    assert_eq!(
        handle_a.snapshot().await.expect("still pending").state,
        RunState::AwaitingVerification
    );
    assert!(fixture.requests_for_host(host_b).len() == 1);
    handle_a.skip_verification().await.expect("skip a");
    wait_run(&handle_a, Duration::from_secs(5)).await;
}

#[tokio::test]
async fn begin_verification_opens_headful_browser_only_on_command_with_profile_path() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-begin.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_route(host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-begin");
    let (handle, mut rx) = start_run(
        &temp.run_dir("run"),
        spec_for(&root_url),
        RunSecrets::default(),
    )
    .await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert!(
        gateway.launch_calls().is_empty(),
        "never automatic on detection"
    );
    assert!(!gateway.events().contains(&"launch_verification".to_owned()));

    handle.begin_verification().await.expect("begin");
    let launches = gateway.launch_calls();
    assert_eq!(launches.len(), 1);
    assert_eq!(
        launches[0].url.as_str(),
        root_url.as_str(),
        "begin verification must open the triggering URL, not the origin root"
    );
    assert_eq!(
        launches[0].profile_dir,
        multicrawler_crawler::browser::profile_directory(host)
    );
    assert!(launches[0].headful);
    assert!(gateway.events().contains(&"launch_verification".to_owned()));
    let snapshot = handle.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.state, RunState::AwaitingVerification);
    assert_eq!(snapshot.pending_verification.expect("pending").attempt, 1);

    // Repeated begin while the browser is already open is idempotent.
    handle.begin_verification().await.expect("begin repeat");
    assert_eq!(gateway.launch_calls().len(), 1);
    handle.skip_verification().await.expect("skip");
    wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(gateway.close_verification_calls(), 1);
}

#[tokio::test]
async fn begin_verification_opens_discovered_trigger_url_and_complete_retries_it() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-begin-trigger.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_page(
        host,
        "/start",
        r#"<html><body><a href="/protected?step=2">protected</a></body></html>"#,
    );
    fixture.set_sequence(
        host,
        "/protected",
        vec![
            challenge_route(),
            RouteSpec::html(
                "<html><body><p>protected content after verification</p></body></html>",
            ),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-begin-trigger");
    let (handle, mut rx) = start_run(
        &temp.run_dir("run"),
        spec_for(&root_url),
        RunSecrets::default(),
    )
    .await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(fixture.request_count("/"), 0);
    let expected_trigger = base_url(&fixture, host, "/protected?step=2");

    handle.begin_verification().await.expect("begin");
    let launches = gateway.launch_calls();
    assert_eq!(launches.len(), 1);
    assert_eq!(
        launches[0].url.as_str(),
        expected_trigger.as_str(),
        "visible verification browser must open the challenged path/query"
    );
    assert_ne!(
        launches[0].url.as_str(),
        format!("{}/", origin_of(&root_url)),
        "trigger URL must not collapse to the origin root"
    );

    handle.complete_verification().await.expect("complete");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.pending_verification, None);
    assert_eq!(fixture.request_count("/start"), 1);
    assert_eq!(fixture.request_count("/"), 0);
    let protected_requests: Vec<_> = fixture
        .requests_for_host(host)
        .into_iter()
        .filter(|request| request.path == "/protected")
        .collect();
    assert_eq!(protected_requests.len(), 2);
    assert!(
        protected_requests
            .iter()
            .all(|request| request.query.as_deref() == Some("step=2")),
        "initial challenge and verification retry must both use the triggering URL query: {protected_requests:?}"
    );
}

#[tokio::test]
async fn begin_verification_falls_back_to_origin_root_for_missing_invalid_or_mismatched_trigger_url()
 {
    let fixture = FixtureServer::start().await;
    let host = "stage4-begin-fallback.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_route(host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-begin-fallback");
    let spec = spec_for(&root_url);
    let expected_root = format!("{}/", origin_of(&root_url));
    let cases: [Option<&str>; 3] = [
        None,
        Some("not a valid url"),
        Some("https://other-origin.example.test/wrong"),
    ];

    for (index, stored_trigger) in cases.into_iter().enumerate() {
        let run_dir = temp.run_dir(&format!("run-{index}"));
        let (handle, mut rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
        let mut events = Vec::new();
        let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
        assert_eq!(pending.origin, origin_of(&root_url));
        let paused = handle.pause().await.expect("pause awaiting verification");
        assert_eq!(paused.state, RunState::Paused);
        drop(handle);
        drop(rx);

        {
            let connection =
                rusqlite::Connection::open(run_dir.join("run.db")).expect("open raw database");
            connection
                .execute(
                    "UPDATE run SET pending_trigger_url = ?1 WHERE id = 1",
                    rusqlite::params![stored_trigger],
                )
                .expect("seed defective trigger url");
        }

        let (events_tx, mut resume_rx) = mpsc::channel(4096);
        let resumed = CrawlRun::resume(
            &run_dir,
            spec.clone(),
            RunSecrets::default(),
            RequestGate::new(4),
            events_tx,
        )
        .await
        .expect("resume pending verification");
        let mut resume_events = Vec::new();
        wait_for_required(&mut resume_rx, &mut resume_events, Duration::from_secs(5)).await;
        resumed
            .begin_verification()
            .await
            .expect("begin verification with fallback");
        let launches = gateway.launch_calls();
        assert_eq!(launches.len(), index + 1);
        assert_eq!(
            launches.last().expect("launch").url.as_str(),
            expected_root.as_str(),
            "case {stored_trigger:?} must fall back to the origin root"
        );
        let cancelled = tokio::time::timeout(Duration::from_secs(5), resumed.cancel())
            .await
            .expect("cancel timeout")
            .expect("cancel result");
        assert_eq!(cancelled.state, RunState::Cancelled);
    }
}

#[tokio::test]
async fn complete_verification_harvests_before_close_retries_url_and_resumes() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-complete.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body><p>resumed page content</p></body></html>"),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    let clearance = "harvested-clearance-secret-1188";
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        clearance,
        host,
        true,
        "/",
        false,
        true,
    )])));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-complete");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    handle.complete_verification().await.expect("complete");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.pending_verification, None);
    assert_eq!(snapshot.progress.done, 1);

    let positions = gateway.events();
    let harvest_at = positions
        .iter()
        .position(|event| event == "harvest_verification")
        .expect("harvest recorded");
    let close_at = positions
        .iter()
        .position(|event| event == "close_verification")
        .expect("close recorded");
    assert!(
        harvest_at < close_at,
        "harvest must happen before close: {positions:?}"
    );
    let requests = fixture.requests_for_host(host);
    assert_eq!(requests.len(), 2);
    let retry_cookie = requests[1].cookie.as_deref().unwrap_or_default();
    assert!(
        retry_cookie.contains(&format!("clearance={clearance}")),
        "retry must carry harvested cookie: {retry_cookie}"
    );
    let retry_request = &requests[1];
    assert_eq!(
        retry_request.user_agent.as_deref(),
        Some("SessionFixture/1.0"),
        "harvested profile user agent replayed on HTTP requests"
    );
    assert!(
        retry_request
            .headers
            .iter()
            .any(|(name, value)| name == "sec-ch-ua-mobile" && value == "?0"),
        "low-entropy client hint replayed: {:?}",
        retry_request.headers
    );
    let resolved = resolutions(&events);
    assert!(
        resolved
            .iter()
            .any(|(seen_host, outcome)| *seen_host == host
                && *outcome == VerificationOutcome::Resumed),
        "{resolved:?}"
    );
    let logs = read_logs(&handle).await;
    assert!(
        logs.iter()
            .any(|message| message.contains("Verification resumed")),
        "{logs:?}"
    );
    assert!(
        !logs.iter().any(|message| message.contains(clearance)),
        "harvested cookie value must not appear in logs"
    );
    assert_canary_absent_from_bytes(&run_dir, clearance);
}

#[tokio::test]
async fn second_challenge_emits_attempt_two_then_retry_success_resets_attempts() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-attempt2.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            challenge_route(),
            RouteSpec::html("<html><body><p>resumed after attempt two</p></body></html>"),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "attempt-one-cookie",
        host,
        true,
        "/",
        false,
        false,
    )])));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "attempt-two-cookie",
        host,
        true,
        "/",
        false,
        false,
    )])));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-attempt2");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    let first = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(first.attempt, 1);
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    let awaiting = handle.snapshot().await.expect("awaiting attempt 2");
    assert_eq!(awaiting.state, RunState::AwaitingVerification);
    assert_eq!(
        awaiting.pending_verification,
        Some(PendingVerification {
            host: host.to_owned(),
            origin: origin_of(&root_url),
            attempt: 2,
            reason: VerificationReason::Challenge,
        })
    );
    // Retry of attempt one did not emit a resolution; escalation stays pending.
    assert!(resolutions(&events).is_empty());

    handle.begin_verification().await.expect("begin 2");
    handle.complete_verification().await.expect("complete 2");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(fixture.request_count("/start"), 3);
    let state = origin_state(&run_dir, &origin_of(&root_url)).expect("origin state");
    assert_eq!(
        state.consecutive_attempts, 0,
        "successful retry resets consecutive challenged attempts"
    );
    assert!(!state.browser_only);
}

#[tokio::test]
async fn second_failed_http_retry_moves_origin_to_browser_only_and_uses_gateway_fetch() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-browseronly.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_route(host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "bo-cookie-one",
        host,
        true,
        "/",
        false,
        false,
    )])));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "bo-cookie-two",
        host,
        true,
        "/",
        false,
        false,
    )])));
    gateway.set_page(
        &root_url,
        FakePage::dom("<html><body><p>browser only rendered page</p></body></html>"),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-browseronly");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    handle.begin_verification().await.expect("begin 2");
    handle.complete_verification().await.expect("complete 2");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::BrowserOnly,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.pending_verification, None);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(
        fixture.request_count("/start"),
        3,
        "three HTTP attempts only"
    );
    assert!(
        gateway.render_calls().iter().any(|url| url == &root_url),
        "triggering page fetched through gateway render path: {:?}",
        gateway.render_calls()
    );
    let state = origin_state(&run_dir, &origin_of(&root_url)).expect("origin state");
    assert!(state.browser_only);
    assert!(!state.blocked_challenge);
    assert!(
        resolutions(&events)
            .iter()
            .any(|(_, outcome)| *outcome == VerificationOutcome::BrowserOnly)
    );
}

#[tokio::test]
async fn browser_only_challenge_blocks_origin_skips_queued_and_other_host_completes() {
    let fixture = FixtureServer::start().await;
    let root_host = "root.stage4block.test";
    let blocked_host = "blocked.stage4block.test";
    let other_host = "other.stage4block.test";
    let root_url = base_url(&fixture, root_host, "/");
    let blocked_url = base_url(&fixture, blocked_host, "/challenge");
    let blocked_second = base_url(&fixture, blocked_host, "/second");
    let other_url = base_url(&fixture, other_host, "/ok");
    fixture.set_page(
        root_host,
        "/",
        &format!(
            "<html><body><a href=\"{blocked_url}\">blocked</a><a href=\"{blocked_second}\">second</a><a href=\"{other_url}\">other</a></body></html>"
        ),
    );
    fixture.set_route(blocked_host, "/challenge", challenge_route());
    fixture.set_route(
        blocked_host,
        "/second",
        RouteSpec::html("<html><body>second</body></html>"),
    );
    fixture.set_page(other_host, "/ok", "<html><body>other host ok</body></html>");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "block-one",
        blocked_host,
        true,
        "/",
        false,
        false,
    )])));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "block-two",
        blocked_host,
        true,
        "/",
        false,
        false,
    )])));
    gateway.set_page(
        &blocked_url,
        FakePage::dom("<html><head><title>Just a moment...</title></head><body>verify you are human</body></html>"),
    );
    register_gateway("stage4block.test", &gateway);
    let temp = TempDir::new("stage4-block-origin");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    handle.begin_verification().await.expect("begin 2");
    handle.complete_verification().await.expect("complete 2");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Blocked,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.pending_verification, None);
    assert_eq!(fixture.request_count("/ok"), 1, "other host must complete");
    assert_eq!(fixture.request_count("/second"), 0);
    let rows = read_url_rows(&run_dir);
    let blocked_rows: Vec<_> = rows
        .iter()
        .filter(|(url, _, _)| url.contains(blocked_host))
        .collect();
    assert!(!blocked_rows.is_empty());
    for (url, state, reason) in blocked_rows {
        assert_eq!(state, "skipped", "{url}");
        assert_eq!(reason.as_deref(), Some("blocked_challenge"), "{url}");
    }
    let other_row = rows
        .iter()
        .find(|(url, _, _)| url == &other_url)
        .expect("other row");
    assert_eq!(other_row.1, "done");
    let blocked_state = origin_state(&run_dir, &origin_of(&blocked_url)).expect("blocked state");
    assert!(blocked_state.blocked_challenge);
    assert!(
        resolutions(&events)
            .iter()
            .any(|(_, outcome)| *outcome == VerificationOutcome::Blocked)
    );
}

#[tokio::test]
async fn browser_only_top_level_external_redirect_records_redirect_and_never_fetches() {
    let fixture = FixtureServer::start().await;
    let host = "stage4ext.test";
    let external = "external.stage4ext-target.test";
    let root_url = base_url(&fixture, host, "/start");
    let target = base_url(&fixture, external, "/landing");
    fixture.set_route(host, "/start", challenge_route());
    fixture.set_page(
        external,
        "/landing",
        "<html><body>should never be fetched</body></html>",
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    for value in ["ext-one", "ext-two"] {
        gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
            "clearance",
            value,
            host,
            true,
            "/",
            false,
            false,
        )])));
    }
    gateway.set_page(&root_url, FakePage::dom("").with_redirect(&target));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-browseronly-external");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    handle.begin_verification().await.expect("begin 2");
    handle.complete_verification().await.expect("complete 2");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::BrowserOnly,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(
        fixture.requests_for_host(external).is_empty(),
        "external redirect target must never be fetched"
    );
    assert!(
        gateway
            .blocked_requests()
            .iter()
            .any(|(url, reason)| url.contains(external) && reason == "out_of_scope"),
        "{:?}",
        gateway.blocked_requests()
    );
    let page = handle
        .links(LinkQuery::new(LinkClassification::External))
        .await
        .expect("external links");
    let redirect = page
        .items
        .iter()
        .find(|row| row.target_url == target && row.kind == LinkKind::Redirect)
        .expect("external redirect row");
    assert_eq!(redirect.source_url, root_url);
    assert_eq!(redirect.anchor_text, "");
}

#[tokio::test]
async fn browser_only_top_level_excluded_redirect_records_redirect_in_excluded_output() {
    let fixture = FixtureServer::start().await;
    let root_host = "www.stage4exclredirect.test";
    let excluded_host = "excluded.stage4exclredirect.test";
    let root_url = base_url(&fixture, root_host, "/start");
    let target = base_url(&fixture, excluded_host, "/landing");
    fixture.set_route(root_host, "/start", challenge_route());
    fixture.set_page(
        excluded_host,
        "/landing",
        "<html><body>excluded target</body></html>",
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    for value in ["excl-one", "excl-two"] {
        gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
            "clearance",
            value,
            root_host,
            true,
            "/",
            false,
            false,
        )])));
    }
    gateway.set_page(&root_url, FakePage::dom("").with_redirect(&target));
    register_gateway("stage4exclredirect.test", &gateway);
    let temp = TempDir::new("stage4-browseronly-excluded");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle
        .exclude_subdomain(excluded_host)
        .await
        .expect("exclude target host");
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    handle.begin_verification().await.expect("begin 2");
    handle.complete_verification().await.expect("complete 2");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::BrowserOnly,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(
        fixture.requests_for_host(excluded_host).is_empty(),
        "excluded redirect target must never be fetched"
    );
    assert!(
        gateway
            .blocked_requests()
            .iter()
            .any(|(url, reason)| url.contains(excluded_host) && reason == "excluded_host"),
        "{:?}",
        gateway.blocked_requests()
    );
    let page = handle
        .links(LinkQuery::new(LinkClassification::Excluded))
        .await
        .expect("excluded links");
    let redirect = page
        .items
        .iter()
        .find(|row| row.target_url == target && row.kind == LinkKind::Redirect)
        .expect("excluded redirect row");
    assert_eq!(redirect.source_url, root_url);
    assert!(
        !fs::read_to_string(run_dir.join("links/excluded.csv"))
            .expect("excluded csv")
            .is_empty()
    );
}

#[tokio::test]
async fn skip_verification_closes_browser_blocks_origin_and_resumes_other_hosts() {
    let fixture = FixtureServer::start().await;
    let root_host = "root.stage4skip.test";
    let blocked_host = "blocked.stage4skip.test";
    let other_host = "other.stage4skip.test";
    let root_url = base_url(&fixture, root_host, "/");
    let blocked_url = base_url(&fixture, blocked_host, "/challenge");
    let blocked_second = base_url(&fixture, blocked_host, "/second");
    let other_url = base_url(&fixture, other_host, "/ok");
    fixture.set_page(
        root_host,
        "/",
        &format!(
            "<html><body><a href=\"{blocked_url}\">blocked</a><a href=\"{blocked_second}\">second</a><a href=\"{other_url}\">other</a></body></html>"
        ),
    );
    fixture.set_route(blocked_host, "/challenge", challenge_route());
    fixture.set_route(
        blocked_host,
        "/second",
        RouteSpec::html("<html><body>second</body></html>"),
    );
    fixture.set_page(other_host, "/ok", "<html><body>other ok</body></html>");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway("stage4skip.test", &gateway);
    let temp = TempDir::new("stage4-skip");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    handle.skip_verification().await.expect("skip");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Skipped,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.pending_verification, None);
    assert_eq!(gateway.close_verification_calls(), 1);
    let gateway_events = gateway.events();
    let launch = gateway_events
        .iter()
        .position(|event| event == "launch_verification")
        .expect("launch");
    let close = gateway_events
        .iter()
        .position(|event| event == "close_verification")
        .expect("close");
    assert!(launch < close);
    assert_eq!(fixture.request_count("/ok"), 1);
    assert_eq!(fixture.request_count("/second"), 0);
    let rows = read_url_rows(&run_dir);
    let blocked_rows: Vec<_> = rows
        .iter()
        .filter(|(url, _, _)| url.contains(blocked_host))
        .collect();
    assert!(!blocked_rows.is_empty());
    for (url, state, reason) in blocked_rows {
        assert_eq!(state, "skipped", "{url}");
        assert_eq!(reason.as_deref(), Some("blocked_challenge"), "{url}");
    }
    let state = origin_state(&run_dir, &origin_of(&blocked_url)).expect("origin state");
    assert!(state.blocked_challenge);
    assert_eq!(read_manifest(&run_dir).counts.blocked_challenges, 2);
}

#[tokio::test]
async fn imported_cookie_is_host_only_and_harvest_replaces_same_name_without_leaks() {
    let fixture = FixtureServer::start().await;
    let host = "root.stage4cookies.test";
    let sub_host = "sub.stage4cookies.test";
    let root_url = base_url(&fixture, host, "/start");
    let sub_url = base_url(&fixture, sub_host, "/page");
    let imported_canary = "imported-cookie-canary-5511";
    let harvested_canary = "harvested-cookie-canary-7722";
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html(&format!(
                "<html><body><p>resumed cookie page</p><a href=\"{sub_url}\">sub</a></body></html>"
            )),
        ],
    );
    fixture.set_page(sub_host, "/page", "<html><body>sub page</body></html>");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "session",
        harvested_canary,
        host,
        true,
        "/",
        false,
        true,
    )])));
    register_gateway("stage4cookies.test", &gateway);
    let temp = TempDir::new("stage4-cookie");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.save_raw_responses = true;
    spec.mirror_site = true;
    let secrets = RunSecrets {
        imported_cookie_header: Some(format!("session={imported_canary}; theme=dark; extras=1")),
    };
    let (handle, mut rx) = start_run(&run_dir, spec, secrets).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    let first_requests = fixture.requests_for_host(host);
    assert_eq!(first_requests.len(), 1);
    let first_cookie = first_requests[0].cookie.as_deref().unwrap_or_default();
    assert!(
        first_cookie.contains(&format!("session={imported_canary}")),
        "{first_cookie}"
    );
    assert!(first_cookie.contains("theme=dark"));
    handle.begin_verification().await.expect("begin");
    handle.complete_verification().await.expect("complete");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let host_requests = fixture.requests_for_host(host);
    assert_eq!(host_requests.len(), 2);
    let retry_cookie = host_requests[1].cookie.as_deref().unwrap_or_default();
    assert!(
        retry_cookie.contains(&format!("session={harvested_canary}")),
        "harvested cookie must win over same-name imported cookie: {retry_cookie}"
    );
    assert!(
        !retry_cookie.contains(imported_canary),
        "imported same-name cookie must be replaced: {retry_cookie}"
    );
    assert!(
        retry_cookie.contains("theme=dark"),
        "non-colliding imported cookie remains: {retry_cookie}"
    );
    let sub_requests = fixture.requests_for_host(sub_host);
    assert_eq!(sub_requests.len(), 1);
    assert_eq!(
        sub_requests[0].cookie, None,
        "imported cookie is host-only for the start host"
    );

    let manifest = read_manifest(&run_dir);
    assert!(!manifest.files.is_empty(), "raw and mirror artifacts saved");
    drain_events(&mut rx, &mut events);
    let event_debug = format!("{events:?}");
    let snapshot_debug = format!("{snapshot:?}");
    let log_text = fs::read_to_string(run_dir.join("logs/run.log")).expect("run.log");
    let manifest_text = fs::read_to_string(run_dir.join("run.json")).expect("run.json");
    let logs_debug = format!("{:?}", handle.logs(None, 500).await.expect("logs"));
    for canary in [imported_canary, harvested_canary] {
        assert!(!event_debug.contains(canary), "event debug leaked secret");
        assert!(
            !snapshot_debug.contains(canary),
            "snapshot debug leaked secret"
        );
        assert!(!log_text.contains(canary), "run.log leaked secret");
        assert!(!manifest_text.contains(canary), "run.json leaked secret");
        assert!(!logs_debug.contains(canary), "log query leaked secret");
        assert_canary_absent_from_bytes(&run_dir, canary);
    }
    let reader = RunReader::open(&run_dir).expect("reader");
    assert!(!format!("{:?}", reader.snapshot().expect("snapshot")).contains(imported_canary));
    assert!(!format!("{:?}", reader.config().expect("config")).contains(harvested_canary));
    let error_debug = format!(
        "{:?}",
        CrawlError::Verification {
            message: "sanitized verification error".to_owned(),
        }
    );
    assert!(!error_debug.contains(imported_canary));
}

struct HookReleaseGuard(Arc<AtomicBool>);

impl Drop for HookReleaseGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_ttl_expiry_reharvests_profile_before_http_and_challenge_restarts_at_attempt_one() {
    let fixture = FixtureServer::start().await;
    let host = "stage4ttl.test";
    let root_url = base_url(&fixture, host, "/start");
    let next_url = base_url(&fixture, host, "/next");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html(&format!(
                "<html><body><p>first resumed page</p><a href=\"{next_url}\">next</a></body></html>"
            )),
        ],
    );
    fixture.set_sequence(
        host,
        "/next",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body><p>next page ok</p></body></html>"),
        ],
    );
    let initial_cookie = "initial-harvest-cookie-8811";
    let refreshed_cookie = "refreshed-profile-cookie-9922";
    let retry_cookie = "second-clearance-cookie-7733";
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "session",
        initial_cookie,
        host,
        true,
        "/",
        false,
        true,
    )])));
    gateway.push_profile_harvest(Ok(snapshot(vec![cookie(
        "session",
        refreshed_cookie,
        host,
        true,
        "/",
        false,
        true,
    )])));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "session",
        retry_cookie,
        host,
        true,
        "/",
        false,
        true,
    )])));
    register_gateway(host, &gateway);
    let clock = multicrawler_crawler::set_test_clock(host, "2026-12-16T00:00:00.000Z");
    let temp = TempDir::new("stage4-ttl");
    let run_dir = temp.run_dir("run");
    let target = run_dir.display().to_string();
    let claims = Arc::new(AtomicUsize::new(0));
    let blocked = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let hook_claims = Arc::clone(&claims);
    let hook_blocked = Arc::clone(&blocked);
    let hook_release = Arc::clone(&release);
    let hook_target = target.clone();
    let _hook = install_test_hook(Arc::new(move |point, context| {
        if point == "claim"
            && context == hook_target
            && hook_claims.fetch_add(1, Ordering::SeqCst) == 1
        {
            hook_blocked.store(true, Ordering::SeqCst);
            while !hook_release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        TestHookAction::Continue
    }));
    let _release_guard = HookReleaseGuard(Arc::clone(&release));
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 1;
    spec.request_delay_ms = 600;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    clock.advance(Duration::from_millis(700));
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let state = origin_state(&run_dir, &origin_of(&root_url)).expect("origin state");
    assert_eq!(state.consecutive_attempts, 0);
    assert_eq!(gateway.profile_harvest_calls(), 0);
    let block_deadline = Instant::now() + Duration::from_secs(5);
    while !blocked.load(Ordering::SeqCst) && Instant::now() < block_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(blocked.load(Ordering::SeqCst), "next claim was not held");
    assert_eq!(fixture.request_count("/next"), 0);

    clock.advance(Duration::from_secs(16 * 60));
    release.store(true, Ordering::SeqCst);
    collect_until(&mut rx, &mut events, Duration::from_secs(8), |events| {
        required_attempts(events).len() >= 2
    })
    .await;
    let required = events
        .iter()
        .rev()
        .find_map(|event| match event {
            RunEvent::VerificationRequired { pending, .. } => Some(pending.clone()),
            _ => None,
        })
        .expect("second verification_required");
    assert_eq!(
        required.attempt, 1,
        "challenged request after TTL re-harvest restarts verification at attempt 1"
    );
    assert_eq!(required.reason, VerificationReason::Challenge);
    assert_eq!(required.host, host);
    assert!(
        gateway.profile_harvest_calls() >= 1,
        "headless profile re-harvest must run before the HTTP request"
    );
    assert!(
        gateway
            .events()
            .iter()
            .any(|event| event.starts_with("harvest_profile:")),
        "{:?}",
        gateway.events()
    );
    let next_requests = fixture
        .requests_for_host(host)
        .into_iter()
        .filter(|request| request.path == "/next")
        .collect::<Vec<_>>();
    assert_eq!(next_requests.len(), 1);
    let next_cookie = next_requests[0].cookie.as_deref().unwrap_or_default();
    assert!(
        next_cookie.contains(&format!("session={refreshed_cookie}")),
        "HTTP request after TTL re-harvest must use refreshed profile cookie: {next_cookie}"
    );
    assert!(!next_cookie.contains(initial_cookie));

    clock.advance(Duration::from_millis(700));
    handle.begin_verification().await.expect("begin 2");
    handle.complete_verification().await.expect("complete 2");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
    assert_eq!(fixture.request_count("/next"), 2);
    let _ = clock;
}

#[tokio::test]
async fn session_ttl_rechecked_after_pacing_wait_reharvests_before_request() {
    let fixture = FixtureServer::start().await;
    let host = "stage4ttlpace.test";
    let root_url = base_url(&fixture, host, "/start");
    let next_url = base_url(&fixture, host, "/next");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html(&format!(
                "<html><body><p>root</p><a href=\"{next_url}\">next</a></body></html>"
            )),
        ],
    );
    fixture.set_page(host, "/next", "<html><body>next page</body></html>");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "session",
        "pace-initial-cookie",
        host,
        true,
        "/",
        false,
        true,
    )])));
    gateway.push_profile_harvest(Ok(snapshot(vec![cookie(
        "session",
        "pace-refreshed-cookie",
        host,
        true,
        "/",
        false,
        true,
    )])));
    register_gateway(host, &gateway);
    let clock = multicrawler_crawler::set_test_clock(host, "2026-12-16T00:00:00.000Z");
    let temp = TempDir::new("stage4-ttl-pacing");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.request_delay_ms = 2000;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    clock.advance(Duration::from_millis(2500));
    handle.begin_verification().await.expect("begin");
    handle.complete_verification().await.expect("complete");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open db");
    let claim_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let state: String = connection
            .query_row(
                "SELECT state FROM urls WHERE canonical_url = ?1",
                [&next_url],
                |row| row.get(0),
            )
            .expect("next row");
        if state == "in_flight" || Instant::now() >= claim_deadline {
            assert_eq!(state, "in_flight", "next URL should wait in pacing");
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(fixture.request_count("/next"), 0);
    assert_eq!(gateway.profile_harvest_calls(), 0);
    clock.advance(Duration::from_secs(16 * 60));
    let snapshot = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 2);
    assert!(gateway.profile_harvest_calls() >= 1);
    let next_requests: Vec<_> = fixture
        .requests_for_host(host)
        .into_iter()
        .filter(|request| request.path == "/next")
        .collect();
    assert_eq!(next_requests.len(), 1);
    let next_cookie = next_requests[0].cookie.as_deref().unwrap_or_default();
    assert!(
        next_cookie.contains("session=pace-refreshed-cookie"),
        "expired snapshot must be re-harvested before sending: {next_cookie}"
    );
    drop(connection);
}

#[tokio::test]
async fn verification_harvest_failure_emits_failed_keeps_pending_and_is_retryable() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-fail.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>resumed after retry</body></html>"),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Err(FakeSessionError::Failed));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "retry-clearance=value",
        host,
        true,
        "/",
        false,
        false,
    )])));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-harvest-fail");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    let error = handle
        .complete_verification()
        .await
        .expect_err("harvest failure surfaces error");
    assert!(matches!(error, CrawlError::Verification { .. }));
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Failed,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = handle.snapshot().await.expect("snapshot after failure");
    assert_eq!(snapshot.state, RunState::AwaitingVerification);
    assert_eq!(snapshot.pending_verification, Some(pending.clone()));
    assert_eq!(
        gateway.close_verification_calls(),
        0,
        "harvest failure does not close"
    );
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot")
            .pending_verification,
        Some(pending)
    );

    handle
        .complete_verification()
        .await
        .expect("complete retry succeeds");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
    assert_eq!(final_snapshot.pending_verification, None);
    let resolutions = resolutions(&events);
    let failed_at = resolutions
        .iter()
        .position(|(_, outcome)| *outcome == VerificationOutcome::Failed)
        .expect("failed resolution");
    let resumed_at = resolutions
        .iter()
        .position(|(_, outcome)| *outcome == VerificationOutcome::Resumed)
        .expect("resumed resolution");
    assert!(failed_at < resumed_at);
}

#[tokio::test]
async fn verification_launch_failure_emits_failed_and_later_skip_succeeds() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-launch-fail.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_route(host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.fail_next_launch(1);
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-launch-fail");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    let error = handle
        .begin_verification()
        .await
        .expect_err("launch failure surfaces error");
    assert!(matches!(error, CrawlError::Verification { .. }));
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Failed,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = handle.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.state, RunState::AwaitingVerification);
    assert_eq!(snapshot.pending_verification, Some(pending));
    handle.begin_verification().await.expect("begin retry");
    assert_eq!(gateway.launch_calls().len(), 2);
    handle.skip_verification().await.expect("skip succeeds");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Skipped,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.state, RunState::CompletedWithErrors);
}

#[tokio::test]
async fn verification_close_failure_emits_failed_keeps_pending_and_is_retryable() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-close-fail.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>resumed after close retry</body></html>"),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "close-fail-cookie-one",
        host,
        true,
        "/",
        false,
        false,
    )])));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "close-fail-cookie-two",
        host,
        true,
        "/",
        false,
        false,
    )])));
    gateway.push_close_result(Err(FakeSessionError::Failed));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-close-fail");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    let error = handle
        .complete_verification()
        .await
        .expect_err("close failure surfaces error");
    assert!(matches!(error, CrawlError::Verification { .. }));
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Failed,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = handle
        .snapshot()
        .await
        .expect("snapshot after close failure");
    assert_eq!(snapshot.state, RunState::AwaitingVerification);
    assert_eq!(snapshot.pending_verification, Some(pending));
    assert_eq!(gateway.close_verification_calls(), 1);
    assert!(
        !gateway.is_open(),
        "close failure consumes the visible session"
    );
    handle
        .begin_verification()
        .await
        .expect("begin relaunches after close failure");
    assert_eq!(gateway.launch_calls().len(), 2);
    handle
        .complete_verification()
        .await
        .expect("retry complete succeeds");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
    assert_eq!(gateway.close_verification_calls(), 2);
}

#[tokio::test]
async fn fallback_disabled_skips_blocked_challenge_without_verification_or_browser() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-off.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_route(host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-fallback-off");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.browser_fallback_enabled = false;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.pending_verification, None);
    assert_eq!(snapshot.progress.skipped, 1);
    let mut events = Vec::new();
    drain_events(&mut rx, &mut events);
    assert!(
        !events.iter().any(|event| matches!(
            event,
            RunEvent::VerificationRequired { .. } | RunEvent::VerificationResolved { .. }
        )),
        "fallback off must never emit verification events: {events:?}"
    );
    assert!(
        gateway.events().is_empty(),
        "fallback off must never touch a browser: {:?}",
        gateway.events()
    );
    let rows = read_url_rows(&run_dir);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, "skipped");
    assert_eq!(rows[0].2.as_deref(), Some("blocked_challenge"));
    assert_eq!(read_manifest(&run_dir).counts.blocked_challenges, 1);
    let logs = read_logs(&handle).await;
    assert!(
        logs.iter()
            .any(|message| message.contains("Challenge detected for")
                && message.contains(&root_url)
                && message.contains("cf-mitigated")),
        "{logs:?}"
    );
    assert!(
        logs.iter().any(|message| message
            .to_ascii_lowercase()
            .contains("browser fallback disabled")),
        "{logs:?}"
    );
}

#[tokio::test]
async fn excluding_pending_host_closes_browser_clears_pending_and_finalizes() {
    let fixture = FixtureServer::start().await;
    let root_host = "root.stage4exclude.test";
    let blocked_host = "blocked.stage4exclude.test";
    let other_host = "other.stage4exclude.test";
    let root_url = base_url(&fixture, root_host, "/");
    let blocked_url = base_url(&fixture, blocked_host, "/challenge");
    let other_url = base_url(&fixture, other_host, "/ok");
    fixture.set_page(
        root_host,
        "/",
        &format!(
            "<html><body><a href=\"{blocked_url}\">blocked</a><a href=\"{other_url}\">other</a></body></html>"
        ),
    );
    fixture.set_route(blocked_host, "/challenge", challenge_route());
    fixture.set_page(other_host, "/ok", "<html><body>other ok</body></html>");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway("stage4exclude.test", &gateway);
    let temp = TempDir::new("stage4-exclude-pending");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(pending.host, blocked_host);
    handle.begin_verification().await.expect("begin");
    assert_eq!(gateway.launch_calls().len(), 1);
    let record = handle
        .exclude_subdomain(blocked_host)
        .await
        .expect("exclude pending host");
    assert!(!record.is_root);
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Skipped,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.pending_verification, None);
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot")
            .pending_verification,
        None
    );
    assert_eq!(gateway.close_verification_calls(), 1);
    assert_eq!(fixture.request_count("/ok"), 1);
    let rows = read_url_rows(&run_dir);
    let blocked_row = rows
        .iter()
        .find(|(url, _, _)| url == &blocked_url)
        .expect("blocked row");
    assert_eq!(blocked_row.1, "excluded");
}

#[tokio::test]
async fn upgrading_v4_database_to_v5_preserves_data_and_creates_strict_state_tables() {
    let temp = TempDir::new("stage4-migrate-v4");
    let run_dir = temp.run_dir("run");
    let spec = spec_for("https://migrate.example.com/");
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
            .append_log(multicrawler_crawler::LogLevel::Info, "pre-v5 log")
            .await
            .expect("log");
        store
            .set_origin_verification(
                OriginVerificationState {
                    origin: "https://migrate.example.com".to_owned(),
                    host: "migrate.example.com".to_owned(),
                    consecutive_attempts: 2,
                    browser_only: true,
                    blocked_challenge: false,
                },
                "2026-12-16T00:00:01.000Z",
            )
            .await
            .expect("origin state");
        store
            .set_session_metadata(SessionMetadata {
                harvested_at: Some("2026-12-16T00:00:02.000Z".to_owned()),
                user_agent: Some("FixtureUA/1.0".to_owned()),
            })
            .await
            .expect("session metadata");
        store
            .set_pending_verification(Some(PendingVerification {
                host: "migrate.example.com".to_owned(),
                origin: "https://migrate.example.com".to_owned(),
                attempt: 2,
                reason: VerificationReason::Login,
            }))
            .await
            .expect("pending verification before downgrade");
    }
    {
        let connection = rusqlite::Connection::open(run_dir.join("run.db")).expect("open");
        connection
            .execute_batch(
                "DROP TABLE origin_verification;
                 DROP TABLE session_state;
                 ALTER TABLE run DROP COLUMN pending_trigger_url_key;
                 ALTER TABLE run DROP COLUMN pending_trigger_url;
                 PRAGMA user_version = 4;",
            )
            .expect("downgrade to v4 shape");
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
    let run = upgraded.load_run().expect("run preserved");
    assert_eq!(run.run_id, spec.run_id.clone().expect("run id"));
    let logs = upgraded.list_logs(None, 20).expect("logs preserved");
    assert!(logs.items.iter().any(|entry| entry.message == "pre-v5 log"));
    upgraded
        .write(|connection| {
            let mut statement =
                connection
                    .prepare("PRAGMA table_list")
                    .map_err(|error| CrawlError::Storage {
                        path: None,
                        message: error.to_string(),
                    })?;
            let tables: Vec<(String, i64)> = statement
                .query_map([], |row| Ok((row.get(1)?, row.get(5)?)))
                .map_err(|error| CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            for name in ["origin_verification", "session_state"] {
                let found = tables
                    .iter()
                    .find(|(table, _)| table == name)
                    .unwrap_or_else(|| panic!("missing table {name}"));
                assert_eq!(found.1, 1, "{name} must be STRICT");
            }
            let session_rows: i64 = connection
                .query_row("SELECT COUNT(*) FROM session_state", [], |row| row.get(0))
                .map_err(|error| CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            assert_eq!(session_rows, 1);
            Ok(())
        })
        .await
        .expect("v5 tables");
    assert_eq!(
        upgraded
            .load_origin_verification("https://migrate.example.com")
            .expect("origin state"),
        None,
        "new v5 state starts empty after upgrading v4"
    );
    assert_eq!(
        upgraded.session_metadata().expect("session metadata"),
        SessionMetadata::default()
    );
    let migrated_pending = PendingVerification {
        host: "migrate.example.com".to_owned(),
        origin: "https://migrate.example.com".to_owned(),
        attempt: 2,
        reason: VerificationReason::Login,
    };
    assert_eq!(
        upgraded.load_run().expect("run").pending_verification,
        Some(migrated_pending.clone()),
        "v4 pending_verification_json must survive the v5 migration"
    );
    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(
        reader.snapshot().expect("snapshot").pending_verification,
        Some(migrated_pending)
    );
}

#[tokio::test]
async fn asset_verification_retry_exhaustion_resolves_retry_and_leaves_no_pending() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-asset-exhaust.test";
    let root_url = base_url(&fixture, host, "/");
    let asset_url = base_url(&fixture, host, "/asset.png");
    fixture.set_page(
        host,
        "/",
        "<html><body><img src=\"/asset.png\"><p>asset page</p></body></html>",
    );
    fixture.set_sequence(
        host,
        "/asset.png",
        vec![
            challenge_route(),
            RouteSpec::empty(500),
            RouteSpec::empty(500),
            RouteSpec::empty(500),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "asset-exhaust-cookie",
        host,
        true,
        "/",
        false,
        false,
    )])));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-asset-exhaust");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.mirror_site = true;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    tokio::time::timeout(Duration::from_secs(8), handle.complete_verification())
        .await
        .expect("complete must not hang on asset retry exhaustion")
        .expect("asset retry exhaustion resolves cleanly");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::BrowserOnly,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert!(
        matches!(
            final_snapshot.state,
            RunState::Completed | RunState::CompletedWithErrors
        ),
        "unexpected terminal state {:?}",
        final_snapshot.state
    );
    assert_eq!(final_snapshot.pending_verification, None);
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot")
            .pending_verification,
        None
    );
    let rows = read_url_rows(&run_dir);
    let asset_row = rows
        .iter()
        .find(|(url, _, _)| url == &asset_url)
        .expect("asset row");
    assert_eq!(asset_row.1, "skipped");
    assert_eq!(asset_row.2.as_deref(), Some("browser_only_asset"));
    let state = origin_state(&run_dir, &origin_of(&asset_url)).expect("origin state");
    assert_eq!(state.consecutive_attempts, 2);
    assert!(state.browser_only);
    let logs = read_logs(&handle).await;
    assert!(
        !logs.iter().any(|message| {
            message.contains("HTTP retry succeeded") || message.contains("Verification resumed")
        }),
        "failed HTTP retry on an asset must not claim success: {logs:?}"
    );
}

#[tokio::test]
async fn exclude_during_retry_window_converges_and_clears_pending() {
    let fixture = FixtureServer::start().await;
    let root_host = "www.stage4retryexcl.test";
    let blocked_host = "blocked.stage4retryexcl.test";
    let root_url = base_url(&fixture, root_host, "/");
    let blocked_url = base_url(&fixture, blocked_host, "/slow");
    fixture.set_page(
        root_host,
        "/",
        &format!("<html><body><a href=\"{blocked_url}\">blocked</a></body></html>"),
    );
    fixture.set_sequence(
        blocked_host,
        "/slow",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>slow retry</body></html>").delay_ms(800),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "retry-exclude-cookie",
        blocked_host,
        true,
        "/",
        false,
        false,
    )])));
    register_gateway("stage4retryexcl.test", &gateway);
    let temp = TempDir::new("stage4-exclude-retry");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(pending.host, blocked_host);
    handle.begin_verification().await.expect("begin");
    let complete_handle = handle.clone();
    let complete_task = tokio::spawn(async move { complete_handle.complete_verification().await });
    wait_for_request_count(&fixture, "/slow", 2, Duration::from_secs(5)).await;
    let record = handle
        .exclude_subdomain(blocked_host)
        .await
        .expect("exclude during retry");
    assert!(!record.is_root);
    tokio::time::timeout(Duration::from_secs(5), complete_task)
        .await
        .expect("complete did not hang")
        .expect("complete task joined")
        .expect("complete returns cleanly after exclusion");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Skipped,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert!(snapshot.state.is_terminal());
    assert_eq!(snapshot.pending_verification, None);
    let rows = read_url_rows(&run_dir);
    let blocked_row = rows
        .iter()
        .find(|(url, _, _)| url == &blocked_url)
        .expect("blocked row");
    assert_eq!(blocked_row.1, "excluded");
}

#[tokio::test]
async fn cancel_during_retry_window_clears_pending_and_cancels() {
    let fixture = FixtureServer::start().await;
    let host = "stage4retrycancel.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>slow retry</body></html>").delay_ms(800),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "retry-cancel-cookie",
        host,
        true,
        "/",
        false,
        false,
    )])));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-cancel-retry");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    let complete_handle = handle.clone();
    let complete_task = tokio::spawn(async move { complete_handle.complete_verification().await });
    wait_for_request_count(&fixture, "/start", 2, Duration::from_secs(5)).await;
    let cancelled = tokio::time::timeout(Duration::from_secs(5), handle.cancel())
        .await
        .expect("cancel did not hang")
        .expect("cancel result");
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert_eq!(cancelled.pending_verification, None);
    tokio::time::timeout(Duration::from_secs(5), complete_task)
        .await
        .expect("complete did not hang after cancel")
        .expect("complete task joined")
        .expect("complete returns after cancel");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Skipped,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot")
            .pending_verification,
        None,
        "cancelled terminal run must not keep a pending record"
    );
}

#[tokio::test]
async fn concurrent_skip_during_retry_is_rejected_without_hanging() {
    let fixture = FixtureServer::start().await;
    let host = "stage4concurrent1.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>resumed concurrent</body></html>").delay_ms(600),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "concurrent-cookie-one",
        host,
        true,
        "/",
        false,
        false,
    )])));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-concurrent-skip");
    let (handle, mut rx) = start_run(
        &temp.run_dir("run"),
        spec_for(&root_url),
        RunSecrets::default(),
    )
    .await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    let complete_handle = handle.clone();
    let complete_task = tokio::spawn(async move { complete_handle.complete_verification().await });
    wait_for_request_count(&fixture, "/start", 2, Duration::from_secs(5)).await;
    let skip_result = tokio::time::timeout(Duration::from_secs(5), handle.skip_verification())
        .await
        .expect("skip must not hang")
        .expect_err("stale skip during retry must be rejected");
    assert!(
        matches!(skip_result, CrawlError::InvalidStateTransition { .. }),
        "{skip_result:?}"
    );
    tokio::time::timeout(Duration::from_secs(5), complete_task)
        .await
        .expect("complete did not hang")
        .expect("complete task joined")
        .expect("complete succeeded");
    let final_snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
    assert_eq!(final_snapshot.pending_verification, None);
}

#[tokio::test]
async fn concurrent_begin_and_double_complete_during_retry_are_rejected_without_hanging() {
    let fixture = FixtureServer::start().await;
    let host = "stage4concurrent2.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>resumed double</body></html>").delay_ms(600),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "concurrent-cookie-two",
        host,
        true,
        "/",
        false,
        false,
    )])));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-concurrent-begin");
    let (handle, mut rx) = start_run(
        &temp.run_dir("run"),
        spec_for(&root_url),
        RunSecrets::default(),
    )
    .await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    let complete_handle = handle.clone();
    let complete_task = tokio::spawn(async move { complete_handle.complete_verification().await });
    wait_for_request_count(&fixture, "/start", 2, Duration::from_secs(5)).await;
    let begin_result = tokio::time::timeout(Duration::from_secs(5), handle.begin_verification())
        .await
        .expect("concurrent begin must not hang")
        .expect_err("concurrent begin during retry must be rejected");
    assert!(
        matches!(begin_result, CrawlError::InvalidStateTransition { .. }),
        "{begin_result:?}"
    );
    let second_complete =
        tokio::time::timeout(Duration::from_secs(5), handle.complete_verification())
            .await
            .expect("double complete must not hang")
            .expect_err("double complete during retry must be rejected");
    assert!(
        matches!(second_complete, CrawlError::InvalidStateTransition { .. }),
        "{second_complete:?}"
    );
    tokio::time::timeout(Duration::from_secs(5), complete_task)
        .await
        .expect("complete did not hang")
        .expect("complete task joined")
        .expect("complete succeeded");
    let final_snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
    assert_eq!(final_snapshot.pending_verification, None);
}

#[tokio::test]
async fn stale_command_after_attempt_change_is_rejected() {
    let fixture = FixtureServer::start().await;
    let host = "stage4concurrent3.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_sequence(
        host,
        "/start",
        vec![
            challenge_route(),
            challenge_route().delay_ms(600),
            RouteSpec::html("<html><body>resumed attempt two</body></html>"),
        ],
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    for value in ["stale-one", "stale-two"] {
        gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
            "clearance",
            value,
            host,
            true,
            "/",
            false,
            false,
        )])));
    }
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-stale-attempt");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin 1");
    let complete_handle = handle.clone();
    let complete_task = tokio::spawn(async move { complete_handle.complete_verification().await });
    wait_for_request_count(&fixture, "/start", 2, Duration::from_secs(5)).await;
    let stale_skip = tokio::time::timeout(Duration::from_secs(5), handle.skip_verification())
        .await
        .expect("stale skip must not hang")
        .expect_err("skip for attempt one must be rejected after attempt two starts");
    assert!(
        matches!(stale_skip, CrawlError::InvalidStateTransition { .. }),
        "{stale_skip:?}"
    );
    tokio::time::timeout(Duration::from_secs(5), complete_task)
        .await
        .expect("complete 1 did not hang")
        .expect("complete task joined")
        .expect("complete 1 returns after escalation");
    let awaiting = handle.snapshot().await.expect("awaiting attempt 2");
    assert_eq!(awaiting.state, RunState::AwaitingVerification);
    assert_eq!(awaiting.pending_verification.expect("pending").attempt, 2);
    assert!(
        !resolutions(&events)
            .iter()
            .any(|(_, outcome)| *outcome == VerificationOutcome::Skipped),
        "stale skip must not apply: {:?}",
        resolutions(&events)
    );
    handle.begin_verification().await.expect("begin 2");
    handle.complete_verification().await.expect("complete 2");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
}

#[tokio::test]
async fn browser_only_200_page_with_login_modal_and_captcha_script_is_not_blocked() {
    let fixture = FixtureServer::start().await;
    let host = "stage4m4ok.test";
    let root_url = base_url(&fixture, host, "/start");
    let next_url = base_url(&fixture, host, "/next");
    fixture.set_route(host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    for value in ["m4-one", "m4-two"] {
        gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
            "clearance",
            value,
            host,
            true,
            "/",
            false,
            false,
        )])));
    }
    let normal_dom = format!(
        r#"<html><head><title>Sign in</title>
        <script>var captcha = "captcha"; var text = "Just a moment";</script>
        </head><body>
        <h1>Normal page</h1>
        <div style="display:none" class="login-modal">
          <form><input type="password" name="password"><button>Sign in to continue</button></form>
        </div>
        <p>Visible article content for a normal 200 page with a link <a href="{next_url}">next</a>.</p>
        <script>document.body.insertAdjacentHTML('beforeend', 'verify you are human');</script>
        </body></html>"#
    );
    gateway.set_page(&root_url, FakePage::dom(&normal_dom).with_http_status(200));
    gateway.set_page(
        &next_url,
        FakePage::dom(
            "<html><head><title>Next page</title></head><body><p>Next content.</p></body></html>",
        )
        .with_http_status(200),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-m4-normal-200");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    handle.begin_verification().await.expect("begin 2");
    handle.complete_verification().await.expect("complete 2");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::BrowserOnly,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
    assert_eq!(final_snapshot.progress.done, 2);
    assert!(
        !resolutions(&events)
            .iter()
            .any(|(_, outcome)| *outcome == VerificationOutcome::Blocked),
        "normal 200 page must not be challenge-blocked: {:?}",
        resolutions(&events)
    );
    let state = origin_state(&run_dir, &origin_of(&root_url)).expect("origin state");
    assert!(state.browser_only);
    assert!(!state.blocked_challenge);
    assert!(gateway.render_calls().len() >= 2);
}

#[tokio::test]
async fn browser_only_403_status_and_mitigation_header_challenges_are_still_blocked() {
    let fixture = FixtureServer::start().await;
    let cases = [
        (
            "stage4m4status.test",
            FakePage::dom("<html><body>Access issue page</body></html>").with_http_status(403),
        ),
        (
            "stage4m4header.test",
            FakePage::dom("<html><body>Plain challenge body</body></html>")
                .with_http_status(200)
                .with_mitigation_header("cf-mitigated"),
        ),
    ];
    let temp = TempDir::new("stage4-m4-blocked");
    for (index, (host, page)) in cases.into_iter().enumerate() {
        let root_url = base_url(&fixture, host, "/start");
        fixture.set_route(host, "/start", challenge_route());
        let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
        for value in ["block-one", "block-two"] {
            gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
                "clearance",
                value,
                host,
                true,
                "/",
                false,
                false,
            )])));
        }
        gateway.set_page(&root_url, page);
        register_gateway(host, &gateway);
        let run_dir = temp.run_dir(&format!("run-{index}"));
        let (handle, mut rx) =
            start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
        let mut events = Vec::new();
        wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
        handle.begin_verification().await.expect("begin 1");
        handle.complete_verification().await.expect("complete 1");
        collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
            required_attempts(events) == vec![1, 2]
        })
        .await;
        handle.begin_verification().await.expect("begin 2");
        handle.complete_verification().await.expect("complete 2");
        wait_for_resolution(
            &mut rx,
            &mut events,
            VerificationOutcome::Blocked,
            Duration::from_secs(5),
        )
        .await;
        let final_snapshot = wait_run(&handle, Duration::from_secs(5)).await;
        assert_eq!(
            final_snapshot.state,
            RunState::CompletedWithErrors,
            "{host}"
        );
        assert_eq!(final_snapshot.pending_verification, None);
        let state = origin_state(&run_dir, &origin_of(&root_url)).expect("origin state");
        assert!(state.blocked_challenge, "{host}");
        assert!(fixture.request_count("/start") >= 3, "{host}");
    }
}

#[tokio::test]
async fn browser_only_asset_is_skipped_with_browser_only_asset_reason() {
    let fixture = FixtureServer::start().await;
    let host = "stage4assetbo.test";
    let root_url = base_url(&fixture, host, "/start");
    let asset_url = base_url(&fixture, host, "/asset.png");
    fixture.set_route(host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    for value in ["asset-one", "asset-two"] {
        gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
            "clearance",
            value,
            host,
            true,
            "/",
            false,
            false,
        )])));
    }
    gateway.set_page(
        &root_url,
        FakePage::dom(
            "<html><body><img src=\"/asset.png\"><p>browser only asset page</p></body></html>",
        )
        .with_http_status(200),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-browser-only-asset");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.mirror_site = true;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    handle.begin_verification().await.expect("begin 2");
    handle.complete_verification().await.expect("complete 2");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::BrowserOnly,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert!(final_snapshot.state.is_terminal());
    assert_eq!(final_snapshot.pending_verification, None);
    assert_eq!(fixture.request_count("/asset.png"), 0);
    let rows = read_url_rows(&run_dir);
    let asset_row = rows
        .iter()
        .find(|(url, _, _)| url == &asset_url)
        .expect("asset row");
    assert_eq!(asset_row.1, "skipped");
    assert_eq!(asset_row.2.as_deref(), Some("browser_only_asset"));
}

#[tokio::test]
async fn browser_only_cross_host_redirect_challenge_blocks_final_origin_and_host() {
    let fixture = FixtureServer::start().await;
    let root_host = "www.stage4l3.test";
    let left_host = "left.stage4l3.test";
    let final_host = "final.stage4l3.test";
    let root_url = base_url(&fixture, root_host, "/");
    let left_url = base_url(&fixture, left_host, "/start");
    let final_target = base_url(&fixture, final_host, "/challenge");
    let final_other = base_url(&fixture, final_host, "/other");
    fixture.set_page(
        root_host,
        "/",
        &format!(
            "<html><body><a href=\"{left_url}\">left</a><a href=\"{final_other}\">other</a></body></html>"
        ),
    );
    fixture.set_route(left_host, "/start", challenge_route());
    fixture.set_page(
        final_host,
        "/other",
        "<html><body>other final page</body></html>",
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    for value in ["l3-one", "l3-two"] {
        gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
            "clearance",
            value,
            left_host,
            true,
            "/",
            false,
            false,
        )])));
    }
    gateway.set_page(&left_url, FakePage::dom("").with_redirect(&final_target));
    gateway.set_page(
        &final_target,
        FakePage::dom("<html><body>Final challenge page</body></html>")
            .with_final_url(&final_target)
            .with_http_status(403),
    );
    register_gateway("stage4l3.test", &gateway);
    let temp = TempDir::new("stage4-l3-final-origin");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    handle.begin_verification().await.expect("begin 2");
    handle.complete_verification().await.expect("complete 2");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Blocked,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(final_snapshot.state, RunState::CompletedWithErrors);
    let final_state =
        origin_state(&run_dir, &origin_of(&final_target)).expect("final origin state");
    assert!(final_state.blocked_challenge);
    let left_state = origin_state(&run_dir, &origin_of(&left_url)).expect("left origin state");
    assert!(left_state.browser_only);
    assert!(!left_state.blocked_challenge);
    let blocked_resolution = events
        .iter()
        .find_map(|event| match event {
            RunEvent::VerificationResolved {
                host,
                outcome: VerificationOutcome::Blocked,
                ..
            } => Some(host.clone()),
            _ => None,
        })
        .expect("blocked resolution");
    assert_eq!(blocked_resolution, final_host);
    assert!(
        fixture.requests_for_host(final_host).is_empty(),
        "final host must not be fetched over HTTP"
    );
    let rows = read_url_rows(&run_dir);
    for url in [&left_url, &final_other] {
        let row = rows
            .iter()
            .find(|(seen, _, _)| seen == url)
            .unwrap_or_else(|| panic!("missing row {url}"));
        assert_eq!(row.1, "skipped", "{url}");
        assert_eq!(row.2.as_deref(), Some("blocked_challenge"), "{url}");
    }
}

#[tokio::test]
async fn slow_close_exclusion_waits_for_supervisor_acknowledgement() {
    let fixture = FixtureServer::start().await;
    let root_host = "root.stage4slowclose.test";
    let blocked_host = "blocked.stage4slowclose.test";
    let root_url = base_url(&fixture, root_host, "/");
    let blocked_url = base_url(&fixture, blocked_host, "/start");
    fixture.set_page(
        root_host,
        "/",
        &format!("<html><body><a href=\"{blocked_url}\">blocked</a></body></html>"),
    );
    fixture.set_route(blocked_host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.set_close_delay_ms(350);
    register_gateway("stage4slowclose.test", &gateway);
    let temp = TempDir::new("stage4-slow-close-exclude");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    let started = Instant::now();
    let record = handle
        .exclude_subdomain(blocked_host)
        .await
        .expect("exclude slow close");
    let elapsed = started.elapsed();
    assert!(!record.is_root);
    assert!(
        elapsed >= Duration::from_millis(250),
        "exclude_subdomain must wait for supervisor close convergence; elapsed {elapsed:?}"
    );
    let snapshot = handle.snapshot().await.expect("snapshot after exclusion");
    assert_ne!(snapshot.state, RunState::AwaitingVerification);
    assert_eq!(snapshot.pending_verification, None);
    assert_eq!(gateway.close_verification_calls(), 1);
    let final_snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
}

#[tokio::test]
async fn cancellation_while_awaiting_closes_browser_clears_pending_and_cancels() {
    let fixture = FixtureServer::start().await;
    let host = "stage4cancelawait.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_route(host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-cancel-await");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    assert!(gateway.is_open());
    let cancelled = tokio::time::timeout(Duration::from_secs(5), handle.cancel())
        .await
        .expect("cancel did not hang")
        .expect("cancel result");
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert_eq!(cancelled.pending_verification, None);
    assert_eq!(gateway.close_verification_calls(), 1);
    assert!(!gateway.is_open());
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot")
            .pending_verification,
        None
    );
}

#[tokio::test]
async fn verification_commands_reject_non_awaiting_states() {
    let fixture = FixtureServer::start().await;
    let host = "stage4statecheck.test";
    let root_url = base_url(&fixture, host, "/slow");
    fixture.set_route(
        host,
        "/slow",
        RouteSpec::html("<html><body>slow page</body></html>").delay_ms(300),
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-state-check");
    let (handle, _rx) = start_run(
        &temp.run_dir("run"),
        spec_for(&root_url),
        RunSecrets::default(),
    )
    .await;
    wait_for_request_count(&fixture, "/slow", 1, Duration::from_secs(5)).await;
    for result in [
        handle.begin_verification().await,
        handle.complete_verification().await,
        handle.skip_verification().await,
    ] {
        let error = result.expect_err("running state rejects verification commands");
        assert!(
            matches!(error, CrawlError::InvalidStateTransition { .. }),
            "{error:?}"
        );
    }
    let completed = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(completed.state, RunState::Completed);
    for result in [
        handle.begin_verification().await,
        handle.complete_verification().await,
        handle.skip_verification().await,
    ] {
        let error = result.expect_err("terminal state rejects verification commands");
        assert!(
            matches!(error, CrawlError::InvalidStateTransition { .. }),
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn fake_gateway_validates_open_closed_and_profile_state() {
    let gateway = SessionGateway::new("FakeChrome/159.0.0");
    assert!(
        gateway.harvest_verification_session().await.is_err(),
        "harvest on closed gateway fails"
    );
    let request = VerificationBrowserRequest {
        url: url::Url::parse("https://fake-session.example.test/").unwrap(),
        profile_dir: PathBuf::from("C:/profiles/fake-session"),
        headful: true,
    };
    gateway
        .launch_verification_browser(request.clone())
        .await
        .expect("launch");
    assert!(gateway.is_open());
    assert_eq!(
        gateway.visible_profile().as_deref(),
        Some(Path::new("C:/profiles/fake-session"))
    );
    assert_eq!(gateway.launch_calls().len(), 1);
    gateway
        .launch_verification_browser(request.clone())
        .await
        .expect("idempotent launch");
    assert_eq!(gateway.launch_calls().len(), 1);
    gateway
        .harvest_verification_session()
        .await
        .expect("harvest while open");
    gateway.push_close_result(Err(FakeSessionError::Failed));
    let close_error = gateway
        .close_verification_browser()
        .await
        .expect_err("configured close failure");
    assert!(matches!(
        close_error,
        multicrawler_crawler::browser::BrowserRenderError::Failed(_)
    ));
    assert!(!gateway.is_open());
    assert!(gateway.visible_profile().is_none());
    assert!(
        gateway.harvest_verification_session().await.is_err(),
        "harvest after close failure fails cleanly"
    );
    gateway
        .launch_verification_browser(request.clone())
        .await
        .expect("relaunch");
    assert_eq!(gateway.launch_calls().len(), 2);
    assert!(gateway.is_open());
    let profile_harvest = ProfileHarvestRequest {
        profile_dir: request.profile_dir.clone(),
    };
    assert!(
        gateway
            .harvest_profile_session(profile_harvest.clone())
            .await
            .is_err(),
        "profile harvest rejected while visible browser is open"
    );
    gateway.close_verification_browser().await.expect("close");
    assert!(gateway.visible_profile().is_none());
    gateway
        .harvest_profile_session(profile_harvest)
        .await
        .expect("profile harvest after close");
}

#[tokio::test]
async fn short_cookie_secrets_are_redacted_in_store_logs_and_errors() {
    let temp = TempDir::new("stage4-short-redaction");
    let run_dir = temp.run_dir("run");
    let spec = spec_for("https://redact-short.example.test/");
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
    store.set_redaction_secrets(&RunSecrets {
        imported_cookie_header: Some("sid=ab; flag=x".to_owned()),
    });
    store.add_short_redaction_values(vec!["cd".to_owned()]);
    store
        .append_log(
            LogLevel::Info,
            "Cookie: sid=ab\nsecret value ab leaked\nrequest token sid=ab\nharvest secret cd\nnormal alphabet message",
        )
        .await
        .expect("append log");
    store
        .set_state(
            RunState::Paused,
            Some(PauseReason::User),
            Some("error secret value ab leaked".to_owned()),
            "2026-12-16T00:00:01.000Z",
        )
        .await
        .expect("set state");
    let logs = store.list_logs(None, 20).expect("logs");
    let message = &logs.items[0].message;
    assert!(!message.contains("sid=ab"), "{message}");
    assert!(!message.contains("secret value ab"), "{message}");
    assert!(!message.contains("secret cd"), "{message}");
    assert!(message.contains("normal alphabet message"), "{message}");
    let error_summary = store
        .load_run()
        .expect("run")
        .error_summary
        .expect("error summary");
    assert!(!error_summary.contains("ab"), "{error_summary}");
    assert!(!format!("{logs:?}").contains("sid=ab"));
}

#[tokio::test]
async fn other_worker_completion_does_not_clear_verification_gate_or_dispatch() {
    let fixture = FixtureServer::start().await;
    let host = "stage4h1a.test";
    let root_url = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body>
                <a href="/challenge">challenge</a>
                <a href="/other">other</a>
                <a href="/third">third</a>
            </body></html>"#,
    );
    fixture.set_sequence(
        host,
        "/challenge",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>challenge resolved</body></html>"),
        ],
    );
    fixture.set_route(
        host,
        "/other",
        RouteSpec::html("<html><body>other page</body></html>").delay_ms(150),
    );
    fixture.set_page(host, "/third", "<html><body>third page</body></html>");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "h1a-cookie",
        host,
        true,
        "/",
        false,
        false,
    )])));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-h1a-gate");
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 2;
    let (handle, mut rx) = start_run(&temp.run_dir("run"), spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    tokio::time::sleep(Duration::from_millis(350)).await;
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert_eq!(fixture.request_count("/challenge"), 1);
    assert_eq!(fixture.request_count("/other"), 1);
    assert_eq!(
        fixture.request_count("/third"),
        0,
        "dispatcher must not claim new URLs while verification is awaiting or retrying"
    );
    let snapshot = handle.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.state, RunState::AwaitingVerification);
    assert!(snapshot.pending_verification.is_some());
    handle.begin_verification().await.expect("begin");
    handle.complete_verification().await.expect("complete");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let completed = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 4);
    assert_eq!(fixture.request_count("/third"), 1);
}

#[tokio::test]
async fn wrong_same_origin_url_response_does_not_resolve_verification_retry() {
    let fixture = FixtureServer::start().await;
    let host = "stage4h1b.test";
    let root_url = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body><a href="/decoy">decoy</a><a href="/target">target</a></body></html>"#,
    );
    fixture.set_sequence(
        host,
        "/target",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body>target recovered</body></html>").delay_ms(900),
        ],
    );
    fixture.set_route(
        host,
        "/decoy",
        RouteSpec::html("<html><body>decoy</body></html>").delay_ms(500),
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "h1b-cookie",
        host,
        true,
        "/",
        false,
        false,
    )])));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-h1b-wrong-url");
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 2;
    let (handle, mut rx) = start_run(&temp.run_dir("run"), spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    let complete_handle = handle.clone();
    let complete_task = tokio::spawn(async move { complete_handle.complete_verification().await });
    let retry_deadline = Instant::now() + Duration::from_secs(5);
    while fixture.request_count("/target") < 2 && Instant::now() < retry_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fixture.request_count("/target"), 2);
    let done_deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let snapshot = handle.snapshot().await.expect("snapshot");
        if snapshot.progress.done >= 2 || Instant::now() >= done_deadline {
            assert_eq!(
                snapshot.progress.done, 2,
                "decoy response should finish while target retry is delayed"
            );
            assert_eq!(snapshot.state, RunState::AwaitingVerification);
            assert!(
                snapshot.pending_verification.is_some(),
                "decoy response must not resolve target verification retry"
            );
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(
        !complete_task.is_finished(),
        "complete must stay pending until the triggering URL retry finishes"
    );
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert!(
        resolutions(&events).is_empty(),
        "wrong URL response must not emit verification_resolved: {:?}",
        resolutions(&events)
    );
    tokio::time::timeout(Duration::from_secs(5), complete_task)
        .await
        .expect("complete timeout")
        .expect("complete joined")
        .expect("complete result");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let completed = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 3);
    assert_eq!(
        resolutions(&events)
            .iter()
            .filter(|(_, outcome)| *outcome == VerificationOutcome::Resumed)
            .count(),
        1
    );
}

#[tokio::test]
async fn concurrent_origins_challenging_do_not_overwrite_pending_or_hang() {
    let fixture = FixtureServer::start().await;
    let domain = "stage4h1c.test";
    let host_a = format!("a.{domain}");
    let host_b = format!("b.{domain}");
    let root_url = base_url(&fixture, domain, "/");
    let a_url = base_url(&fixture, &host_a, "/start");
    let b_url = base_url(&fixture, &host_b, "/start");
    fixture.set_page(
        domain,
        "/",
        &format!(r#"<html><body><a href="{a_url}">a</a><a href="{b_url}">b</a></body></html>"#),
    );
    for host in [&host_a, &host_b] {
        fixture.set_route(host, "/start", challenge_route());
    }
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    register_gateway(domain, &gateway);
    let temp = TempDir::new("stage4-h1c-origins");
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 2;
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    let first = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    let first_host = first.host.clone();
    let first_origin = first.origin.clone();
    tokio::time::sleep(Duration::from_millis(200)).await;
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert_eq!(
        required_attempts(&events).len(),
        1,
        "second concurrent challenge must be deferred without emitting a second pending: {events:?}"
    );
    let snapshot = handle.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.state, RunState::AwaitingVerification);
    assert_eq!(snapshot.pending_verification, Some(first.clone()));
    fixture.set_page(
        &first_host,
        "/start",
        "<html><body>first origin resolved</body></html>",
    );
    gateway.push_verification_harvest(Ok(snapshot_cookie(&first_host, &first_origin)));
    handle.begin_verification().await.expect("begin first");
    handle
        .complete_verification()
        .await
        .expect("complete first");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(6),
    )
    .await;
    collect_until(&mut rx, &mut events, Duration::from_secs(8), |events| {
        events.iter().any(|event| {
            matches!(
                event,
                RunEvent::VerificationRequired { pending, .. } if pending.host != first_host
            )
        })
    })
    .await;
    let second = events
        .iter()
        .rev()
        .find_map(|event| match event {
            RunEvent::VerificationRequired { pending, .. } if pending.host != first_host => {
                Some(pending.clone())
            }
            _ => None,
        })
        .expect("second origin challenge pending");
    assert_ne!(second.host, first.host);
    assert_eq!(second.attempt, 1);
    handle.skip_verification().await.expect("skip second");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Skipped,
        Duration::from_secs(5),
    )
    .await;
    let completed = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::CompletedWithErrors);
    assert_eq!(completed.pending_verification, None);
    assert_eq!(snapshot_pending_host(&run_dir), None);
    let first_requests = fixture.requests_for_host(&first_host);
    assert!(first_requests.len() >= 2);
    let second_requests = fixture.requests_for_host(&second.host);
    assert!(!second_requests.is_empty());
}

fn snapshot_cookie(host: &str, _origin: &str) -> SessionSnapshot {
    snapshot(vec![cookie(
        "clearance",
        "h1c-cookie",
        host,
        true,
        "/",
        false,
        false,
    )])
}

fn snapshot_pending_host(run_dir: &Path) -> Option<String> {
    RunReader::open(run_dir)
        .expect("reader")
        .snapshot()
        .expect("snapshot")
        .pending_verification
        .map(|pending| pending.host)
}

#[tokio::test]
async fn resumed_pending_attempt2_settles_browser_only() {
    let fixture = FixtureServer::start().await;
    let host = "stage4h1d.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_route(host, "/start", challenge_route());
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    for value in ["h1d-cookie-one", "h1d-cookie-two"] {
        gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
            "clearance",
            value,
            host,
            true,
            "/",
            false,
            false,
        )])));
    }
    gateway.set_page(
        &root_url,
        FakePage::dom("<html><body><p>browser only resumed ok</p></body></html>"),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-h1d-resumed");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    handle.begin_verification().await.expect("begin 2");
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(
        paused
            .pending_verification
            .as_ref()
            .map(|pending| pending.attempt),
        Some(2)
    );
    assert!(!gateway.is_open());

    let (resume_tx, mut resume_rx) = mpsc::channel(512);
    let resumed = CrawlRun::resume(
        &run_dir,
        spec,
        RunSecrets::default(),
        RequestGate::new(4),
        resume_tx,
    )
    .await
    .expect("resume attempt 2");
    let mut resume_events = Vec::new();
    let reemitted =
        wait_for_required(&mut resume_rx, &mut resume_events, Duration::from_secs(5)).await;
    assert_eq!(reemitted.attempt, 2);
    resumed
        .begin_verification()
        .await
        .expect("begin resumed attempt 2");
    tokio::time::timeout(Duration::from_secs(5), resumed.complete_verification())
        .await
        .expect("complete timeout")
        .expect("complete attempt 2");
    wait_for_resolution(
        &mut resume_rx,
        &mut resume_events,
        VerificationOutcome::BrowserOnly,
        Duration::from_secs(5),
    )
    .await;
    let completed = wait_run(&resumed, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 1);
    assert_eq!(completed.pending_verification, None);
    assert_eq!(fixture.request_count("/start"), 3);
    assert!(
        gateway.render_calls().iter().any(|url| url == &root_url),
        "browser-only retry should render the triggering URL: {:?}",
        gateway.render_calls()
    );
    let state = origin_state(&run_dir, &origin_of(&root_url)).expect("origin state");
    assert!(state.browser_only);
    assert_eq!(state.consecutive_attempts, 2);
    assert!(!state.blocked_challenge);
}

#[tokio::test]
async fn verification_retry_parked_429_holds_gate_and_blocks_dispatch() {
    let fixture = FixtureServer::start().await;
    let host = "stage4h1e.test";
    let root_url = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body><a href="/target">target</a><a href="/other">other</a></body></html>"#,
    );
    fixture.set_sequence(
        host,
        "/target",
        vec![
            challenge_route(),
            RouteSpec::empty(429).header("retry-after", "1"),
            RouteSpec::html("<html><body>target recovered</body></html>"),
        ],
    );
    fixture.set_page(host, "/other", "<html><body>other</body></html>");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "clearance",
        "h1e-cookie",
        host,
        true,
        "/",
        false,
        false,
    )])));
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-h1e-parked");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    handle.begin_verification().await.expect("begin");
    let complete_handle = handle.clone();
    let complete_task = tokio::spawn(async move { complete_handle.complete_verification().await });
    let retry_deadline = Instant::now() + Duration::from_secs(5);
    while fixture.request_count("/target") < 2 && Instant::now() < retry_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fixture.request_count("/target"), 2);
    let parked_deadline = Instant::now() + Duration::from_secs(2);
    let mut parked = false;
    let target_url = base_url(&fixture, host, "/target");
    while Instant::now() < parked_deadline {
        let connection = rusqlite::Connection::open_with_flags(
            run_dir.join("run.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open db");
        let row: (String, Option<String>) = connection
            .query_row(
                "SELECT state, next_attempt_at FROM urls WHERE canonical_url = ?1",
                [&target_url],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("target row");
        if row.0 == "queued" && row.1.is_some() {
            parked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(parked, "429 verification retry should park durably");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        fixture.request_count("/other"),
        0,
        "parked verification retry must hold the run-wide gate and block dispatch"
    );
    let snapshot = handle.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.state, RunState::AwaitingVerification);
    assert!(snapshot.pending_verification.is_some());
    assert!(!complete_task.is_finished());
    let third_deadline = Instant::now() + Duration::from_secs(4);
    while fixture.request_count("/target") < 3 && Instant::now() < third_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fixture.request_count("/target"), 3);
    tokio::time::timeout(Duration::from_secs(5), complete_task)
        .await
        .expect("complete timeout")
        .expect("complete joined")
        .expect("complete result");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let completed = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.done, 3);
    assert_eq!(fixture.request_count("/other"), 1);
}

#[tokio::test]
async fn always_rendered_200_cloudflare_challenge_enters_verification_and_blocks_on_skip() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-always-challenge.test";
    let root_url = base_url(&fixture, host, "/start");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root_url,
        FakePage::dom(
            r#"<html><head><title>Just a moment...</title></head><body>
            <p>Verify you are human</p>
            <script src="https://challenges.cloudflare.com/turnstile/v0/api.js"></script>
            <a href="https://www.cloudflare.com/privacypolicy/">Privacy</a>
            </body></html>"#,
        )
        .with_http_status(200),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-always-challenge");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.js_mode = JsMode::Always;
    spec.mirror_site = true;
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(pending.host, host);
    assert_eq!(pending.attempt, 1);
    assert_eq!(pending.reason, VerificationReason::Challenge);
    let snapshot = handle.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.state, RunState::AwaitingVerification);
    assert_eq!(
        snapshot.progress.done, 0,
        "challenge page must not complete"
    );
    let logs = read_logs(&handle).await;
    assert!(
        logs.iter().any(|message| {
            message.contains("Challenge detected for")
                && (message.contains("just a moment") || message.contains("verify you are human"))
        }),
        "rendered challenge must be logged: {logs:?}"
    );
    assert!(
        fixture.requests().is_empty(),
        "always mode must not HTTP fetch"
    );

    handle
        .skip_verification()
        .await
        .expect("skip rendered challenge verification");
    let final_snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(final_snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(final_snapshot.pending_verification, None);
    assert_eq!(final_snapshot.progress.done, 0);
    let rows = read_url_rows(&run_dir);
    let root_row = rows
        .iter()
        .find(|(url, _, _)| url == &root_url)
        .expect("root row");
    assert_eq!(root_row.1, "skipped");
    assert_eq!(root_row.2.as_deref(), Some("blocked_challenge"));
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.done, 0);
    assert_eq!(manifest.counts.blocked_challenges, 1);
    assert!(
        manifest
            .files
            .iter()
            .all(|file| !file.path.contains("stage4-always-challenge.test/start")),
        "challenge HTML must not be mirrored: {:?}",
        manifest.files
    );
    assert!(
        gateway.render_calls().iter().any(|url| url == &root_url),
        "{:?}",
        gateway.render_calls()
    );
}

#[tokio::test]
async fn always_rendered_challenge_with_fallback_disabled_skips_blocked_without_verification() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-always-disabled.test";
    let root_url = base_url(&fixture, host, "/start");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root_url,
        FakePage::dom(
            "<html><head><title>Attention Required! | Cloudflare</title></head><body></body></html>",
        )
        .with_http_status(200),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-always-disabled");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.js_mode = JsMode::Always;
    spec.browser_fallback_enabled = false;
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(final_snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(final_snapshot.pending_verification, None);
    assert_eq!(final_snapshot.progress.done, 0);
    assert_eq!(final_snapshot.progress.skipped, 1);
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RunEvent::VerificationRequired { .. })),
        "fallback disabled must not emit verification_required: {events:?}"
    );
    let rows = read_url_rows(&run_dir);
    let root_row = rows
        .iter()
        .find(|(url, _, _)| url == &root_url)
        .expect("root row");
    assert_eq!(root_row.1, "skipped");
    assert_eq!(root_row.2.as_deref(), Some("blocked_challenge"));
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.done, 0);
    assert_eq!(manifest.counts.blocked_challenges, 1);
    let logs = read_logs(&handle).await;
    assert!(
        logs.iter().any(|message| {
            message.contains("Challenge detected for") && message.contains("attention required")
        }),
        "{logs:?}"
    );
    assert!(
        logs.iter().any(|message| {
            message.contains("Browser fallback disabled") && message.contains("blocked_challenge")
        }),
        "{logs:?}"
    );
}

#[tokio::test]
async fn always_rendered_normal_200_login_modal_and_captcha_script_completes() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-always-normal.test";
    let root_url = base_url(&fixture, host, "/start");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root_url,
        FakePage::dom(
            r#"<html><head><title>Welcome to Loaded</title></head><body>
            <h1>Loaded normal content</h1>
            <div class="login-modal"><form>
                <input type="password" name="password">
                <button>Sign in</button>
            </form></div>
            <div class="captcha">Protected by widget placeholder</div>
            <script>
                window.__cf_chl_tk = 'not-a-challenge';
                grecaptcha.execute();
            </script>
            </body></html>"#,
        )
        .with_http_status(200),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-always-normal");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.js_mode = JsMode::Always;
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
    assert_eq!(final_snapshot.pending_verification, None);
    assert_eq!(final_snapshot.progress.done, 1);
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, RunEvent::VerificationRequired { .. })),
        "normal 200 page must not request verification: {events:?}"
    );
    let rows = read_url_rows(&run_dir);
    let root_row = rows
        .iter()
        .find(|(url, _, _)| url == &root_url)
        .expect("root row");
    assert_eq!(root_row.1, "done");
    assert_eq!(read_manifest(&run_dir).counts.blocked_challenges, 0);
    let logs = read_logs(&handle).await;
    assert!(
        !logs
            .iter()
            .any(|message| message.contains("Challenge detected for")),
        "{logs:?}"
    );
}

#[tokio::test]
async fn auto_promoted_rendered_200_cloudflare_challenge_enters_verification() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-auto-challenge.test";
    let root_url = base_url(&fixture, host, "/start");
    fixture.set_page(
        host,
        "/start",
        r#"<html><body><div id="root"></div><script src="/app.js"></script></body></html>"#,
    );
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root_url,
        FakePage::dom(
            "<html><head><title>Checking if the site connection is secure</title></head><body></body></html>",
        )
        .with_http_status(200),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-auto-challenge");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.js_mode = JsMode::Auto;
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(pending.host, host);
    assert_eq!(pending.attempt, 1);
    let snapshot = handle.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.state, RunState::AwaitingVerification);
    assert_eq!(snapshot.progress.done, 0);
    assert_eq!(fixture.request_count("/start"), 1);
    assert!(gateway.render_calls().iter().any(|url| url == &root_url));
    handle.skip_verification().await.expect("skip");
    let final_snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(final_snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(final_snapshot.progress.done, 0);
    let rows = read_url_rows(&run_dir);
    let root_row = rows
        .iter()
        .find(|(url, _, _)| url == &root_url)
        .expect("root row");
    assert_eq!(root_row.1, "skipped");
    assert_eq!(root_row.2.as_deref(), Some("blocked_challenge"));
}

#[tokio::test]
async fn http_retry_failure_during_verification_switches_origin_to_browser_only() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-retryfail.test";
    let path = "/challenge-twice-then-truncated";
    fixture.register_host(host);
    let root_url = base_url(&fixture, host, path);
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    for value in ["retry-fail-one", "retry-fail-two"] {
        gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
            "session", value, host, true, "/", false, false,
        )])));
    }
    gateway.set_page(
        &root_url,
        FakePage::dom("<html><body><p>rendered after HTTP retry failure</p></body></html>"),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-retryfail");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    let first = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(first.attempt, 1);
    handle.begin_verification().await.expect("begin 1");
    handle.complete_verification().await.expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    handle.begin_verification().await.expect("begin 2");
    tokio::time::timeout(Duration::from_secs(15), handle.complete_verification())
        .await
        .expect("complete 2 timeout")
        .expect("complete 2 should resolve after browser-only switch");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::BrowserOnly,
        Duration::from_secs(10),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(15)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
    assert_eq!(final_snapshot.pending_verification, None);
    assert_eq!(final_snapshot.progress.done, 1);
    assert_eq!(final_snapshot.progress.failed, 0);
    assert_eq!(
        fixture.request_count(path),
        5,
        "two challenges plus three truncated retry attempts"
    );
    let state = origin_state(&run_dir, &origin_of(&root_url)).expect("origin state");
    assert_eq!(state.consecutive_attempts, 2);
    assert!(state.browser_only);
    assert!(!state.blocked_challenge);
    assert!(
        gateway.render_calls().iter().any(|url| url == &root_url),
        "page must complete through browser-only render path: {:?}",
        gateway.render_calls()
    );
    let rows = read_url_rows(&run_dir);
    let root_row = rows
        .iter()
        .find(|(url, _, _)| url == &root_url)
        .expect("root row");
    assert_eq!(root_row.1, "done");
    assert_eq!(root_row.2, None);
    assert!(
        resolutions(&events)
            .iter()
            .any(|(_, outcome)| *outcome == VerificationOutcome::BrowserOnly)
    );
    let logs = read_logs(&handle).await;
    assert!(
        !logs.iter().any(|message| {
            message.contains("HTTP retry succeeded") || message.contains("Verification resumed")
        }),
        "failed HTTP retry must not claim success: {logs:?}"
    );
    assert!(
        logs.iter().any(|message| {
            message.contains("HTTP verification retry")
                && message.contains("failed")
                && message.contains("browser-only")
        }),
        "{logs:?}"
    );
}

#[tokio::test]
async fn always_rendered_challenge_verification_retry_succeeds_and_commits() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-always-retry-success.test";
    let root_url = base_url(&fixture, host, "/start");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
        "session",
        "always-retry-success",
        host,
        true,
        "/",
        false,
        false,
    )])));
    gateway.set_page(
        &root_url,
        FakePage::dom(
            "<html><head><title>Just a moment...</title></head><body><p>Verify you are human</p></body></html>",
        )
        .with_http_status(200),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-always-retry-success");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.js_mode = JsMode::Always;
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(pending.attempt, 1);

    gateway.set_page(
        &root_url,
        FakePage::dom(
            "<html><head><title>Loaded</title></head><body><p>real rendered content</p></body></html>",
        )
        .with_http_status(200),
    );
    handle.begin_verification().await.expect("begin");
    tokio::time::timeout(Duration::from_secs(8), handle.complete_verification())
        .await
        .expect("complete timeout")
        .expect("complete verification should resolve retry success");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
    assert_eq!(final_snapshot.pending_verification, None);
    assert_eq!(final_snapshot.progress.done, 1);
    let rows = read_url_rows(&run_dir);
    let root_row = rows
        .iter()
        .find(|(url, _, _)| url == &root_url)
        .expect("root row");
    assert_eq!(root_row.1, "done");
    let state = origin_state(&run_dir, &origin_of(&root_url)).expect("origin state");
    assert_eq!(state.consecutive_attempts, 0);
    assert!(!state.browser_only);
    let logs = read_logs(&handle).await;
    assert!(
        logs.iter()
            .any(|message| message.contains("Verification resumed")),
        "{logs:?}"
    );
    assert!(
        gateway.render_calls().len() >= 2,
        "initial challenge render plus retry render expected: {:?}",
        gateway.render_calls()
    );
}

#[tokio::test]
async fn always_rendered_repeated_challenge_switches_browser_only_then_blocks_origin() {
    let fixture = FixtureServer::start().await;
    let host = "stage4-always-second.test";
    let root_url = base_url(&fixture, host, "/start");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    for value in ["always-second-one", "always-second-two"] {
        gateway.push_verification_harvest(Ok(snapshot(vec![cookie(
            "session", value, host, true, "/", false, false,
        )])));
    }
    gateway.set_page(
        &root_url,
        FakePage::dom(
            "<html><head><title>Attention Required! | Cloudflare</title></head><body></body></html>",
        )
        .with_http_status(200),
    );
    register_gateway(host, &gateway);
    let temp = TempDir::new("stage4-always-second");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.js_mode = JsMode::Always;
    spec.per_site_concurrency = 1;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    let first = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(first.attempt, 1);
    handle.begin_verification().await.expect("begin 1");
    tokio::time::timeout(Duration::from_secs(8), handle.complete_verification())
        .await
        .expect("complete 1 timeout")
        .expect("complete 1");
    collect_until(&mut rx, &mut events, Duration::from_secs(5), |events| {
        required_attempts(events) == vec![1, 2]
    })
    .await;
    handle.begin_verification().await.expect("begin 2");
    tokio::time::timeout(Duration::from_secs(8), handle.complete_verification())
        .await
        .expect("complete 2 timeout")
        .expect("complete 2 should resolve browser-only switch");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Blocked,
        Duration::from_secs(5),
    )
    .await;
    let final_snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(final_snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(final_snapshot.pending_verification, None);
    assert_eq!(final_snapshot.progress.done, 0);
    let rows = read_url_rows(&run_dir);
    let root_row = rows
        .iter()
        .find(|(url, _, _)| url == &root_url)
        .expect("root row");
    assert_eq!(root_row.1, "skipped");
    assert_eq!(root_row.2.as_deref(), Some("blocked_challenge"));
    let state = origin_state(&run_dir, &origin_of(&root_url)).expect("origin state");
    assert_eq!(state.consecutive_attempts, 2);
    assert!(state.browser_only);
    assert!(state.blocked_challenge);
    let seen = resolutions(&events);
    assert!(
        seen.iter()
            .any(|(_, outcome)| *outcome == VerificationOutcome::BrowserOnly),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|(_, outcome)| *outcome == VerificationOutcome::Blocked),
        "{seen:?}"
    );
}

#[tokio::test]
#[ignore = "requires an installed Chrome, Edge, or Chromium and loopback fixture"]
async fn real_browser_verification_harvests_httponly_cookie_headful_and_persists_profile() {
    let _guard = REAL_BROWSER_TEST_LOCK.lock().await;
    let fixture = FixtureServer::start().await;
    let host = "stage4real.test";
    let port = fixture.addr.port();
    let root_url = format!("http://{host}:{port}/");
    let secret = "real-browser-httponly-secret-31415";
    fixture.set_sequence(
        host,
        "/",
        vec![
            challenge_route(),
            RouteSpec::html("<html><body><h1>visible verification page</h1></body></html>").header(
                "set-cookie",
                &format!("sid={secret}; HttpOnly; Path=/; Max-Age=3600"),
            ),
            RouteSpec::html("<html><body><p>resumed with real harvested cookie</p></body></html>"),
        ],
    );
    let temp = TempDir::new("stage4-real-browser");
    let profile_root = temp.path.join("profiles");
    fs::create_dir_all(&profile_root).expect("profile root");
    let _hooks = RealBrowserHooks::install(
        &profile_root,
        [format!("--host-resolver-rules=MAP {host} 127.0.0.1")],
    );
    let run_dir = temp.run_dir("run");
    let spec = spec_for(&root_url);
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(15)).await;
    assert_eq!(pending.host, host);
    assert!(
        browser_processes_matching(&profile_root.to_string_lossy()).is_empty(),
        "no browser process may exist before begin_verification"
    );
    handle
        .begin_verification()
        .await
        .expect("begin real verification");
    let profile_marker = profile_root.to_string_lossy().into_owned();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let processes = browser_processes_matching(&profile_marker);
        if !processes.is_empty() && fixture.request_count("/") >= 2 {
            assert!(
                processes
                    .iter()
                    .any(|(_, command)| !command.to_ascii_lowercase().contains("--headless")),
                "verification browser must be headful: {processes:?}"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "visible verification browser did not open: {processes:?}, requests={}",
            fixture.request_count("/")
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    handle
        .complete_verification()
        .await
        .expect("complete real verification");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(15),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(30)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.pending_verification, None);
    let requests = fixture.requests_for_host(host);
    let retried = requests
        .iter()
        .filter(|request| request.path == "/")
        .nth(2)
        .expect("HTTP retry after verification");
    let cookie_header = retried.cookie.as_deref().unwrap_or_default();
    assert!(
        cookie_header.contains(&format!("sid={secret}")),
        "CDP harvest must return the HttpOnly cookie to the retry: {cookie_header}"
    );
    assert_canary_absent_from_bytes(&run_dir, secret);
    assert_no_browser_processes_for_profile(&profile_root).await;

    // A second launch with the same profile still sees the profile cookie.
    let installation = multicrawler_crawler::browser::detect_installed_browser()
        .expect("installed browser detected");
    let profile_dir = multicrawler_crawler::browser::profile_directory(host);
    let gateway = multicrawler_crawler::browser::chromium::ChromiumGateway::new(
        installation,
        profile_dir.clone(),
    );
    let harvested = gateway
        .harvest_profile_session(ProfileHarvestRequest { profile_dir })
        .await
        .expect("second launch harvest");
    assert!(
        harvested
            .cookies
            .iter()
            .any(|cookie| cookie.name == "sid" && cookie.value == secret && cookie.http_only),
        "persistent profile must retain the HttpOnly cookie across launches: {harvested:?}"
    );
    gateway.shutdown().await.expect("shutdown second gateway");
    assert_no_browser_processes_for_profile(&profile_root).await;
}

#[tokio::test]
#[ignore = "requires an installed Chrome, Edge, or Chromium and loopback fixture"]
async fn real_browser_pause_and_cancel_close_visible_browser_and_release_profile() {
    let _guard = REAL_BROWSER_TEST_LOCK.lock().await;
    let fixture = FixtureServer::start().await;
    let host = "stage4realpause.test";
    let port = fixture.addr.port();
    let root_url = format!("http://{host}:{port}/");
    fixture.set_route(host, "/", challenge_route());
    let temp = TempDir::new("stage4-real-pause");
    let profile_root = temp.path.join("profiles");
    fs::create_dir_all(&profile_root).expect("profile root");
    let _hooks = RealBrowserHooks::install(
        &profile_root,
        [format!("--host-resolver-rules=MAP {host} 127.0.0.1")],
    );
    let run_dir = temp.run_dir("run");
    let spec = spec_for(&root_url);
    let (handle, mut rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(15)).await;
    handle
        .begin_verification()
        .await
        .expect("begin real verification");
    let marker = profile_root.to_string_lossy().into_owned();
    let open_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !browser_processes_matching(&marker).is_empty() {
            break;
        }
        assert!(
            Instant::now() < open_deadline,
            "visible verification browser did not open"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let paused = tokio::time::timeout(
        Duration::from_secs(20),
        handle.pause_with_reason(PauseReason::AppClose),
    )
    .await
    .expect("real pause timeout")
    .expect("real pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::AppClose));
    assert_eq!(paused.pending_verification, Some(pending.clone()));
    assert_no_browser_processes_for_profile(&profile_root).await;

    let (resumed, mut resume_rx) = {
        let (tx, rx) = mpsc::channel(512);
        let resumed = CrawlRun::resume(
            &run_dir,
            spec,
            RunSecrets::default(),
            RequestGate::new(4),
            tx,
        )
        .await
        .expect("resume real paused run");
        (resumed, rx)
    };
    let mut resume_events = Vec::new();
    let reemitted =
        wait_for_required(&mut resume_rx, &mut resume_events, Duration::from_secs(15)).await;
    assert_eq!(reemitted, pending);
    resumed
        .begin_verification()
        .await
        .expect("relaunch real verification browser after pause");
    let open_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !browser_processes_matching(&marker).is_empty() {
            break;
        }
        assert!(
            Instant::now() < open_deadline,
            "visible verification browser did not relaunch after resume"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let cancelled = tokio::time::timeout(Duration::from_secs(20), resumed.cancel())
        .await
        .expect("real cancel timeout")
        .expect("real cancel result");
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert_eq!(cancelled.pending_verification, None);
    assert_no_browser_processes_for_profile(&profile_root).await;
}
