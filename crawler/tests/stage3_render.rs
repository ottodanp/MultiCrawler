mod fake_browser;
mod fixture_server;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fake_browser::{FakeError, FakeGateway, FakePage, FakeSubresource};
use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::browser::BrowserResourceType;
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::{
    CrawlError, CrawlHandle, CrawlRun, CrawlRunSpec, JsMode, LinkClassification, LinkKind,
    LinkQuery, MatchQuery, Pattern, PatternKind, PatternSet, RequestGate, RunEvent, RunReader,
    RunSecrets, RunState,
};
use tokio::sync::mpsc;
use uuid::Uuid;

// Opt-in real-browser tests share process-global test launch hooks; serialize
// them so `cargo test -- --ignored` is safe under the default test harness.
static REAL_BROWSER_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// RAII guard for process-global real-browser launch hooks. Resets profile root
/// and launch args on every exit path (including assertion panics).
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
fn browser_processes_matching(marker: &str) -> Vec<u32> {
    let escaped = marker.replace('\'', "''");
    let script = format!(
        "$needle = '{escaped}'; @(Get-CimInstance Win32_Process | Where-Object {{ $_.Name -match '^(chrome|msedge|chromium)\\.exe$' -and $_.CommandLine -and $_.CommandLine.Contains($needle) }} | Select-Object -ExpandProperty ProcessId) -join ','"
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
        .split(',')
        .filter_map(|part| part.trim().parse::<u32>().ok())
        .collect()
}

#[cfg(not(windows))]
fn browser_processes_matching(marker: &str) -> Vec<u32> {
    let output = std::process::Command::new("ps")
        .args(["-eo", "pid=,args="])
        .output()
        .expect("query browser processes");
    assert!(output.status.success(), "process query failed");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains(marker))
        .filter_map(|line| line.split_whitespace().next()?.parse::<u32>().ok())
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

fn pattern_set(pattern: &str) -> PatternSet {
    PatternSet {
        pattern_set_id: "01900000-0000-7000-8000-000000000901".to_owned(),
        name: "Flags".to_owned(),
        patterns: vec![Pattern {
            kind: PatternKind::Literal,
            pattern: pattern.to_owned(),
            case_sensitive: false,
        }],
        created_at: "2026-12-16T00:00:00Z".to_owned(),
        updated_at: "2026-12-16T00:00:00Z".to_owned(),
    }
}

fn spec_for(root_url: &str, js_mode: JsMode) -> CrawlRunSpec {
    CrawlRunSpec {
        run_id: Some("01900000-0000-7000-8000-000000000911".to_owned()),
        site_id: Some("01900000-0000-7000-8000-000000000912".to_owned()),
        batch_id: Some("01900000-0000-7000-8000-000000000913".to_owned()),
        root_url: root_url.to_owned(),
        js_mode,
        ..CrawlRunSpec::default()
    }
}

async fn start_run(run_dir: &Path, spec: CrawlRunSpec) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    start_run_with_gate(run_dir, spec, RequestGate::new(4)).await
}

async fn start_run_with_gate(
    run_dir: &Path,
    spec: CrawlRunSpec,
    gate: Arc<RequestGate>,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(1024);
    let handle = CrawlRun::start(run_dir, spec, RunSecrets::default(), gate, events_tx)
        .await
        .expect("start run");
    (handle, events_rx)
}

async fn wait_run(handle: &CrawlHandle, timeout: Duration) -> multicrawler_crawler::RunSnapshot {
    tokio::time::timeout(timeout, handle.wait())
        .await
        .expect("run wait timed out")
        .expect("run result")
}

fn read_manifest(run_dir: &Path) -> RunManifest {
    serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read run.json"))
        .expect("parse manifest")
}

fn list_files(root: &Path) -> Vec<String> {
    fn walk(root: &Path, current: &Path, out: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push(
                    path.strip_prefix(root)
                        .expect("relative")
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    let mut files = Vec::new();
    walk(root, root, &mut files);
    files.sort();
    files
}

fn register_fake(domain: &str, gateway: &Arc<FakeGateway>) {
    let dyn_gateway: Arc<dyn multicrawler_crawler::browser::BrowserGateway> = gateway.clone();
    multicrawler_crawler::browser::register_test_browser_gateway(domain, dyn_gateway);
}

#[tokio::test]
async fn auto_shell_renders_once_uses_dom_for_outputs_and_keeps_raw_http_body() {
    let fixture = FixtureServer::start().await;
    let host = "render-auto.test";
    let root = base_url(&fixture, host, "/");
    let shell_body =
        r#"<html><body><div id="root"></div><script src="/app.bundle.js"></script></body></html>"#;
    fixture.set_page(host, "/", shell_body);
    fixture.set_page(host, "/next", "<html><body>next static page</body></html>");
    fixture.set_route(
        host,
        "/app.bundle.js",
        RouteSpec {
            status: 200,
            body: b"console.log('app')".to_vec(),
            content_type: "application/javascript".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let outside = "outside-anchor.test";
    fixture.set_route(
        outside,
        "/landing",
        RouteSpec::html("<html><body>outside</body></html>"),
    );
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    let rendered_dom = format!(
        r#"<html><body><a href="/next">Next</a><a href="http://{outside}:{}/landing">Ext</a><p>renderedflag</p></body></html>"#,
        fixture.addr.port()
    );
    gateway.set_page(&root, FakePage::dom(&rendered_dom));
    register_fake(host, &gateway);
    let mut spec = spec_for(&root, JsMode::Auto);
    spec.save_raw_responses = true;
    spec.mirror_site = true;
    spec.pattern_sets = vec![pattern_set("renderedflag")];
    let temp = TempDir::new("stage3-render-auto");
    let run_dir = temp.run_dir("run");
    let (handle, mut events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let mut saw_matches_kind = false;
    let mut saw_files_kind = false;
    while let Ok(event) = events.try_recv() {
        if let RunEvent::RunDataChanged { kinds, .. } = event {
            saw_matches_kind |= kinds.contains(&multicrawler_crawler::DataKind::Matches);
            saw_files_kind |= kinds.contains(&multicrawler_crawler::DataKind::Files);
        }
    }
    assert!(saw_matches_kind, "run_data_changed should announce matches");
    assert!(saw_files_kind, "run_data_changed should announce files");
    assert_eq!(fixture.request_count("/"), 1, "one HTTP GET");
    assert_eq!(
        fixture.request_count("/next"),
        1,
        "rendered DOM link crawled"
    );
    assert_eq!(gateway.render_calls().len(), 1, "one browser navigation");
    assert_eq!(gateway.render_calls()[0], root);
    assert_eq!(gateway.shutdown_count(), 1);

    let internal = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await
        .expect("internal links");
    assert!(internal.items.iter().any(|row| {
        row.source_url == root
            && row.target_url == base_url(&fixture, host, "/next")
            && row.anchor_text == "Next"
            && row.kind == LinkKind::Link
    }));
    let matches = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    assert_eq!(matches.items.len(), 1);
    assert_eq!(matches.items[0].r#match, "renderedflag");
    assert_eq!(matches.items[0].url, root);
    let external = handle
        .links(LinkQuery::new(LinkClassification::External))
        .await
        .expect("external links");
    assert!(external.items.iter().any(|row| {
        row.source_url == root
            && row.target_url == format!("http://{outside}:{}/landing", fixture.addr.port())
            && row.kind == LinkKind::Link
    }));
    assert!(
        fixture.requests_for_host(outside).is_empty(),
        "external rendered anchor must never be fetched"
    );

    let manifest = read_manifest(&run_dir);
    assert_eq!(
        manifest.browser_version.as_deref(),
        Some("FakeChrome/159.0.0")
    );
    assert_eq!(manifest.counts.matches, 1);
    assert_eq!(manifest.counts.raw_skipped, 0);
    let root_mirror = manifest
        .files
        .iter()
        .find(|file| file.kind == "mirror" && file.path.ends_with("/index.html"))
        .expect("mirror root");
    assert_eq!(
        fs::read_to_string(run_dir.join(&root_mirror.path)).expect("mirror body"),
        rendered_dom
    );
    let raw_bodies: Vec<String> = manifest
        .files
        .iter()
        .filter(|file| file.kind == "raw")
        .map(|file| fs::read_to_string(run_dir.join(&file.path)).expect("raw body"))
        .collect();
    assert!(raw_bodies.iter().any(|body| body == shell_body));
    assert!(raw_bodies.iter().all(|body| body != &rendered_dom));
}

#[tokio::test]
async fn always_mode_skips_http_skips_raw_and_honors_final_history_url() {
    let fixture = FixtureServer::start().await;
    let host = "render-always.test";
    let start = base_url(&fixture, host, "/start");
    let final_url = base_url(&fixture, host, "/history/final");
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    let dom = r#"<html><body><a href="/linked">Linked</a><p>alwaysflag</p></body></html>"#;
    gateway.set_page(&start, FakePage::dom(dom).with_final_url(&final_url));
    register_fake(host, &gateway);
    let mut spec = spec_for(&start, JsMode::Always);
    spec.save_raw_responses = true;
    spec.mirror_site = true;
    spec.url_exclude_patterns = vec![r"/linked$".to_owned()];
    spec.pattern_sets = vec![pattern_set("alwaysflag")];
    let temp = TempDir::new("stage3-render-always");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(
        fixture.request_count("/start"),
        0,
        "always mode never HTTP probes"
    );
    assert_eq!(fixture.request_count("/history/final"), 0);
    assert_eq!(gateway.render_calls(), vec![start.clone()]);

    let internal = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await
        .expect("links");
    assert!(internal.items.iter().any(|row| {
        row.source_url == final_url && row.target_url == base_url(&fixture, host, "/linked")
    }));
    let matches = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    assert_eq!(matches.items.len(), 1);
    assert_eq!(matches.items[0].url, final_url);

    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.raw_skipped, 1);
    assert_eq!(manifest.counts.saved_files, 0);
    assert!(!run_dir.join("saved").exists());
    let mirror_files = list_files(&run_dir.join("mirror"));
    let expected_mirror = format!("{host}~p{}/history/final.html", fixture.addr.port());
    assert!(mirror_files.contains(&expected_mirror), "{mirror_files:?}");
    assert_eq!(
        fs::read_to_string(
            run_dir
                .join("mirror")
                .join(format!("{host}~p{}", fixture.addr.port()))
                .join("history/final.html")
        )
        .expect("mirror dom"),
        dom
    );
}

#[tokio::test]
async fn auto_render_failure_keeps_http_result_with_warning() {
    let fixture = FixtureServer::start().await;
    let host = "render-auto-fail.test";
    let root = base_url(&fixture, host, "/");
    let shell_body = r#"<html><body><div id="root"></div><script src="/app.bundle.js"></script><p>httpfallback</p></body></html>"#;
    fixture.set_page(host, "/", shell_body);
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(&root, FakePage::dom("").with_error(FakeError::Crashed));
    register_fake(host, &gateway);
    let mut spec = spec_for(&root, JsMode::Auto);
    spec.pattern_sets = vec![pattern_set("httpfallback")];
    let temp = TempDir::new("stage3-render-auto-fail");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.failed, 0);
    assert_eq!(gateway.render_calls().len(), 1);
    let matches = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    assert_eq!(matches.items.len(), 1);
    assert_eq!(matches.items[0].r#match, "httpfallback");
    let logs = handle.logs(None, 100).await.expect("logs");
    assert!(
        logs.items
            .iter()
            .any(|entry| entry.message.contains("keeping HTTP result")),
        "missing fallback warning: {:?}",
        logs.items.iter().map(|e| &e.message).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn auto_without_browser_warns_and_crawls_http_and_always_fails_start() {
    let fixture = FixtureServer::start().await;
    let host = "render-unavailable.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body><div id="root"></div><script src="/app.bundle.js"></script><p>httpflag</p></body></html>"#,
    );
    multicrawler_crawler::browser::register_test_browser_unavailable(host);
    let mut spec = spec_for(&root, JsMode::Auto);
    spec.pattern_sets = vec![pattern_set("httpflag")];
    let temp = TempDir::new("stage3-render-unavailable");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(fixture.request_count("/"), 1);
    let logs = handle.logs(None, 100).await.expect("logs");
    assert!(
        logs.items
            .iter()
            .any(|entry| entry.message.contains("No Chromium browser detected")),
        "missing no-browser warning"
    );
    let matches = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    assert_eq!(matches.items.len(), 1);

    let always_dir = temp.run_dir("always-run");
    let (events_tx, _events_rx) = mpsc::channel(16);
    let error = CrawlRun::start(
        &always_dir,
        spec_for(&root, JsMode::Always),
        RunSecrets::default(),
        RequestGate::new(2),
        events_tx,
    )
    .await
    .expect_err("always without browser fails at start");
    assert!(matches!(error, CrawlError::BrowserUnavailable { .. }));
    assert_eq!(error.code(), "browser_unavailable");
    assert!(
        !always_dir.join("run.db").exists(),
        "browser-unavailable rejection must not initialize run state"
    );
}

#[tokio::test]
async fn never_mode_fetches_http_only_and_never_launches_or_renders() {
    let fixture = FixtureServer::start().await;
    let host = "render-never.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body><div id="root"></div><script src="/app.bundle.js"></script></body></html>"#,
    );
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom("<html><body>should not render</body></html>"),
    );
    register_fake(host, &gateway);
    let temp = TempDir::new("stage3-render-never");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root, JsMode::Never)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(fixture.request_count("/"), 1);
    assert!(gateway.render_calls().is_empty());
    assert_eq!(
        gateway.shutdown_count(),
        0,
        "never mode does not touch browser"
    );
    let manifest = read_manifest(&run_dir);
    assert!(manifest.browser_version.is_none());
}

#[tokio::test]
async fn auto_static_article_never_renders() {
    let fixture = FixtureServer::start().await;
    let host = "render-static.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        "<html><body><article><h1>Article</h1><p>This static server-rendered article has plenty of real content and must not be rendered by a browser.</p></article></body></html>",
    );
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom("<html><body>should not render</body></html>"),
    );
    register_fake(host, &gateway);
    let temp = TempDir::new("stage3-render-static");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root, JsMode::Auto)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(fixture.request_count("/"), 1);
    assert!(gateway.render_calls().is_empty());
}

#[tokio::test]
async fn auto_two_crashes_disable_rendering_and_remaining_shells_use_http() {
    let fixture = FixtureServer::start().await;
    let host = "render-auto-crash.test";
    let root = base_url(&fixture, host, "/");
    let shell =
        r#"<html><body><div id="root"></div><script src="/app.bundle.js"></script></body></html>"#;
    fixture.set_page(host, "/", shell);
    let mut children = Vec::new();
    for index in 2..=4 {
        let url = base_url(&fixture, host, &format!("/s{index}"));
        fixture.set_page(host, &format!("/s{index}"), shell);
        children.push(url);
    }
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    let links = children
        .iter()
        .enumerate()
        .map(|(index, url)| format!(r#"<a href="{url}">s{}</a>"#, index + 2))
        .collect::<String>();
    gateway.set_page(
        &root,
        FakePage::dom(&format!("<html><body>{links}</body></html>")),
    );
    gateway.set_page(
        &children[0],
        FakePage::dom("").with_error(FakeError::Crashed),
    );
    gateway.set_page(
        &children[1],
        FakePage::dom("").with_error(FakeError::Crashed),
    );
    gateway.set_page(
        &children[2],
        FakePage::dom("<html><body>should not render</body></html>"),
    );
    register_fake(host, &gateway);
    let temp = TempDir::new("stage3-render-auto-crash");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root, JsMode::Auto)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(15)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.failed, 0);
    assert_eq!(snapshot.progress.done, 4);
    assert_eq!(
        gateway.render_calls().len(),
        3,
        "fourth shell must skip rendering"
    );
    for index in 2..=4 {
        assert_eq!(fixture.request_count(&format!("/s{index}")), 1);
    }
    let logs = handle.logs(None, 200).await.expect("logs");
    let messages: Vec<String> = logs
        .items
        .iter()
        .map(|entry| entry.message.clone())
        .collect();
    assert!(
        messages
            .iter()
            .any(|message| message.contains("Browser rendering disabled after 2 browser crashes")),
        "{messages:?}"
    );
}

#[tokio::test]
async fn auto_two_crashes_disable_rendering_and_always_failures_do_not_fall_back() {
    let fixture = FixtureServer::start().await;
    let host = "render-always-fail.test";
    let root = base_url(&fixture, host, "/");
    let p2 = base_url(&fixture, host, "/p2");
    let p3 = base_url(&fixture, host, "/p3");
    let p4 = base_url(&fixture, host, "/p4");
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom(&format!(
            r#"<html><body><a href="{p2}">p2</a><a href="{p3}">p3</a><a href="{p4}">p4</a></body></html>"#
        )),
    );
    gateway.set_page(&p2, FakePage::dom("").with_error(FakeError::Crashed));
    gateway.set_page(&p3, FakePage::dom("").with_error(FakeError::Crashed));
    gateway.set_page(&p4, FakePage::dom("<html><body>p4</body></html>"));
    register_fake(host, &gateway);
    let temp = TempDir::new("stage3-render-always-fail");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root, JsMode::Always)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(snapshot.progress.failed, 3);
    assert_eq!(
        gateway.render_calls().len(),
        3,
        "p4 must not invoke the browser"
    );
    assert_eq!(fixture.request_count("/"), 0);
    let logs = handle.logs(None, 200).await.expect("logs");
    let messages: Vec<String> = logs.items.iter().map(|e| e.message.clone()).collect();
    assert!(
        messages
            .iter()
            .any(|message| message.contains("Browser rendering disabled after 2 browser crashes")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("browser unavailable while rendering")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("Browser render failed")),
        "{messages:?}"
    );
}

#[tokio::test]
async fn always_render_timeout_fails_url_without_http_fallback() {
    let fixture = FixtureServer::start().await;
    let host = "render-timeout.test";
    let root = base_url(&fixture, host, "/");
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(&root, FakePage::dom("").with_error(FakeError::Timeout));
    register_fake(host, &gateway);
    let temp = TempDir::new("stage3-render-timeout");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root, JsMode::Always)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.failed, 1);
    assert_eq!(fixture.requests().len(), 0);
    let logs = handle.logs(None, 100).await.expect("logs");
    assert!(logs.items.iter().any(
        |entry| entry.message.contains("render_timeout") || entry.message.contains("timed out")
    ));
}

#[tokio::test]
async fn browser_interception_blocks_out_of_scope_excluded_pattern_and_robots_requests() {
    let fixture = FixtureServer::start().await;
    let host = "render-intercept.test";
    let blog = "blog.render-intercept.test";
    let outside = "outside-intercept.test";
    let root = base_url(&fixture, host, "/");
    let port = fixture.addr.port();
    fixture.set_robots(host, 200, "User-agent: *\nDisallow: /private.css\n");
    fixture.set_route(
        host,
        "/",
        RouteSpec::html(
            r#"<html><body><div id="root"></div><script src="/app.bundle.js"></script></body></html>"#,
        )
        .delay_ms(400),
    );
    for (h, path, body, content_type) in [
        (host, "/ok.png", b"PNGDATA".to_vec(), "image/png"),
        (host, "/private.css", b"body{}".to_vec(), "text/css"),
        (
            host,
            "/blocked-script.js",
            b"alert(1)".to_vec(),
            "application/javascript",
        ),
        (outside, "/ext.png", b"EXTERNAL".to_vec(), "image/png"),
        (
            blog,
            "/script.js",
            b"blog()".to_vec(),
            "application/javascript",
        ),
    ] {
        fixture.set_route(
            h,
            path,
            RouteSpec {
                status: 200,
                body,
                content_type: content_type.to_owned(),
                headers: Vec::new(),
                delay_ms: 0,
            },
        );
    }
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    let subresources = vec![
        FakeSubresource::new(
            &base_url(&fixture, host, "/ok.png"),
            BrowserResourceType::Image,
            true,
        ),
        FakeSubresource::new(
            &format!("http://{outside}:{port}/ext.png"),
            BrowserResourceType::Image,
            true,
        ),
        FakeSubresource::new(
            &format!("http://{blog}:{port}/script.js"),
            BrowserResourceType::Script,
            true,
        ),
        FakeSubresource::new(
            &base_url(&fixture, host, "/private.css"),
            BrowserResourceType::Stylesheet,
            true,
        ),
        FakeSubresource::new(
            &base_url(&fixture, host, "/blocked-script.js"),
            BrowserResourceType::Script,
            true,
        ),
    ];
    gateway.set_page(
        &root,
        FakePage::dom("<html><body>rendered</body></html>").with_subresources(subresources),
    );
    register_fake(host, &gateway);
    let mut spec = spec_for(&root, JsMode::Auto);
    spec.respect_robots_txt = true;
    spec.url_exclude_patterns = vec![r"blocked-script\.js$".to_owned()];
    let temp = TempDir::new("stage3-render-intercept");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    handle
        .exclude_subdomain(blog)
        .await
        .expect("exclude blog before render");
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(
        fixture.request_count("/ok.png"),
        1,
        "allowed subresource fetched"
    );
    assert_eq!(fixture.request_count("/private.css"), 0);
    assert_eq!(fixture.request_count("/blocked-script.js"), 0);
    assert_eq!(fixture.request_count("/ext.png"), 0);
    assert!(fixture.requests_for_host(outside).is_empty());
    assert!(fixture.requests_for_host(blog).is_empty());
    assert_eq!(
        gateway.performed_subresources(),
        vec![base_url(&fixture, host, "/ok.png")]
    );
    let blocked = gateway.blocked_requests();
    assert!(
        blocked
            .iter()
            .any(|(url, reason)| url.contains(outside) && reason == "out_of_scope")
    );
    assert!(
        blocked
            .iter()
            .any(|(url, reason)| url.contains(blog) && reason == "excluded_host")
    );
    assert!(
        blocked
            .iter()
            .any(|(url, reason)| url.contains("private.css") && reason == "robots_disallowed")
    );
    assert!(
        blocked
            .iter()
            .any(|(url, reason)| url.contains("blocked-script.js") && reason == "url_pattern")
    );
    let logs = handle.logs(None, 200).await.expect("logs");
    assert!(
        logs.items
            .iter()
            .any(|entry| entry.message.contains("Blocked browser request")
                && entry.message.contains("robots_disallowed")),
        "blocked request must be logged"
    );
}

#[tokio::test]
async fn browser_subresources_are_paced_and_settle_deadline_extends_while_pacing() {
    let fixture = FixtureServer::start().await;
    let host = "render-pacing.test";
    let root = base_url(&fixture, host, "/page");
    let sub1 = base_url(&fixture, host, "/sub1.png");
    let sub2 = base_url(&fixture, host, "/sub2.png");
    for path in ["/sub1.png", "/sub2.png"] {
        fixture.set_route(
            host,
            path,
            RouteSpec {
                status: 200,
                body: b"PNG".to_vec(),
                content_type: "image/png".to_owned(),
                headers: Vec::new(),
                delay_ms: 0,
            },
        );
    }
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom("<html><body>paced</body></html>")
            .with_subresources(vec![
                FakeSubresource::new(&sub1, BrowserResourceType::Image, true),
                FakeSubresource::new(&sub2, BrowserResourceType::Image, true),
            ])
            .with_settle_delay_ms(50)
            .with_hard_cap_ms(450),
    );
    register_fake(host, &gateway);
    let mut spec = spec_for(&root, JsMode::Always);
    spec.request_delay_ms = 250;
    let temp = TempDir::new("stage3-render-pacing");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(fixture.request_count("/sub1.png"), 1);
    assert_eq!(fixture.request_count("/sub2.png"), 1);
    let requests = fixture.requests();
    let first = requests
        .iter()
        .find(|request| request.path == "/sub1.png")
        .expect("sub1 request");
    let second = requests
        .iter()
        .find(|request| request.path == "/sub2.png")
        .expect("sub2 request");
    let gap = second.at.saturating_duration_since(first.at);
    assert!(
        gap >= Duration::from_millis(180),
        "subresources must be paced: gap={gap:?}"
    );
    assert_eq!(gateway.performed_subresources().len(), 2);
}

#[tokio::test]
async fn top_level_browser_redirect_to_external_records_redirect_without_fetching() {
    let fixture = FixtureServer::start().await;
    let host = "render-redirect.test";
    let outside = "outside-redirect.test";
    let root = base_url(&fixture, host, "/start");
    let target = format!("http://{outside}:{}/landing", fixture.addr.port());
    fixture.set_route(
        outside,
        "/landing",
        RouteSpec::html("<html><body>outside landing</body></html>"),
    );
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(&root, FakePage::dom("").with_redirect(&target));
    register_fake(host, &gateway);
    let temp = TempDir::new("stage3-render-redirect");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root, JsMode::Always)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(fixture.requests_for_host(outside).is_empty());
    let external = handle
        .links(LinkQuery::new(LinkClassification::External))
        .await
        .expect("external links");
    assert!(external.items.iter().any(|row| {
        row.source_url == root
            && row.target_url == target
            && row.kind == LinkKind::Redirect
            && row.anchor_text.is_empty()
    }));
    let (_, csv_rows) = {
        let bytes = fs::read(run_dir.join("links/external.csv")).expect("external csv");
        let mut reader = csv::ReaderBuilder::new().from_reader(&bytes[3..]);
        let records: Vec<csv::StringRecord> = reader
            .records()
            .collect::<Result<_, _>>()
            .expect("csv rows");
        ((), records)
    };
    assert!(csv_rows.iter().any(|row| row.get(3) == Some("redirect")));
}

#[tokio::test]
async fn top_level_browser_redirect_to_excluded_host_records_excluded_row() {
    let fixture = FixtureServer::start().await;
    let host = "render-redirect-excl.test";
    let blog = "blog.render-redirect-excl.test";
    let root = base_url(&fixture, host, "/start");
    let target = format!("http://{blog}:{}/landing", fixture.addr.port());
    fixture.set_route(
        blog,
        "/landing",
        RouteSpec::html("<html><body>blog landing</body></html>"),
    );
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom("")
            .with_redirect(&target)
            .with_pre_redirect_delay_ms(400),
    );
    register_fake(host, &gateway);
    let temp = TempDir::new("stage3-render-redirect-excl");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root, JsMode::Always)).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    while gateway.render_calls().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!gateway.render_calls().is_empty(), "render started");
    handle.exclude_subdomain(blog).await.expect("exclude blog");
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(fixture.requests_for_host(blog).is_empty());
    let excluded = handle
        .links(LinkQuery::new(LinkClassification::Excluded))
        .await
        .expect("excluded links");
    assert!(excluded.items.iter().any(|row| {
        row.source_url == root
            && row.target_url == target
            && row.kind == LinkKind::Redirect
            && row.exclusion_reason
                == Some(multicrawler_crawler::ExclusionReason::TargetHostExcluded)
    }));
    let external = handle
        .links(LinkQuery::new(LinkClassification::External))
        .await
        .expect("external links");
    assert!(external.items.is_empty());
    let (_, csv_rows) = {
        let bytes = fs::read(run_dir.join("links/excluded.csv")).expect("excluded csv");
        let mut reader = csv::ReaderBuilder::new().from_reader(&bytes[3..]);
        let records: Vec<csv::StringRecord> = reader
            .records()
            .collect::<Result<_, _>>()
            .expect("csv rows");
        ((), records)
    };
    assert!(
        csv_rows.iter().any(|row| row.get(3) == Some("redirect")
            && row.get(7) == Some("target_host_excluded"))
    );
    let reader = RunReader::open(&run_dir).expect("reader");
    let page = reader
        .matches(MatchQuery::default())
        .expect("reader matches");
    assert_eq!(page.coverage.pages_scanned, 0);
}

#[tokio::test]
async fn always_cross_host_final_url_mirrors_and_accounts_final_host() {
    let fixture = FixtureServer::start().await;
    let domain = "render-cross.test";
    let final_host = "other.render-cross.test";
    let port = fixture.addr.port();
    let root = base_url(&fixture, domain, "/start");
    let final_url = base_url(&fixture, final_host, "/landing");
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    let dom = r#"<html><body><a href="http://outside-cross.test/x">External</a><p>crossflag</p></body></html>"#;
    gateway.set_page(&root, FakePage::dom(dom).with_final_url(&final_url));
    register_fake(domain, &gateway);
    let mut spec = spec_for(&root, JsMode::Always);
    spec.mirror_site = true;
    spec.save_raw_responses = true;
    spec.pattern_sets = vec![pattern_set("crossflag")];
    let temp = TempDir::new("stage3-render-cross-always");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(snapshot.pause_reason.is_none());
    assert_eq!(gateway.render_calls(), vec![root.clone()]);
    let expected_mirror = format!("mirror/{final_host}~p{port}/landing.html");
    assert_eq!(
        fs::read_to_string(run_dir.join(&expected_mirror)).expect("cross-host mirror"),
        dom
    );
    let manifest = read_manifest(&run_dir);
    assert!(manifest.files.iter().any(|file| {
        file.kind == "mirror"
            && file.path == expected_mirror
            && file.host.as_deref() == Some(final_host)
    }));
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let mirror_content_type: Option<String> = connection
        .query_row(
            "SELECT content_type FROM artifacts WHERE kind = 'mirror' AND state = 'committed'",
            [],
            |row| row.get(0),
        )
        .expect("mirror artifact content type");
    assert_eq!(
        mirror_content_type.as_deref(),
        Some("text/html; charset=utf-8")
    );
    let matches = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    assert_eq!(matches.items.len(), 1);
    assert_eq!(matches.items[0].host, final_host);
    assert_eq!(matches.items[0].url, final_url);
    let external = handle
        .links(LinkQuery::new(LinkClassification::External))
        .await
        .expect("external links");
    assert!(
        external
            .items
            .iter()
            .any(|row| { row.source_url == final_url && row.source_host == final_host })
    );
    let subdomains = handle.subdomains().await.expect("subdomains");
    let start_record = subdomains
        .active
        .iter()
        .find(|record| record.host == domain)
        .expect("start host record");
    assert_eq!(
        (start_record.discovered_urls, start_record.crawled_urls),
        (1, 1)
    );
    let final_record = subdomains
        .active
        .iter()
        .find(|record| record.host == final_host)
        .expect("final host accounted");
    assert!(!final_record.is_root);
    assert_eq!(
        (final_record.discovered_urls, final_record.crawled_urls),
        (1, 1)
    );
}

#[tokio::test]
async fn auto_shell_cross_host_final_url_mirrors_and_accounts_final_host() {
    let fixture = FixtureServer::start().await;
    let domain = "render-auto-cross.test";
    let final_host = "other.render-auto-cross.test";
    let port = fixture.addr.port();
    let root = base_url(&fixture, domain, "/");
    let final_url = base_url(&fixture, final_host, "/final");
    let shell =
        r#"<html><body><div id="root"></div><script src="/app.bundle.js"></script></body></html>"#;
    fixture.set_page(domain, "/", shell);
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    let dom = "<html><body><p>autocrossflag</p></body></html>";
    gateway.set_page(&root, FakePage::dom(dom).with_final_url(&final_url));
    register_fake(domain, &gateway);
    let mut spec = spec_for(&root, JsMode::Auto);
    spec.mirror_site = true;
    spec.save_raw_responses = true;
    spec.pattern_sets = vec![pattern_set("autocrossflag")];
    let temp = TempDir::new("stage3-render-cross-auto");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(snapshot.pause_reason.is_none());
    assert_eq!(fixture.request_count("/"), 1);
    assert_eq!(gateway.render_calls(), vec![root.clone()]);
    let mirror_path = run_dir
        .join("mirror")
        .join(format!("{final_host}~p{port}"))
        .join("final.html");
    assert_eq!(fs::read_to_string(&mirror_path).expect("mirror"), dom);
    let matches = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    assert_eq!(matches.items.len(), 1);
    assert_eq!(matches.items[0].host, final_host);
    let manifest = read_manifest(&run_dir);
    assert!(
        manifest
            .files
            .iter()
            .any(|file| { file.kind == "raw" && file.host.as_deref() == Some(domain) })
    );
    assert!(
        manifest
            .files
            .iter()
            .any(|file| { file.kind == "mirror" && file.host.as_deref() == Some(final_host) })
    );
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let mirror_content_type: Option<String> = connection
        .query_row(
            "SELECT content_type FROM artifacts WHERE kind = 'mirror' AND state = 'committed'",
            [],
            |row| row.get(0),
        )
        .expect("mirror artifact content type");
    assert_eq!(
        mirror_content_type.as_deref(),
        Some("text/html; charset=utf-8")
    );
    let subdomains = handle.subdomains().await.expect("subdomains");
    for host in [domain, final_host] {
        let record = subdomains
            .active
            .iter()
            .find(|record| record.host == host)
            .unwrap_or_else(|| panic!("missing host {host}"));
        assert_eq!(
            (record.discovered_urls, record.crawled_urls),
            (1, 1),
            "{host}"
        );
    }
}

#[tokio::test]
async fn browser_render_robots_fetch_with_single_global_slot_does_not_deadlock() {
    let fixture = FixtureServer::start().await;
    let host = "render-robots-gate.test";
    let sub = "sub.render-robots-gate.test";
    let root = base_url(&fixture, host, "/page");
    fixture.set_robots(host, 404, "");
    fixture.set_robots(sub, 200, "User-agent: *\nAllow: /\n");
    fixture.set_route(
        sub,
        "/style.css",
        RouteSpec {
            status: 200,
            body: b"body{}".to_vec(),
            content_type: "text/css".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom("<html><body>ok</body></html>").with_subresources(vec![
            FakeSubresource::new(
                &base_url(&fixture, sub, "/style.css"),
                BrowserResourceType::Stylesheet,
                true,
            ),
        ]),
    );
    register_fake(host, &gateway);
    let mut spec = spec_for(&root, JsMode::Always);
    spec.respect_robots_txt = true;
    let temp = TempDir::new("stage3-render-robots-gate");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run_with_gate(&run_dir, spec, RequestGate::new(1)).await;
    let snapshot = tokio::time::timeout(Duration::from_secs(5), handle.wait())
        .await
        .expect("render must not deadlock the single global slot")
        .expect("run result");
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(fixture.request_count("/style.css"), 1);
    assert!(
        fixture
            .requests_for_host(sub)
            .iter()
            .any(|request| request.path == "/robots.txt"),
        "uncached render-origin robots fetch should use HTTP without a second global permit"
    );
    assert_eq!(gateway.performed_subresources().len(), 1);
}

#[tokio::test]
async fn cancelling_during_render_robots_wait_is_prompt() {
    let fixture = FixtureServer::start().await;
    let host = "render-cancel-robots.test";
    let sub = "slow.render-cancel-robots.test";
    let root = base_url(&fixture, host, "/page");
    fixture.set_robots(host, 200, "User-agent: *\nAllow: /\n");
    fixture.set_route(
        sub,
        "/robots.txt",
        RouteSpec::text("User-agent: *\nAllow: /\n").delay_ms(5000),
    );
    fixture.set_route(
        sub,
        "/asset.js",
        RouteSpec {
            status: 200,
            body: b"console.log(1)".to_vec(),
            content_type: "application/javascript".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom("<html><body>cancel</body></html>").with_subresources(vec![
            FakeSubresource::new(
                &base_url(&fixture, sub, "/asset.js"),
                BrowserResourceType::Script,
                true,
            ),
        ]),
    );
    register_fake(host, &gateway);
    let mut spec = spec_for(&root, JsMode::Always);
    spec.respect_robots_txt = true;
    let temp = TempDir::new("stage3-render-cancel-robots");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run_with_gate(&run_dir, spec, RequestGate::new(2)).await;
    let deadline = Instant::now() + Duration::from_secs(3);
    while !fixture
        .requests_for_host(sub)
        .iter()
        .any(|request| request.path == "/robots.txt")
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        fixture
            .requests_for_host(sub)
            .iter()
            .any(|request| request.path == "/robots.txt"),
        "robots fetch should be in flight"
    );
    let started = Instant::now();
    let snapshot = tokio::time::timeout(Duration::from_secs(2), handle.cancel())
        .await
        .expect("cancel should abort prompt")
        .expect("cancel result");
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "cancel took {:?}",
        started.elapsed()
    );
    assert_eq!(snapshot.state, RunState::Cancelled);
    assert_eq!(snapshot.progress.done, 0);
    assert_eq!(fixture.request_count("/asset.js"), 0);
}

#[tokio::test]
async fn cancelling_during_render_pacing_wait_is_prompt() {
    let fixture = FixtureServer::start().await;
    let host = "render-cancel-pacing.test";
    let root = base_url(&fixture, host, "/page");
    let asset = base_url(&fixture, host, "/pace.png");
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom("<html><body>cancel pacing</body></html>").with_subresources(vec![
            FakeSubresource::new(&asset, BrowserResourceType::Image, false),
        ]),
    );
    register_fake(host, &gateway);
    let mut spec = spec_for(&root, JsMode::Always);
    spec.request_delay_ms = 5_000;
    let temp = TempDir::new("stage3-render-cancel-pacing");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let deadline = Instant::now() + Duration::from_secs(2);
    while gateway.render_calls().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(gateway.render_calls().len(), 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        gateway.performed_subresources().is_empty(),
        "subresource should still be waiting on per-origin pacing"
    );
    let started = Instant::now();
    let snapshot = tokio::time::timeout(Duration::from_secs(2), handle.cancel())
        .await
        .expect("cancel should abort pacing wait promptly")
        .expect("cancel result");
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "cancel took {:?}",
        started.elapsed()
    );
    assert_eq!(snapshot.state, RunState::Cancelled);
    assert_eq!(snapshot.progress.done, 0);
    assert_eq!(fixture.request_count("/pace.png"), 0);
    assert!(gateway.performed_subresources().is_empty());
}

#[tokio::test]
async fn always_cancellation_during_render_does_not_commit_partial_page() {
    let fixture = FixtureServer::start().await;
    let host = "render-cancel-always.test";
    let root = base_url(&fixture, host, "/");
    let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
    gateway.set_page(
        &root,
        FakePage::dom("<html><body><p>partialflag</p></body></html>").with_settle_delay_ms(500),
    );
    register_fake(host, &gateway);
    let mut spec = spec_for(&root, JsMode::Always);
    spec.mirror_site = true;
    spec.pattern_sets = vec![pattern_set("partialflag")];
    let temp = TempDir::new("stage3-render-cancel-always");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let deadline = Instant::now() + Duration::from_secs(2);
    while gateway.render_calls().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(gateway.render_calls().len(), 1);
    let snapshot = tokio::time::timeout(Duration::from_secs(3), handle.cancel())
        .await
        .expect("cancel completes")
        .expect("cancel result");
    assert_eq!(snapshot.state, RunState::Cancelled);
    assert_eq!(snapshot.progress.done, 0);
    assert_eq!(snapshot.progress.queued, 1);
    let matches = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    assert!(matches.items.is_empty());
    assert_eq!(matches.coverage.pages_scanned, 0);
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.done, 0);
    assert_eq!(manifest.counts.matches, 0);
    assert!(manifest.files.is_empty());
    assert!(!run_dir.join("mirror").exists() || list_files(&run_dir.join("mirror")).is_empty());
}

#[tokio::test]
async fn auto_timeout_and_failed_render_fall_back_to_http_with_warnings() {
    let fixture = FixtureServer::start().await;
    let cases = [
        (
            "render-auto-timeout.test",
            FakeError::Timeout,
            "render_timeout",
        ),
        (
            "render-auto-failed.test",
            FakeError::Failed,
            "render_failed",
        ),
    ];
    for (host, error, expected_label) in cases {
        let root = base_url(&fixture, host, "/");
        fixture.set_page(
            host,
            "/",
            r#"<html><body><div id="root"></div><script src="/app.bundle.js"></script><p>httpfallbackflag</p></body></html>"#,
        );
        let gateway = Arc::new(FakeGateway::new("FakeChrome/159.0.0"));
        gateway.set_page(&root, FakePage::dom("").with_error(error));
        register_fake(host, &gateway);
        let mut spec = spec_for(&root, JsMode::Auto);
        spec.pattern_sets = vec![pattern_set("httpfallbackflag")];
        let temp = TempDir::new(&format!("stage3-render-{host}"));
        let run_dir = temp.run_dir("run");
        let (handle, _events) = start_run(&run_dir, spec).await;
        let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
        assert_eq!(snapshot.state, RunState::Completed, "{host}");
        assert_eq!(snapshot.progress.failed, 0, "{host}");
        assert_eq!(gateway.render_calls().len(), 1, "{host}");
        let matches = handle
            .matches(MatchQuery::default())
            .await
            .expect("matches");
        assert_eq!(matches.items.len(), 1, "{host}");
        assert_eq!(matches.items[0].r#match, "httpfallbackflag", "{host}");
        let logs = handle.logs(None, 100).await.expect("logs");
        assert!(
            logs.items.iter().any(|entry| {
                entry.message.contains("keeping HTTP result")
                    && entry.message.contains(expected_label)
            }),
            "{host}: {:?}",
            logs.items
                .iter()
                .map(|entry| &entry.message)
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn profile_preferences_disable_password_storage_and_autofill() {
    let temp = TempDir::new("profile-prefs");
    let profile = temp.path.join("profile");
    fs::create_dir_all(profile.join("Default")).expect("default dir");
    fs::write(
        profile.join("Default/Preferences"),
        r#"{"keep":true,"profile":{"keep_profile":true,"password_manager_enabled":true},"autofill":{"keep_autofill":true}}"#,
    )
    .expect("seed prefs");
    multicrawler_crawler::browser::chromium::prepare_profile_preferences(&profile)
        .expect("prepare preferences");
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(profile.join("Default/Preferences")).expect("read prefs"))
            .expect("json");
    assert_eq!(value["keep"], true);
    assert_eq!(value["credentials_enable_service"], false);
    assert_eq!(value["credentials_enable_autofill"], false);
    assert_eq!(value["profile"]["keep_profile"], true);
    assert_eq!(value["profile"]["password_manager_enabled"], false);
    assert_eq!(value["profile"]["password_manager_leak_detection"], false);
    assert_eq!(value["autofill"]["keep_autofill"], true);
    assert_eq!(value["autofill"]["enabled"], false);
    assert_eq!(value["autofill"]["profile_enabled"], false);
    multicrawler_crawler::browser::chromium::prepare_profile_preferences(&profile)
        .expect("idempotent preferences");
    assert!(
        fs::read_dir(profile.join("Default"))
            .expect("default dir")
            .flatten()
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".Preferences.tmp-")),
        "no temporary preference file should remain"
    );
}

#[test]
fn profile_preferences_corrupt_file_is_reset_atomically() {
    let temp = TempDir::new("profile-prefs-corrupt");
    let profile = temp.path.join("profile");
    fs::create_dir_all(profile.join("Default")).expect("default dir");
    fs::write(profile.join("Default/Preferences"), b"{not valid json").expect("seed corrupt prefs");
    multicrawler_crawler::browser::chromium::prepare_profile_preferences(&profile)
        .expect("corrupt preferences should reset safely");
    let value: serde_json::Value =
        serde_json::from_slice(&fs::read(profile.join("Default/Preferences")).expect("read prefs"))
            .expect("resanitized preferences json");
    assert_eq!(value["credentials_enable_service"], false);
    assert_eq!(value["credentials_enable_autofill"], false);
    assert_eq!(value["profile"]["password_manager_enabled"], false);
    assert_eq!(value["autofill"]["enabled"], false);
    assert_eq!(value["autofill"]["profile_enabled"], false);
}

#[tokio::test]
#[ignore = "requires an installed Chrome, Edge, or Chromium and loopback fixture"]
async fn real_installed_chromium_renders_spa_shell_and_closes_cleanly() {
    let _real_browser_guard = REAL_BROWSER_TEST_LOCK.lock().await;
    let fixture = FixtureServer::start().await;
    let host = "real-render.test";
    let outside = "outside-real.test";
    let port = fixture.addr.port();
    let root = base_url(&fixture, host, "/");
    fixture.set_robots(host, 200, "User-agent: *\nDisallow: /private.css\n");
    let shell = format!(
        r#"<html><head><title>SPA</title>
        <link rel="stylesheet" href="/private.css">
    </head><body>
        <div id="root"></div>
        <img src="/ok.png">
        <img src="http://{outside}:{port}/ext.png">
        <script>
            alert('dismiss me');
            setTimeout(function () {{
                document.getElementById('root').innerHTML =
                    '<a href="/page2">Rendered Link</a><p>realbrowserflag</p>';
            }}, 200);
        </script>
    </body></html>"#
    );
    fixture.set_page(host, "/", &shell);
    let page_two = r#"<html><body><p>page two static</p><div id="second"></div>
        <script>document.getElementById('second').textContent = 'secondrealflag';</script>
    </body></html>"#;
    fixture.set_page(host, "/page2", page_two);
    fixture.set_route(
        host,
        "/ok.png",
        RouteSpec {
            status: 200,
            body: b"OKPNG".to_vec(),
            content_type: "image/png".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    fixture.set_route(
        host,
        "/private.css",
        RouteSpec {
            status: 200,
            body: b"body{}".to_vec(),
            content_type: "text/css".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    fixture.set_route(
        outside,
        "/ext.png",
        RouteSpec {
            status: 200,
            body: b"EXTPNG".to_vec(),
            content_type: "image/png".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let temp = TempDir::new("stage3-real-browser");
    let profile_root = temp.path.join("profiles");
    fs::create_dir_all(&profile_root).expect("profile root");
    let _hooks = RealBrowserHooks::install(
        &profile_root,
        [format!(
            "--host-resolver-rules=MAP {host} 127.0.0.1, MAP {outside} 127.0.0.1"
        )],
    );
    let mut spec = spec_for(&root, JsMode::Auto);
    spec.save_raw_responses = true;
    spec.mirror_site = true;
    spec.respect_robots_txt = true;
    spec.pattern_sets = vec![pattern_set("realbrowserflag")];
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec).await;
    let snapshot = wait_run(&handle, Duration::from_secs(60)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.failed, 0);
    let matches = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    assert_eq!(matches.items.len(), 1, "rendered delayed flag extracted");
    assert_eq!(matches.items[0].r#match, "realbrowserflag");
    let internal = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await
        .expect("links");
    assert!(internal.items.iter().any(|row| {
        row.source_url == root
            && row.target_url == base_url(&fixture, host, "/page2")
            && row.anchor_text == "Rendered Link"
    }));
    let manifest = read_manifest(&run_dir);
    let version = manifest
        .browser_version
        .as_deref()
        .expect("browser version recorded");
    assert!(
        version.contains("Chrome") || version.contains("Edge") || version.contains("Chromium"),
        "unexpected browser version label: {version}"
    );
    let site_key = multicrawler_crawler::browser::browser_site_key(host);
    let profile_dir = profile_root.join(&site_key);
    assert!(profile_dir.is_dir(), "dedicated profile directory missing");
    assert!(
        fs::read_dir(&profile_dir)
            .expect("profile dir readable")
            .next()
            .is_some(),
        "browser should populate the dedicated profile directory"
    );
    let root_mirror = manifest
        .files
        .iter()
        .find(|file| file.kind == "mirror" && file.path.ends_with("/index.html"))
        .expect("mirror root");
    let mirrored = fs::read_to_string(run_dir.join(&root_mirror.path)).expect("mirror body");
    assert!(mirrored.contains("realbrowserflag"));
    assert!(mirrored.contains("Rendered Link"));
    let raw_bodies: Vec<String> = manifest
        .files
        .iter()
        .filter(|file| file.kind == "raw")
        .map(|file| fs::read_to_string(run_dir.join(&file.path)).expect("raw body"))
        .collect();
    assert!(raw_bodies.iter().any(|body| body == &shell));
    assert!(
        fixture.request_count("/ok.png") >= 1,
        "in-scope image should be allowed"
    );
    assert_eq!(
        fixture.request_count("/private.css"),
        0,
        "robots-disallowed stylesheet must be blocked in the browser"
    );
    assert!(
        fixture.requests_for_host(outside).is_empty(),
        "external browser image must be blocked before leaving the machine"
    );
    let logs = handle.logs(None, 200).await.expect("logs");
    let messages: Vec<String> = logs
        .items
        .iter()
        .map(|entry| entry.message.clone())
        .collect();
    assert!(
        messages
            .iter()
            .any(|message| message.contains("Blocked browser request")
                && message.contains("out_of_scope")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("robots_disallowed")),
        "{messages:?}"
    );
    // Verify the profile lock was released and the same profile can launch a
    // second real browser render session after the first shutdown.
    let second_run = temp.run_dir("run2");
    let second_root = base_url(&fixture, host, "/page2");
    let mut second_spec = spec_for(&second_root, JsMode::Always);
    second_spec.save_raw_responses = false;
    second_spec.mirror_site = false;
    second_spec.pattern_sets = vec![pattern_set("secondrealflag")];
    let (second_handle, _second_events) = start_run(&second_run, second_spec).await;
    let second_snapshot = wait_run(&second_handle, Duration::from_secs(60)).await;
    assert_eq!(second_snapshot.state, RunState::Completed);
    let second_matches = second_handle
        .matches(MatchQuery::default())
        .await
        .expect("second matches");
    assert_eq!(
        second_matches.items.len(),
        1,
        "second real browser render should execute page script"
    );
    assert_eq!(second_matches.items[0].r#match, "secondrealflag");
    let second_manifest = read_manifest(&second_run);
    assert!(
        second_manifest.browser_version.is_some(),
        "second run must launch the real browser again"
    );
    let prefs: serde_json::Value = serde_json::from_slice(
        &fs::read(profile_dir.join("Default/Preferences")).expect("profile preferences"),
    )
    .expect("profile preferences json");
    assert_eq!(prefs["credentials_enable_service"], false);
    assert_eq!(prefs["credentials_enable_autofill"], false);
    assert_no_browser_processes_for_profile(&profile_root).await;
}

#[tokio::test]
#[ignore = "requires an installed Chrome, Edge, or Chromium and loopback fixture"]
async fn real_installed_chromium_blocks_top_level_external_redirect() {
    let _real_browser_guard = REAL_BROWSER_TEST_LOCK.lock().await;
    let fixture = FixtureServer::start().await;
    let host = "real-redirect.test";
    let outside = "outside-real-redirect.test";
    let port = fixture.addr.port();
    let root = base_url(&fixture, host, "/redir");
    let target = format!("http://{outside}:{port}/landing");
    fixture.set_redirect(host, "/redir", &target);
    fixture.set_route(
        outside,
        "/landing",
        RouteSpec::html("<html><body>outside landing</body></html>"),
    );
    let temp = TempDir::new("stage3-real-browser-redirect");
    let profile_root = temp.path.join("profiles");
    fs::create_dir_all(&profile_root).expect("profile root");
    let _hooks = RealBrowserHooks::install(
        &profile_root,
        [format!(
            "--host-resolver-rules=MAP {host} 127.0.0.1, MAP {outside} 127.0.0.1"
        )],
    );
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root, JsMode::Always)).await;
    let snapshot = wait_run(&handle, Duration::from_secs(40)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(
        fixture.requests_for_host(outside).is_empty(),
        "external redirect target must never be requested"
    );
    let external = handle
        .links(LinkQuery::new(LinkClassification::External))
        .await
        .expect("external links");
    assert!(
        external.items.iter().any(|row| {
            row.source_url == root
                && row.target_url == target
                && row.kind == LinkKind::Redirect
                && row.anchor_text.is_empty()
        }),
        "{:?}",
        external.items
    );
    let logs = handle.logs(None, 100).await.expect("logs");
    assert!(
        logs.items
            .iter()
            .any(|entry| entry.message.contains("out_of_scope")),
        "blocked redirect should be logged"
    );
    assert_no_browser_processes_for_profile(&profile_root).await;
}
