mod fixture_server;
mod session_gateway;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::browser::{BrowserGateway, register_test_browser_gateway};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::{
    CrawlHandle, CrawlRun, CrawlRunSpec, JsMode, LinkClassification, LinkQuery, MatchQuery,
    RequestGate, RunEvent, RunReader, RunSecrets, RunSnapshot, RunState,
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
        run_id: Some("01900000-0000-7000-8000-000000000901".to_owned()),
        site_id: Some("01900000-0000-7000-8000-000000000902".to_owned()),
        batch_id: Some("01900000-0000-7000-8000-000000000903".to_owned()),
        root_url: root_url.to_owned(),
        ..CrawlRunSpec::default()
    }
}

async fn start_run(
    run_dir: &Path,
    spec: CrawlRunSpec,
    gate: Arc<RequestGate>,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(2048);
    let handle = CrawlRun::start(run_dir, spec, RunSecrets::default(), gate, events_tx)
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

fn drain_events(receiver: &mut mpsc::Receiver<RunEvent>) -> Vec<RunEvent> {
    let mut events = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        events.push(event);
    }
    events
}

fn persisted_event_rows(run_dir: &Path) -> Vec<(u64, String, String)> {
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open run.db read-only");
    let mut statement = connection
        .prepare("SELECT seq, kind, at FROM run_events ORDER BY seq ASC")
        .expect("prepare events");
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)? as u64,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .expect("query events");
    rows.collect::<Result<Vec<_>, _>>().expect("collect events")
}

fn parse_ms(timestamp: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(timestamp)
        .expect("parse timestamp")
        .timestamp_millis()
}

#[tokio::test]
async fn per_site_cap_and_host_rotation_are_enforced() {
    let fixture = FixtureServer::start().await;
    let domain = "conc-fair.test";
    let alpha = format!("alpha.{domain}");
    let beta = format!("beta.{domain}");
    let root = base_url(&fixture, domain, "/");
    let mut links = String::new();
    for index in 0..4 {
        links.push_str(&format!(
            r#"<a href="{}/a{index}">a{index}</a><a href="{}/b{index}">b{index}</a>"#,
            base_url(&fixture, &alpha, ""),
            base_url(&fixture, &beta, ""),
        ));
    }
    fixture.set_page(domain, "/", &format!("<html><body>{links}</body></html>"));
    for host in [&alpha, &beta] {
        for index in 0..4 {
            let path = format!("/{}{}", if host == &alpha { "a" } else { "b" }, index);
            fixture.set_route(
                host,
                &path,
                RouteSpec::html("<html><body>page</body></html>").delay_ms(120),
            );
        }
    }
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 2;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-conc-fair");
    let (handle, _rx) = start_run(&temp.run_dir("run"), spec, RequestGate::new(4)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 9);
    assert_eq!(fixture.request_count("/"), 1);
    let max_active = fixture.max_active();
    assert_eq!(
        max_active, 2,
        "per-site cap should allow exactly two concurrent requests"
    );
    let child_hosts: Vec<String> = fixture
        .requests()
        .into_iter()
        .filter(|request| request.path != "/")
        .map(|request| request.host)
        .collect();
    assert_eq!(child_hosts.len(), 8);
    let first_six = &child_hosts[..6];
    let alpha_count = first_six.iter().filter(|host| **host == alpha).count();
    let beta_count = first_six.iter().filter(|host| **host == beta).count();
    assert!(
        alpha_count >= 2 && beta_count >= 2,
        "host rotation should mix both hosts: {child_hosts:?}"
    );
    let mut run = 1_usize;
    let mut max_run = 1_usize;
    for window in child_hosts.windows(2) {
        if window[0] == window[1] {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 1;
        }
    }
    assert!(
        max_run <= 2,
        "host rotation should prevent one host from starving the other: {child_hosts:?}"
    );
}

#[tokio::test]
async fn shared_gate_live_limit_updates_apply_to_new_acquisitions() {
    let fixture = FixtureServer::start().await;
    let host = "conc-gate.test";
    let root = base_url(&fixture, host, "/");
    let mut links = String::new();
    for index in 0..6 {
        links.push_str(&format!(r#"<a href="/slow/{index}">slow</a>"#));
        fixture.set_route(
            host,
            &format!("/slow/{index}"),
            RouteSpec::html("<html><body>slow</body></html>").delay_ms(160),
        );
    }
    fixture.set_page(host, "/", &format!("<html><body>{links}</body></html>"));
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 4;
    spec.js_mode = JsMode::Never;
    let gate = RequestGate::new(1);
    let temp = TempDir::new("stage4-conc-gate");
    let (handle, _rx) = start_run(&temp.run_dir("run"), spec, Arc::clone(&gate)).await;
    wait_for_count(&fixture, "/slow/0", 1, Duration::from_secs(5)).await;
    assert_eq!(
        fixture.max_active(),
        1,
        "gate limit 1 must serialize acquisitions"
    );
    gate.set_limit(3);
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 7);
    let max_active = fixture.max_active();
    assert!(
        (2..=3).contains(&max_active),
        "raised gate should admit more concurrent requests without exceeding 3, saw {max_active}"
    );
}

#[tokio::test]
async fn per_origin_pacing_uses_clock_and_honors_request_delay() {
    let fixture = FixtureServer::start().await;
    let host = "conc-pace.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body><a href="/p1">1</a><a href="/p2">2</a><a href="/p3">3</a></body></html>"#,
    );
    for index in 1..=3 {
        fixture.set_page(host, &format!("/p{index}"), "<html><body>p</body></html>");
    }
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 3;
    spec.request_delay_ms = 160;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-conc-pace");
    let (handle, _rx) = start_run(&temp.run_dir("run"), spec, RequestGate::new(4)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 4);
    let starts: Vec<Instant> = fixture
        .requests()
        .into_iter()
        .map(|request| request.at)
        .collect();
    assert_eq!(starts.len(), 4);
    for window in starts.windows(2) {
        let spacing = window[1].duration_since(window[0]);
        assert!(
            spacing >= Duration::from_millis(140),
            "origin pacing delay not honored: {spacing:?}"
        );
    }

    // Clock-aware pacing: advancing the registered test clock releases a
    // long pacing wait promptly.
    let clock_host = "conc-clock.test";
    let clock_root = base_url(&fixture, clock_host, "/");
    fixture.set_page(
        clock_host,
        "/",
        r#"<html><body><a href="/next">next</a></body></html>"#,
    );
    fixture.set_page(clock_host, "/next", "<html><body>next</body></html>");
    let clock = multicrawler_crawler::set_test_clock(clock_host, "2026-12-16T00:00:00.000Z");
    let mut clock_spec = spec_for(&clock_root);
    clock_spec.per_site_concurrency = 2;
    clock_spec.request_delay_ms = 5000;
    clock_spec.js_mode = JsMode::Never;
    let (clock_handle, _clock_rx) =
        start_run(&temp.run_dir("clock-run"), clock_spec, RequestGate::new(4)).await;
    let clock_deadline = Instant::now() + Duration::from_secs(5);
    while fixture.requests_for_host(clock_host).is_empty() && Instant::now() < clock_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fixture.requests_for_host(clock_host).len(), 1);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        fixture.requests_for_host(clock_host).len(),
        1,
        "second origin request must wait for pacing"
    );
    let before_advance = Instant::now();
    clock.advance(Duration::from_secs(6));
    let snapshot = wait_run(&clock_handle, Duration::from_secs(2)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(
        before_advance.elapsed() < Duration::from_secs(1),
        "advancing the test clock must release the pacing wait promptly"
    );
    assert_eq!(fixture.requests_for_host(clock_host).len(), 2);
}

#[tokio::test]
async fn retry_after_parking_persists_cooldown_and_does_not_block_other_work() {
    let fixture = FixtureServer::start().await;
    let host = "conc-park.test";
    let root = base_url(&fixture, host, "/");
    let retry_url = base_url(&fixture, host, "/retry/429");
    fixture.set_page(
        host,
        "/",
        &format!(
            r#"<html><body><a href="{retry_url}">retry</a><a href="/fast">fast</a></body></html>"#
        ),
    );
    fixture.set_page(host, "/fast", "<html><body>fast</body></html>");
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 2;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-conc-park");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec.clone(), RequestGate::new(4)).await;
    wait_for_count(&fixture, "/retry/429", 1, Duration::from_secs(5)).await;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut parked_row: Option<(String, Option<String>, Option<String>)> = None;
    while Instant::now() < deadline {
        let connection = rusqlite::Connection::open_with_flags(
            run_dir.join("run.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open db");
        let row = connection
            .query_row(
                "SELECT state, lease_token, next_attempt_at FROM urls WHERE canonical_url = ?1",
                [&retry_url],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .expect("retry row");
        if row.0 == "queued" && row.2.is_some() {
            parked_row = Some(row);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (_, lease_token, next_attempt_at) = parked_row.expect("retry URL must be parked queued");
    assert_eq!(lease_token, None, "parked URL must release its lease");
    let first_next_attempt = next_attempt_at.expect("parked retry timestamp");
    let fast_deadline = Instant::now() + Duration::from_secs(1);
    while fixture.request_count("/fast") == 0 && Instant::now() < fast_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        fixture.request_count("/fast"),
        1,
        "parked retry must not block other work in the same run"
    );
    assert_eq!(fixture.request_count("/retry/429"), 1);

    let paused = tokio::time::timeout(Duration::from_secs(5), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(
        paused.pause_reason,
        Some(multicrawler_crawler::PauseReason::User)
    );
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open db");
    let (state, next_after_pause): (String, Option<String>) = connection
        .query_row(
            "SELECT state, next_attempt_at FROM urls WHERE canonical_url = ?1",
            [&retry_url],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("row after pause");
    assert_eq!(state, "queued");
    assert_eq!(
        next_after_pause.as_deref(),
        Some(first_next_attempt.as_str())
    );
    let max_seq_before_resume: u64 = connection
        .query_row("SELECT COALESCE(MAX(seq), 0) FROM run_events", [], |row| {
            row.get::<_, i64>(0)
        })
        .expect("max seq") as u64;

    let (resume_tx, mut resume_rx) = mpsc::channel(512);
    let resumed = CrawlRun::resume(
        &run_dir,
        spec,
        RunSecrets::default(),
        RequestGate::new(4),
        resume_tx,
    )
    .await
    .expect("resume run");
    let snapshot = wait_run(&resumed, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 3);
    assert_eq!(fixture.request_count("/retry/429"), 2);
    let retry_starts: Vec<Instant> = fixture
        .requests()
        .into_iter()
        .filter(|request| request.path == "/retry/429")
        .map(|request| request.at)
        .collect();
    assert!(
        retry_starts[1].duration_since(retry_starts[0]) >= Duration::from_millis(1800),
        "Retry-After cooldown must survive parking and resume"
    );
    let resumed_events = drain_events(&mut resume_rx);
    let first_seq = resumed_events
        .first()
        .map(RunEvent::seq)
        .expect("resume emits events");
    assert!(
        first_seq > max_seq_before_resume,
        "resumed events must continue monotonic seq: first {first_seq}, prior max {max_seq_before_resume}"
    );
    assert_eq!(
        read_manifest(&run_dir).state,
        RunState::Completed,
        "manifest should reflect resumed completion"
    );
}

fn register_gateway(domain: &str, gateway: &Arc<SessionGateway>) {
    let dynamic: Arc<dyn BrowserGateway> = gateway.clone();
    register_test_browser_gateway(domain, dynamic);
}

#[tokio::test]
async fn render_slot_serializes_per_run_and_respects_global_gate() {
    let fixture = FixtureServer::start().await;
    let domain_a = "conc-render-a.test";
    let domain_b = "conc-render-b.test";
    let root_a = base_url(&fixture, domain_a, "/start");
    let child_a = base_url(&fixture, domain_a, "/child");
    let root_b = base_url(&fixture, domain_b, "/start");
    let child_b = base_url(&fixture, domain_b, "/child");
    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root_a,
        FakePage::dom(&format!(
            r#"<html><body><a href="{child_a}">child</a></body></html>"#
        ))
        .with_settle_delay_ms(120),
    );
    gateway.set_page(
        &child_a,
        FakePage::dom("<html><body>child a</body></html>").with_settle_delay_ms(120),
    );
    gateway.set_page(
        &root_b,
        FakePage::dom(&format!(
            r#"<html><body><a href="{child_b}">child</a></body></html>"#
        ))
        .with_settle_delay_ms(120),
    );
    gateway.set_page(
        &child_b,
        FakePage::dom("<html><body>child b</body></html>").with_settle_delay_ms(120),
    );
    register_gateway(domain_a, &gateway);
    register_gateway(domain_b, &gateway);

    let gate = RequestGate::new(1);
    let temp = TempDir::new("stage4-conc-render");
    let mut spec_a = spec_for(&root_a);
    spec_a.js_mode = JsMode::Always;
    spec_a.per_site_concurrency = 4;
    let mut spec_b = spec_for(&root_b);
    spec_b.run_id = Some("01900000-0000-7000-8000-000000000911".to_owned());
    spec_b.js_mode = JsMode::Always;
    spec_b.per_site_concurrency = 4;
    let (handle_a, _rx_a) = start_run(&temp.run_dir("run-a"), spec_a, Arc::clone(&gate)).await;
    let (handle_b, _rx_b) = start_run(&temp.run_dir("run-b"), spec_b, Arc::clone(&gate)).await;
    let snap_a = wait_run(&handle_a, Duration::from_secs(10)).await;
    let snap_b = wait_run(&handle_b, Duration::from_secs(10)).await;
    assert_eq!(snap_a.state, RunState::Completed);
    assert_eq!(snap_b.state, RunState::Completed);
    assert_eq!(snap_a.progress.done, 2);
    assert_eq!(snap_b.progress.done, 2);
    assert!(
        fixture.requests().is_empty(),
        "js_mode=always should render through the gateway without HTTP probes"
    );
    assert_eq!(gateway.render_calls().len(), 4);
    assert_eq!(
        gateway.max_active_renders(),
        1,
        "render slots plus the shared gate limit must serialize renders"
    );

    // A single run with higher per-site concurrency still has one render slot.
    let solo_gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    let domain_solo = "conc-render-solo.test";
    let root_solo = base_url(&fixture, domain_solo, "/start");
    let child_solo = base_url(&fixture, domain_solo, "/child");
    solo_gateway.set_page(
        &root_solo,
        FakePage::dom(&format!(
            r#"<html><body><a href="{child_solo}">child</a></body></html>"#
        ))
        .with_settle_delay_ms(80),
    );
    solo_gateway.set_page(
        &child_solo,
        FakePage::dom("<html><body>child</body></html>").with_settle_delay_ms(80),
    );
    register_gateway(domain_solo, &solo_gateway);
    let mut solo_spec = spec_for(&root_solo);
    solo_spec.run_id = Some("01900000-0000-7000-8000-000000000912".to_owned());
    solo_spec.js_mode = JsMode::Always;
    solo_spec.per_site_concurrency = 4;
    let (solo_handle, _solo_rx) =
        start_run(&temp.run_dir("solo"), solo_spec, RequestGate::new(4)).await;
    let solo_snapshot = wait_run(&solo_handle, Duration::from_secs(10)).await;
    assert_eq!(solo_snapshot.state, RunState::Completed);
    assert_eq!(solo_gateway.render_calls().len(), 2);
    assert_eq!(
        solo_gateway.max_active_renders(),
        1,
        "one render slot per run must serialize concurrent workers"
    );
}

#[tokio::test]
async fn service_unavailable_retries_are_parked_with_backoff_and_attempt_limit() {
    let fixture = FixtureServer::start().await;
    let host = "conc-503.test";
    let root = base_url(&fixture, host, "/retry503");
    fixture.set_sequence(
        host,
        "/retry503",
        vec![
            RouteSpec::empty(503),
            RouteSpec::empty(503),
            RouteSpec::html("<html><body>recovered after 503</body></html>"),
        ],
    );
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-conc-503");
    let run_dir = temp.run_dir("run");
    let (handle, _rx) = start_run(&run_dir, spec, RequestGate::new(4)).await;
    wait_for_count(&fixture, "/retry503", 1, Duration::from_secs(5)).await;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut parked = None;
    while Instant::now() < deadline {
        let connection = rusqlite::Connection::open_with_flags(
            run_dir.join("run.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open db");
        let row = connection
            .query_row(
                "SELECT state, lease_token, next_attempt_at FROM urls WHERE canonical_url = ?1",
                [&root],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .expect("row");
        if row.0 == "queued" && row.2.is_some() {
            parked = Some(row);
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let (_, lease, next_attempt) = parked.expect("503 retry must park durably");
    assert_eq!(lease, None);
    assert!(next_attempt.is_some());
    let snapshot = wait_run(&handle, Duration::from_secs(8)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(fixture.request_count("/retry503"), 3);
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open db");
    let (state, attempts): (String, i64) = connection
        .query_row(
            "SELECT state, attempt_count FROM urls WHERE canonical_url = ?1",
            [&root],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("row after recovery");
    assert_eq!(state, "done");
    assert_eq!(attempts, 3);
}

#[tokio::test]
async fn robots_pacing_reserves_after_gate_permit_contention() {
    let fixture = FixtureServer::start().await;
    let host_a = "conc-robots.test";
    let host_b = "conc-gatehold.test";
    let root_a = base_url(&fixture, host_a, "/");
    let root_b = base_url(&fixture, host_b, "/hold");
    fixture.set_robots(host_a, 200, "User-agent: *\nAllow: /\n");
    fixture.set_page(host_a, "/", "<html><body>robots paced</body></html>");
    fixture.set_route(
        host_b,
        "/hold",
        RouteSpec::html("<html><body>hold</body></html>").delay_ms(250),
    );
    let gate = RequestGate::new(1);
    let temp = TempDir::new("stage4-conc-robots-pace");
    let mut spec_b = spec_for(&root_b);
    spec_b.run_id = Some("01900000-0000-7000-8000-000000000921".to_owned());
    spec_b.per_site_concurrency = 1;
    spec_b.js_mode = JsMode::Never;
    let (handle_b, _rx_b) = start_run(&temp.run_dir("run-b"), spec_b, Arc::clone(&gate)).await;
    let hold_deadline = Instant::now() + Duration::from_secs(5);
    while !fixture
        .requests_for_host(host_b)
        .iter()
        .any(|request| request.path == "/hold")
        && Instant::now() < hold_deadline
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(fixture.request_count("/hold"), 1);
    let mut spec_a = spec_for(&root_a);
    spec_a.run_id = Some("01900000-0000-7000-8000-000000000922".to_owned());
    spec_a.per_site_concurrency = 1;
    spec_a.js_mode = JsMode::Never;
    spec_a.respect_robots_txt = true;
    spec_a.request_delay_ms = 250;
    let (handle_a, _rx_a) = start_run(&temp.run_dir("run-a"), spec_a, gate).await;
    let snap_a = wait_run(&handle_a, Duration::from_secs(8)).await;
    assert_eq!(snap_a.state, RunState::Completed);
    let snap_b = wait_run(&handle_b, Duration::from_secs(8)).await;
    assert_eq!(snap_b.state, RunState::Completed);
    let host_a_requests = fixture.requests_for_host(host_a);
    let paths: Vec<&str> = host_a_requests
        .iter()
        .map(|request| request.path.as_str())
        .collect();
    assert_eq!(paths, vec!["/robots.txt", "/"]);
    let spacing = host_a_requests[1].at.duration_since(host_a_requests[0].at);
    assert!(
        spacing >= Duration::from_millis(230),
        "robots pacing must stamp after gate acquisition; spacing was {spacing:?}"
    );
}

#[tokio::test]
async fn events_are_coalesced_batched_sequenced_and_live_queries_match_reader() {
    let fixture = FixtureServer::start().await;
    let host = "conc-events.test";
    let root = base_url(&fixture, host, "/");
    let mut links = String::new();
    for index in 0..24 {
        links.push_str(&format!(r#"<a href="/page/{index}">p{index}</a>"#));
        fixture.set_route(
            host,
            &format!("/page/{index}"),
            RouteSpec::html("<html><body><p>page</p></body></html>").delay_ms(60),
        );
    }
    fixture.set_page(host, "/", &format!("<html><body>{links}</body></html>"));
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 8;
    spec.js_mode = JsMode::Never;
    let temp = TempDir::new("stage4-conc-events");
    let run_dir = temp.run_dir("run");
    let (handle, mut rx) = start_run(&run_dir, spec, RequestGate::new(4)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 25);
    let events = drain_events(&mut rx);
    assert!(!events.is_empty());
    let seqs: Vec<u64> = events.iter().map(RunEvent::seq).collect();
    assert!(
        seqs.windows(2).all(|window| window[0] < window[1]),
        "event sequences must be strictly increasing: {seqs:?}"
    );
    let persisted = persisted_event_rows(&run_dir);
    assert_eq!(persisted.len(), events.len());
    for (event, (seq, kind, _)) in events.iter().zip(persisted.iter()) {
        assert_eq!(*seq, event.seq());
        assert_eq!(kind, event.event_type());
    }

    let mut log_entries = Vec::new();
    let mut run_log_events = 0_usize;
    for event in &events {
        if let RunEvent::RunLog { entries, .. } = event {
            run_log_events += 1;
            assert!(!entries.is_empty());
            log_entries.extend(entries.clone());
        }
    }
    assert!(run_log_events > 0);
    assert!(
        events.iter().any(|event| matches!(
            event,
            RunEvent::RunLog { entries, .. } if entries.len() > 1
        )),
        "log lines must be batched into shared run_log events"
    );
    assert_eq!(
        log_entries,
        handle.logs(None, 1000).await.expect("logs").items,
        "batched log events must match persisted logs"
    );

    let mut progress_times = Vec::new();
    let mut data_times = Vec::new();
    for (_, kind, at) in &persisted {
        match kind.as_str() {
            "run_progress" => progress_times.push(parse_ms(at)),
            "run_data_changed" => data_times.push(parse_ms(at)),
            _ => {}
        }
    }
    for times in [&progress_times, &data_times] {
        assert!(
            times.windows(2).all(|window| window[1] - window[0] >= 250),
            "high-frequency events must be coalesced to at most four per second: {times:?}"
        );
    }

    let finished = events
        .iter()
        .find_map(|event| match event {
            RunEvent::RunFinished {
                state,
                output_dir,
                progress,
                ..
            } => Some((*state, output_dir.clone(), progress.clone())),
            _ => None,
        })
        .expect("run_finished event");
    assert_eq!(finished.0, RunState::Completed);
    assert_eq!(finished.1, run_dir);
    assert_eq!(finished.2, snapshot.progress);

    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(reader.snapshot().expect("snapshot"), snapshot);
    assert_eq!(
        reader.config().expect("config"),
        handle.config().await.expect("handle config")
    );
    assert_eq!(
        reader.subdomains().expect("subdomains"),
        handle.subdomains().await.expect("handle subdomains")
    );
    let link_query = LinkQuery::new(LinkClassification::Internal);
    assert_eq!(
        reader.links(link_query.clone()).expect("links"),
        handle.links(link_query).await.expect("handle links")
    );
    let match_query = MatchQuery::default();
    assert_eq!(
        reader.matches(match_query.clone()).expect("matches"),
        handle.matches(match_query).await.expect("handle matches")
    );
    assert_eq!(
        reader.files(None).expect("files"),
        handle.files(None).await.expect("handle files")
    );
    assert_eq!(
        reader.logs(None, 1000).expect("logs"),
        handle.logs(None, 1000).await.expect("handle logs")
    );
}
