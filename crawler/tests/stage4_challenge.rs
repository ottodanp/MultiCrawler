mod fixture_server;
mod session_gateway;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::browser::session::BrowserCookie;
use multicrawler_crawler::browser::{BrowserGateway, ProfileHarvestRequest, SessionSnapshot};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::store::Store;
use multicrawler_crawler::store::queries::{OriginVerificationState, SessionMetadata};
use multicrawler_crawler::{
    CrawlError, CrawlHandle, CrawlRun, CrawlRunSpec, JsMode, LinkClassification, LinkKind,
    LinkQuery, PendingVerification, RequestGate, RunEvent, RunReader, RunSecrets, RunSnapshot,
    RunState, VerificationOutcome, VerificationReason,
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
    let deadline = Instant::now() + Duration::from_secs(8);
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
        launches[0].origin.as_str(),
        format!("{}/", origin_of(&root_url))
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
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root_url), RunSecrets::default()).await;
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

#[tokio::test]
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
    let mut spec = spec_for(&root_url);
    spec.request_delay_ms = 600;
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let mut events = Vec::new();
    wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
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

    clock.advance(Duration::from_secs(16 * 60));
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
    }
    {
        let connection = rusqlite::Connection::open(run_dir.join("run.db")).expect("open");
        connection
            .execute_batch(
                "DROP TABLE origin_verification;
                 DROP TABLE session_state;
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
    assert_eq!(version, 5);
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
    upgraded
        .set_pending_verification(Some(PendingVerification {
            host: "migrate.example.com".to_owned(),
            origin: "https://migrate.example.com".to_owned(),
            attempt: 1,
            reason: VerificationReason::Challenge,
        }))
        .await
        .expect("pending");
    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(
        reader.snapshot().expect("snapshot").pending_verification,
        Some(PendingVerification {
            host: "migrate.example.com".to_owned(),
            origin: "https://migrate.example.com".to_owned(),
            attempt: 1,
            reason: VerificationReason::Challenge,
        })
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
