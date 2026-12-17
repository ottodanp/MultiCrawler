mod fake_browser;
mod fixture_server;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fake_browser::{FakeGateway, FakePage};
use fixture_server::{COMPRESSED_PAYLOAD, FixtureServer, RouteSpec};
use multicrawler_crawler::browser::register_test_browser_gateway;
use multicrawler_crawler::http::MAX_BODY_BYTES;
use multicrawler_crawler::{
    CrawlHandle, CrawlRun, CrawlRunSpec, JsMode, RequestGate, RunEvent, RunProgress, RunReader,
    RunSecrets, RunSnapshot, RunState,
};
use rusqlite::OpenFlags;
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

async fn resume_run(
    run_dir: &Path,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(4096);
    let handle = CrawlRun::resume(run_dir, spec, secrets, RequestGate::new(4), events_tx)
        .await
        .expect("resume run");
    (handle, events_rx)
}

async fn wait_run(handle: &CrawlHandle, timeout: Duration) -> RunSnapshot {
    tokio::time::timeout(timeout, handle.wait())
        .await
        .expect("run wait timed out")
        .expect("run result")
}

async fn wait_for_snapshot(
    handle: &CrawlHandle,
    timeout: Duration,
    mut predicate: impl FnMut(&RunSnapshot) -> bool,
) -> RunSnapshot {
    let deadline = Instant::now() + timeout;
    loop {
        let snapshot = handle.snapshot().await.expect("live snapshot");
        if predicate(&snapshot) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for snapshot condition; last snapshot: {snapshot:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_requests(fixture: &FixtureServer, path: &str, count: usize, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while fixture.request_count(path) < count {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} requests to {path}, got {}",
            fixture.request_count(path)
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn drain_events(receiver: &mut mpsc::Receiver<RunEvent>) -> Vec<RunEvent> {
    let mut events = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        events.push(event);
    }
    events
}

fn finished_progress(events: &[RunEvent]) -> Option<RunProgress> {
    events.iter().find_map(|event| match event {
        RunEvent::RunFinished { progress, .. } => Some(progress.clone()),
        _ => None,
    })
}

fn attempt_count(run_dir: &Path) -> i64 {
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open run.db read-only");
    connection
        .query_row("SELECT COUNT(*) FROM attempts", [], |row| row.get(0))
        .expect("attempt count")
}

fn event_count(run_dir: &Path, kind: &str) -> i64 {
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open run.db read-only");
    connection
        .query_row(
            "SELECT COUNT(*) FROM run_events WHERE kind = ?1",
            [kind],
            |row| row.get(0),
        )
        .expect("event count")
}

fn copy_dir_all(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).expect("create copy destination");
    for entry in fs::read_dir(source).expect("read source dir") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        if name == ".crawler.lock" {
            continue;
        }
        let from = entry.path();
        let to = destination.join(&name);
        if entry.file_type().expect("file type").is_dir() {
            copy_dir_all(&from, &to);
        } else {
            fs::copy(&from, &to).expect("copy file");
        }
    }
}

#[tokio::test]
async fn live_events_and_snapshots_track_exact_concurrency_and_transfer_bytes() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-concurrency.test";
    let root = base_url(&fixture, host, "/");
    let root_body =
        r#"<html><body><a href="/p0">p0</a><a href="/p1">p1</a><a href="/p2">p2</a></body></html>"#;
    fixture.set_page(host, "/", root_body);
    let child_bodies = [
        "<html><body>page 0 payload payload payload</body></html>",
        "<html><body>page 1 payload payload payload</body></html>",
        "<html><body>page 2 payload payload payload</body></html>",
    ];
    for (index, body) in child_bodies.iter().enumerate() {
        fixture.set_route(
            host,
            &format!("/p{index}"),
            RouteSpec::html(body).delay_ms(1200),
        );
    }
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 3;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("telemetry-concurrency");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;

    let live = wait_for_snapshot(&handle, Duration::from_secs(4), |snapshot| {
        snapshot.progress.in_flight_requests == 3
    })
    .await;
    assert_eq!(
        live.progress.in_flight_requests, 3,
        "three delayed HTTP requests must count exactly three live attempts"
    );
    assert_eq!(live.progress.in_flight, 3);

    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 4);
    assert_eq!(snapshot.progress.failed, 0);
    assert_eq!(snapshot.progress.in_flight_requests, 0);

    let expected_downloaded =
        (root_body.len() + child_bodies.iter().map(|b| b.len()).sum::<usize>()) as u64;
    assert_eq!(
        snapshot.progress.downloaded_bytes, expected_downloaded,
        "downloaded bytes must equal decoded response bodies exactly"
    );
    assert!(
        snapshot.progress.uploaded_bytes >= 4 * 120,
        "each attempt's request line and headers must contribute: {}",
        snapshot.progress.uploaded_bytes
    );

    let events = drain_events(&mut rx);
    let max_in_flight = events
        .iter()
        .filter_map(|event| match event {
            RunEvent::RunProgress { progress, .. } => Some(progress.in_flight_requests),
            _ => None,
        })
        .max()
        .expect("progress events");
    assert_eq!(
        max_in_flight, 3,
        "live progress events must expose the live in-flight request count"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            RunEvent::RunProgress { progress, .. } if progress.in_flight_requests > 0
        )),
        "progress events must be emitted while requests are active: {events:?}"
    );
    assert_eq!(
        finished_progress(&events),
        Some(snapshot.progress.clone()),
        "RunFinished must carry the same live telemetry as snapshots"
    );
    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(
        reader.snapshot().expect("reader snapshot"),
        snapshot,
        "live reader snapshot matches handle snapshot"
    );
}

#[tokio::test]
async fn uploaded_bytes_include_cookie_header_heuristic_growth() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-cookie.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>cookie baseline</body></html>");
    let temp = TempDir::new("telemetry-cookie");
    let run_a = temp.run_dir("run-a");
    let run_b = temp.run_dir("run-b");

    let (handle_a, _rx_a) = start_run(&run_a, spec_for(&root), RunSecrets::default()).await;
    let baseline = wait_run(&handle_a, Duration::from_secs(5)).await;
    assert_eq!(baseline.state, RunState::Completed);
    assert!(baseline.progress.uploaded_bytes > 0);

    let cookie_header = format!("session={}; theme=dark", "c".repeat(64));
    let (handle_b, _rx_b) = start_run(
        &run_b,
        spec_for(&root),
        RunSecrets {
            imported_cookie_header: Some(cookie_header.clone()),
        },
    )
    .await;
    let with_cookie = wait_run(&handle_b, Duration::from_secs(5)).await;
    assert_eq!(with_cookie.state, RunState::Completed);
    assert_eq!(
        with_cookie.progress.downloaded_bytes, baseline.progress.downloaded_bytes,
        "cookie headers do not affect downloaded body bytes"
    );
    assert!(
        with_cookie.progress.uploaded_bytes
            >= baseline.progress.uploaded_bytes + cookie_header.len() as u64,
        "uploaded bytes must include cookie header bytes: baseline {} vs cookie {}",
        baseline.progress.uploaded_bytes,
        with_cookie.progress.uploaded_bytes
    );
}

#[tokio::test]
async fn redirect_hop_counts_each_attempt_without_double_counting_body_bytes() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-redirect.test";
    let landing_body = "<html><body>redirect landing body</body></html>";
    fixture.set_redirect(host, "/start", "/landing");
    fixture.set_page(host, "/landing", landing_body);
    let temp = TempDir::new("telemetry-redirect");
    let run_dir = temp.run_dir("run");
    let root = base_url(&fixture, host, "/start");
    let (handle, _rx) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    assert_eq!(fixture.request_count("/start"), 1);
    assert_eq!(fixture.request_count("/landing"), 1);
    assert_eq!(
        snapshot.progress.downloaded_bytes,
        landing_body.len() as u64,
        "redirect response bodies must not be double counted"
    );
    assert!(
        snapshot.progress.uploaded_bytes >= 2 * 100,
        "both redirect start and landing requests must be counted as separate attempts: {}",
        snapshot.progress.uploaded_bytes
    );
}

#[tokio::test]
async fn failed_retryable_attempts_count_prefix_bytes_and_release_in_flight() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-retry.test";
    let body = "<html>unavailable</html>";
    fixture.set_route(host, "/retry/503", RouteSpec::html(body).status(503));
    let root = base_url(&fixture, host, "/retry/503");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    let temp = TempDir::new("telemetry-retry");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let observation = wait_for_snapshot(&handle, Duration::from_secs(4), |snapshot| {
        snapshot.progress.failed == 1 && snapshot.progress.in_flight_requests == 0
    })
    .await;
    // The failed URL is parked for one final requeue; waiting for the terminal
    // run state guarantees all attempts are complete.
    let _ = observation;
    let snapshot = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.failed, 1);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    assert_eq!(fixture.request_count("/retry/503"), 3);
    assert_eq!(attempt_count(&run_dir), 3);
    assert_eq!(
        snapshot.progress.downloaded_bytes,
        3 * body.len() as u64,
        "503 prefix reads receive the body on each attempt exactly once"
    );
    assert!(
        snapshot.progress.uploaded_bytes >= 3 * 100,
        "all three failed attempts must count their sent request bytes: {}",
        snapshot.progress.uploaded_bytes
    );
    let events = drain_events(&mut rx);
    assert_eq!(finished_progress(&events), Some(snapshot.progress.clone()));
}

#[tokio::test]
async fn truncated_body_attempts_count_received_chunks_once_and_leave_no_leak() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-truncated.test";
    fixture.register_host(host);
    let received = "partial body that stops early";
    let root = base_url(&fixture, host, "/truncated");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    let temp = TempDir::new("telemetry-truncated");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.failed, 1);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    assert_eq!(fixture.request_count("/truncated"), 3);
    assert_eq!(
        snapshot.progress.downloaded_bytes,
        3 * received.len() as u64,
        "each truncated attempt counts only its actually received chunk"
    );
    assert!(snapshot.progress.uploaded_bytes >= 3 * 100);
}

#[tokio::test]
async fn body_cap_counts_received_chunks_and_never_synthetic_cap_bytes() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("telemetry-cap");

    // Known Content-Length above the cap: rejected before reading body chunks.
    let host_declared = "telemetry-large-declared.test";
    fixture.register_host(host_declared);
    let root_declared = base_url(&fixture, host_declared, "/large");
    let run_declared = temp.run_dir("declared");
    let (handle, _rx) = start_run(
        &run_declared,
        spec_for(&root_declared),
        RunSecrets::default(),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.failed, 1);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    assert_eq!(
        snapshot.progress.downloaded_bytes, 0,
        "content-length rejection must not fabricate downloaded bytes"
    );
    assert!(snapshot.progress.uploaded_bytes > 0);

    // Streaming body without Content-Length: count real chunks until the cap
    // aborts the read, never a synthetic "cap" total.
    let host_streamed = "telemetry-large-streamed.test";
    fixture.register_host(host_streamed);
    let root_streamed = base_url(&fixture, host_streamed, "/large-stream");
    let run_streamed = temp.run_dir("streamed");
    let (handle, _rx) = start_run(
        &run_streamed,
        spec_for(&root_streamed),
        RunSecrets::default(),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(15)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.failed, 1);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    let downloaded = snapshot.progress.downloaded_bytes;
    assert!(
        downloaded > MAX_BODY_BYTES as u64 && downloaded <= (MAX_BODY_BYTES + 64 * 1024) as u64,
        "streamed cap must count received chunks around the cap, got {downloaded}"
    );
}

#[tokio::test]
async fn compressed_responses_count_decoded_body_bytes() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-compressed.test";
    let root = base_url(&fixture, host, "/");
    let links = ["gzip", "br", "zstd", "deflate"]
        .iter()
        .map(|encoding| format!(r#"<a href="/compressed/{encoding}">{encoding}</a>"#))
        .collect::<Vec<_>>()
        .join("");
    let root_body = format!("<html><body>{links}</body></html>");
    fixture.set_page(host, "/", &root_body);
    let temp = TempDir::new("telemetry-compressed");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 5);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    let expected = root_body.len() as u64 + 4 * COMPRESSED_PAYLOAD.len() as u64;
    assert_eq!(
        snapshot.progress.downloaded_bytes, expected,
        "decoded response bytes (not compressed wire size) must be counted"
    );
}

#[tokio::test]
async fn browser_render_slot_is_counted_while_rendering_without_browser_network_bytes() {
    let host = format!(
        "telemetry-render-{}.test",
        Uuid::now_v7().to_string().replace('-', "")
    );
    let root = format!("http://{host}/rendered");
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom("<html><body>rendered telemetry page</body></html>")
            .with_settle_delay_ms(1200),
    );
    register_test_browser_gateway(&host, gateway);
    let mut spec = spec_for(&root);
    spec.js_mode = JsMode::Always;
    spec.per_site_concurrency = 1;
    let temp = TempDir::new("telemetry-render");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec, RunSecrets::default()).await;

    let live = wait_for_snapshot(&handle, Duration::from_secs(4), |snapshot| {
        snapshot.progress.in_flight_requests == 1
    })
    .await;
    assert_eq!(live.progress.in_flight_requests, 1);
    assert_eq!(live.progress.in_flight, 1);
    assert_eq!(live.progress.downloaded_bytes, 0);
    assert_eq!(live.progress.uploaded_bytes, 0);

    let snapshot = wait_run(&handle, Duration::from_secs(6)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    assert_eq!(snapshot.progress.downloaded_bytes, 0);
    assert_eq!(snapshot.progress.uploaded_bytes, 0);

    let events = drain_events(&mut rx);
    assert!(
        events.iter().any(|event| matches!(
            event,
            RunEvent::RunProgress { progress, .. }
                if progress.in_flight_requests == 1
                    && progress.downloaded_bytes == 0
                    && progress.uploaded_bytes == 0
        )),
        "render slot must appear in live progress events: {events:?}"
    );
    assert_eq!(finished_progress(&events), Some(snapshot.progress.clone()));
}

#[tokio::test]
async fn pause_resume_cancel_release_in_flight_and_preserve_cumulative_bytes() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-pause.test";
    let root_body = r#"<html><body><a href="/slow">slow</a></body></html>"#;
    fixture.set_page(host, "/", root_body);
    fixture.set_route(
        host,
        "/slow",
        RouteSpec::html("<html><body>slow page</body></html>").delay_ms(4000),
    );
    let root = base_url(&fixture, host, "/");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 2;
    let temp = TempDir::new("telemetry-pause");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_requests(&fixture, "/slow", 1, Duration::from_secs(5)).await;
    let live = wait_for_snapshot(&handle, Duration::from_secs(4), |snapshot| {
        snapshot.progress.in_flight_requests == 1
    })
    .await;
    assert_eq!(live.progress.downloaded_bytes, root_body.len() as u64);
    assert!(live.progress.uploaded_bytes > 0);

    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.progress.in_flight_requests, 0);
    assert_eq!(paused.progress.downloaded_bytes, root_body.len() as u64);
    assert!(paused.progress.uploaded_bytes >= live.progress.uploaded_bytes);
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot"),
        paused
    );

    let paused_uploaded = paused.progress.uploaded_bytes;
    let (resumed, mut rx) = resume_run(&run_dir, spec, RunSecrets::default()).await;
    wait_for_requests(&fixture, "/slow", 2, Duration::from_secs(5)).await;
    let during_resume = wait_for_snapshot(&resumed, Duration::from_secs(4), |snapshot| {
        snapshot.progress.in_flight_requests == 1
            && snapshot.progress.uploaded_bytes > paused_uploaded
    })
    .await;
    assert_eq!(
        during_resume.progress.downloaded_bytes,
        root_body.len() as u64,
        "resumed in-flight slow response has not delivered body chunks yet"
    );

    let cancelled = tokio::time::timeout(Duration::from_secs(5), resumed.cancel())
        .await
        .expect("cancel timeout")
        .expect("cancel result");
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert_eq!(cancelled.progress.in_flight_requests, 0);
    assert_eq!(cancelled.progress.downloaded_bytes, root_body.len() as u64);
    assert!(
        cancelled.progress.uploaded_bytes > paused.progress.uploaded_bytes,
        "resumed attempt bytes must survive cancellation"
    );
    assert_eq!(
        RunReader::open(&run_dir)
            .expect("reader")
            .snapshot()
            .expect("reader snapshot"),
        cancelled
    );
    let events = drain_events(&mut rx);
    assert_eq!(
        finished_progress(&events),
        Some(cancelled.progress.clone()),
        "cancellation RunFinished carries final live telemetry"
    );
}

#[tokio::test]
async fn failed_network_attempts_count_request_bytes_per_attempt_without_leaking() {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    drop(listener);
    let root = format!("http://{addr}/unreachable");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    let temp = TempDir::new("telemetry-network-error");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.failed, 1);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    assert_eq!(attempt_count(&run_dir), 3);
    assert_eq!(snapshot.progress.downloaded_bytes, 0);
    assert!(
        snapshot.progress.uploaded_bytes >= 3 * 100,
        "failed attempts must still count sent request bytes: {}",
        snapshot.progress.uploaded_bytes
    );
    assert_eq!(
        snapshot.progress.uploaded_bytes % 3,
        0,
        "three identical failed attempts must each add the same approximate request size"
    );
}

#[tokio::test]
async fn idle_awaiting_verification_emits_no_repeated_progress_events() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-idle-verify.test";
    let root = base_url(&fixture, host, "/challenge");
    fixture.set_route(
        host,
        "/challenge",
        RouteSpec::html(
            "<html><head><title>Just a moment...</title></head><body>Checking your browser</body></html>",
        )
        .status(403)
        .header("cf-mitigated", "challenge"),
    );
    let temp = TempDir::new("telemetry-idle-verify");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let awaiting = wait_for_snapshot(&handle, Duration::from_secs(5), |snapshot| {
        snapshot.state == RunState::AwaitingVerification && snapshot.pending_verification.is_some()
    })
    .await;
    assert_eq!(awaiting.progress.in_flight_requests, 0);

    // Let any coalesced startup/worker progress flush before measuring idle.
    tokio::time::sleep(Duration::from_millis(450)).await;
    let _ = drain_events(&mut rx);
    let progress_before = event_count(&run_dir, "run_progress");
    assert!(
        progress_before >= 1,
        "initial progress event should still be emitted"
    );
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let progress_after = event_count(&run_dir, "run_progress");
    assert_eq!(
        progress_after, progress_before,
        "idle awaiting-verification run must not persist repeated identical progress events"
    );
    let repeated = drain_events(&mut rx);
    assert!(
        !repeated
            .iter()
            .any(|event| matches!(event, RunEvent::RunProgress { .. })),
        "idle awaiting-verification run emitted progress events: {repeated:?}"
    );
    let still_awaiting = handle.snapshot().await.expect("snapshot");
    assert_eq!(still_awaiting.state, RunState::AwaitingVerification);
    assert_eq!(still_awaiting.progress.in_flight_requests, 0);
    tokio::time::timeout(Duration::from_secs(5), handle.cancel())
        .await
        .expect("cancel timeout")
        .expect("cancel result");
}

#[tokio::test]
async fn idle_parked_retry_emits_no_repeated_progress_events() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-idle-retry.test";
    let first_body = "<html>try later</html>";
    let second_body = "<html><body>recovered after park</body></html>";
    fixture.set_sequence(
        host,
        "/parked",
        vec![
            RouteSpec::html(first_body)
                .status(429)
                .header("retry-after", "3"),
            RouteSpec::html(second_body),
        ],
    );
    let root = base_url(&fixture, host, "/parked");
    let temp = TempDir::new("telemetry-idle-retry");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    wait_for_requests(&fixture, "/parked", 1, Duration::from_secs(5)).await;
    let _ = wait_for_snapshot(&handle, Duration::from_secs(4), |snapshot| {
        snapshot.state == RunState::Running && snapshot.progress.in_flight_requests == 0
    })
    .await;

    // Let the park transition's coalesced progress flush, then observe the
    // idle Retry-After window before the second attempt is due.
    tokio::time::sleep(Duration::from_millis(450)).await;
    let _ = drain_events(&mut rx);
    let progress_before = event_count(&run_dir, "run_progress");
    assert!(progress_before >= 1);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let progress_after = event_count(&run_dir, "run_progress");
    assert_eq!(
        progress_after, progress_before,
        "parked retry wait must not persist repeated identical progress events"
    );
    assert_eq!(fixture.request_count("/parked"), 1);
    let repeated = drain_events(&mut rx);
    assert!(
        !repeated
            .iter()
            .any(|event| matches!(event, RunEvent::RunProgress { .. })),
        "parked retry wait emitted progress events: {repeated:?}"
    );

    let snapshot = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    assert_eq!(
        snapshot.progress.downloaded_bytes,
        (first_body.len() + second_body.len()) as u64
    );
}

#[tokio::test]
async fn active_slow_stream_keeps_emitting_updated_progress_telemetry() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-slow-stream.test";
    fixture.register_host(host);
    let root = base_url(&fixture, host, "/slow-body?ms=1200");
    let temp = TempDir::new("telemetry-slow-stream");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    let first_chunk = "first chunk ".len() as u64;
    let full_body = ("first chunk ".len() + "second chunk".len()) as u64;
    assert_eq!(snapshot.progress.downloaded_bytes, full_body);
    assert!(snapshot.progress.uploaded_bytes > 0);

    let events = drain_events(&mut rx);
    let active_progress: Vec<&RunProgress> = events
        .iter()
        .filter_map(|event| match event {
            RunEvent::RunProgress { progress, .. } if progress.in_flight_requests > 0 => {
                Some(progress)
            }
            _ => None,
        })
        .collect();
    assert!(
        active_progress.len() >= 2,
        "slow streaming response must emit periodic active progress updates: {events:?}"
    );
    assert!(
        active_progress
            .iter()
            .any(|progress| progress.downloaded_bytes == first_chunk
                && progress.uploaded_bytes > 0),
        "active progress must report the received first chunk while the response is still in flight: {events:?}"
    );
    assert!(
        active_progress
            .iter()
            .all(|progress| progress.downloaded_bytes <= full_body),
        "no progress event may report bytes beyond the received body"
    );
    assert_eq!(finished_progress(&events), Some(snapshot.progress.clone()));
}

#[tokio::test]
async fn robots_and_asset_requests_contribute_to_live_telemetry() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-robots-assets.test";
    let robots_body = "User-agent: *\nAllow: /\n";
    let root_body = r#"<html><body><img src="/asset.bin"></body></html>"#;
    let asset_body = b"\x89PNG\r\n\x1a\nfake-asset-payload-bytes";
    fixture.set_robots(host, 200, robots_body);
    fixture.set_page(host, "/", root_body);
    fixture.set_route(
        host,
        "/asset.bin",
        RouteSpec {
            status: 200,
            body: asset_body.to_vec(),
            content_type: "application/octet-stream".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let root = base_url(&fixture, host, "/");
    let mut spec = spec_for(&root);
    spec.mirror_site = true;
    spec.respect_robots_txt = true;
    let temp = TempDir::new("telemetry-robots-assets");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.in_flight_requests, 0);
    assert_eq!(fixture.request_count("/robots.txt"), 1);
    assert_eq!(fixture.request_count("/"), 1);
    assert_eq!(fixture.request_count("/asset.bin"), 1);
    let expected = (robots_body.len() + root_body.len() + asset_body.len()) as u64;
    assert_eq!(
        snapshot.progress.downloaded_bytes, expected,
        "robots, page, and asset bodies must each be counted once"
    );
    assert!(
        snapshot.progress.uploaded_bytes >= 3 * 100,
        "robots, page, and asset attempts must each count uploaded bytes: {}",
        snapshot.progress.uploaded_bytes
    );
}

#[tokio::test]
async fn fresh_process_restore_reader_reports_zero_and_resume_accumulates_new_bytes() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-restart.test";
    let root_body = r#"<html><body><a href="/slow">slow</a></body></html>"#;
    fixture.set_page(host, "/", root_body);
    fixture.set_route(
        host,
        "/slow",
        RouteSpec::html("<html><body>slow before pause</body></html>").delay_ms(4000),
    );
    let root = base_url(&fixture, host, "/");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 2;
    let temp = TempDir::new("telemetry-restart");
    let original_dir = temp.run_dir("original");
    let (handle, _rx) = start_run(&original_dir, spec.clone(), RunSecrets::default()).await;
    wait_for_requests(&fixture, "/slow", 1, Duration::from_secs(5)).await;
    let _ = wait_for_snapshot(&handle, Duration::from_secs(4), |snapshot| {
        snapshot.progress.in_flight_requests == 1
    })
    .await;
    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.progress.downloaded_bytes, root_body.len() as u64);
    assert!(paused.progress.uploaded_bytes > 0);
    drop(handle);

    // Flush WAL and copy the paused run to a fresh path, simulating a process
    // restart where no in-process live metrics object exists.
    let source = rusqlite::Connection::open(original_dir.join("run.db")).expect("open source db");
    source
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .expect("checkpoint");
    drop(source);
    let restored_dir = temp.run_dir("restored");
    copy_dir_all(&original_dir, &restored_dir);
    let restored_paused = RunReader::open(&restored_dir)
        .expect("open restored reader")
        .snapshot()
        .expect("restored paused snapshot");
    assert_eq!(restored_paused.state, RunState::Paused);
    assert_eq!(restored_paused.progress.in_flight_requests, 0);
    assert_eq!(restored_paused.progress.downloaded_bytes, 0);
    assert_eq!(restored_paused.progress.uploaded_bytes, 0);

    let slow_body = "<html><body>slow after restart</body></html>";
    fixture.set_route(host, "/slow", RouteSpec::html(slow_body));
    let (resumed, _resume_rx) = resume_run(&restored_dir, spec, RunSecrets::default()).await;
    let completed = wait_run(&resumed, Duration::from_secs(8)).await;
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.progress.in_flight_requests, 0);
    assert_eq!(
        completed.progress.downloaded_bytes,
        slow_body.len() as u64,
        "fresh-process resume accumulates only requests performed after restart"
    );
    assert!(completed.progress.uploaded_bytes > 0);
    assert_eq!(
        RunReader::open(&restored_dir)
            .expect("reader after resume")
            .snapshot()
            .expect("snapshot after resume"),
        completed
    );
}

#[tokio::test]
async fn historical_reader_snapshots_without_in_process_telemetry_report_zero_defaults() {
    let fixture = FixtureServer::start().await;
    let host = "telemetry-historical.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>historical snapshot</body></html>");
    let temp = TempDir::new("telemetry-historical");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let live = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(live.state, RunState::Completed);
    assert!(live.progress.downloaded_bytes > 0);
    assert!(live.progress.uploaded_bytes > 0);
    assert_eq!(live.progress.in_flight_requests, 0);
    drop(handle);

    // Flush WAL so a plain copy of run.db represents the persisted state seen
    // after a process restart (where no live in-process metrics exist).
    let source = rusqlite::Connection::open(run_dir.join("run.db")).expect("open source db");
    source
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .expect("checkpoint");
    drop(source);
    let restored_dir = temp.run_dir("restored");
    fs::copy(run_dir.join("run.db"), restored_dir.join("run.db")).expect("copy run.db");
    let restored = RunReader::open(&restored_dir)
        .expect("open historical reader")
        .snapshot()
        .expect("historical snapshot");
    assert_eq!(restored.state, RunState::Completed);
    assert_eq!(restored.progress.done, 1);
    assert_eq!(restored.progress.in_flight_requests, 0);
    assert_eq!(restored.progress.downloaded_bytes, 0);
    assert_eq!(restored.progress.uploaded_bytes, 0);
    assert_eq!(
        restored.progress.queued, live.progress.queued,
        "non-telemetry counters remain identical"
    );
}
