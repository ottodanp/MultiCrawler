//! Security and secret-redaction integration coverage for Stage 5 U12.
//!
//! Uses only the loopback fixture server, a deterministic fake browser gateway,
//! and temporary directories; no real user profile, secret store, or network.

mod fixture_server;
mod session_gateway;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::browser::chromium::prepare_profile_preferences;
use multicrawler_crawler::browser::session::{BrowserCookie, SessionSnapshot};
use multicrawler_crawler::browser::{
    BrowserGateway, register_test_browser_gateway, set_test_browser_profile_root,
};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::store::Store;
use multicrawler_crawler::store::queries::NewRun;
use multicrawler_crawler::{
    CrawlError, CrawlHandle, CrawlRun, CrawlRunSpec, JsMode, LinkClassification, LinkQuery,
    LogLevel, MatchQuery, Pattern, PatternKind, PatternSet, PauseReason, PendingVerification,
    RequestGate, RunEvent, RunReader, RunSecrets, RunSnapshot, RunState, VerificationOutcome,
};
use session_gateway::SessionGateway;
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

struct TestBrowserHooks;

impl TestBrowserHooks {
    fn install(profile_root: &Path) -> Self {
        set_test_browser_profile_root(Some(profile_root));
        Self
    }
}

impl Drop for TestBrowserHooks {
    fn drop(&mut self) {
        set_test_browser_profile_root(None);
        multicrawler_crawler::browser::clear_test_browser_gateways();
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

fn pattern_set(pattern: &str) -> PatternSet {
    PatternSet {
        pattern_set_id: Uuid::now_v7().to_string(),
        name: "SecurityFlags".to_owned(),
        patterns: vec![Pattern {
            kind: PatternKind::Literal,
            pattern: pattern.to_owned(),
            case_sensitive: false,
        }],
        created_at: "2026-12-16T00:00:00Z".to_owned(),
        updated_at: "2026-12-16T00:00:00Z".to_owned(),
    }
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

fn session_snapshot(cookies: Vec<BrowserCookie>) -> SessionSnapshot {
    SessionSnapshot {
        cookies,
        user_agent: Some("SecurityFixtureAgent/1.0".to_owned()),
        client_hints: vec![("sec-ch-ua-mobile".to_owned(), "?0".to_owned())],
    }
}

fn challenge_route() -> RouteSpec {
    RouteSpec::html(
        "<html><head><title>Just a moment...</title></head><body>Checking your browser before accessing the site</body></html>",
    )
    .status(403)
    .header("cf-mitigated", "challenge")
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
            match rx.recv().await {
                Some(event) => history.push(event),
                None => tokio::task::yield_now().await,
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
                    RunEvent::VerificationResolved { outcome: seen, .. } if *seen == outcome
                )
            }) {
                return;
            }
            match rx.recv().await {
                Some(event) => history.push(event),
                None => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .expect("timed out waiting for verification_resolved");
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

fn read_bytes_with_retry(path: &Path) -> Option<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        match fs::read(path) {
            Ok(bytes) => return Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(error) => {
                let transient = error.kind() == io::ErrorKind::PermissionDenied
                    || matches!(error.raw_os_error(), Some(32 | 33));
                if !transient || Instant::now() >= deadline {
                    panic!("could not read {}: {error}", path.display());
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

fn contains_bytes(haystack: &[u8], needle: &str) -> bool {
    let needle = needle.as_bytes();
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn assert_canary_absent_from_tree(root: &Path, canary: &str) -> usize {
    let mut scanned = 0_usize;
    for path in collect_files(root) {
        let Some(bytes) = read_bytes_with_retry(&path) else {
            continue;
        };
        assert!(
            !contains_bytes(&bytes, canary),
            "secret canary leaked into {}",
            path.display()
        );
        assert!(
            !path.to_string_lossy().contains(canary),
            "secret canary leaked into file name {}",
            path.display()
        );
        scanned += 1;
    }
    assert!(scanned > 0, "no files scanned under {}", root.display());
    scanned
}

fn assert_sqlite_files_scanned(run_dir: &Path, canary: &str) {
    let main = run_dir.join("run.db");
    let main_bytes = read_bytes_with_retry(&main).expect("run.db exists and is readable");
    assert!(!main_bytes.is_empty(), "run.db must contain SQLite bytes");
    assert!(
        !contains_bytes(&main_bytes, canary),
        "secret canary leaked into run.db"
    );
    for suffix in ["run.db-wal", "run.db-shm"] {
        let sidecar = run_dir.join(suffix);
        if sidecar.exists()
            && let Some(bytes) = read_bytes_with_retry(&sidecar)
        {
            assert!(
                !contains_bytes(&bytes, canary),
                "secret canary leaked into {}",
                sidecar.display()
            );
        }
    }
}

#[tokio::test]
async fn imported_and_harvested_cookie_canaries_never_leak_through_engine_outputs() {
    let fixture = FixtureServer::start().await;
    let external_fixture = FixtureServer::start().await;
    let domain = "sec-stage5.test";
    let host = domain;
    let sub_host = "sub.sec-stage5.test";
    let outside_host = "outside-sec.test";
    let imported_canary = "imported-cookie-canary-5511";
    let harvested_canary = "harvested-cookie-canary-7722";
    let other_host_canary = "other-host-cookie-canary-9933";
    let short_import = "z9";

    let root_url = base_url(&fixture, host, "/");
    let next_url = base_url(&fixture, host, "/next");
    let sub_url = base_url(&fixture, sub_host, "/sub");
    let outside_url = base_url(&external_fixture, outside_host, "/outside");
    let asset_url = base_url(&fixture, host, "/pixel.png");

    let resumed_page = format!(
        r#"<html><body><p>security stage5flag root page</p>
        <a href="{next_url}">Next</a>
        <a href="{sub_url}">Sub</a>
        <a href="{outside_url}">Outside</a>
        <img src="{asset_url}" alt="pixel">
        </body></html>"#
    );
    fixture.set_sequence(
        host,
        "/",
        vec![challenge_route(), RouteSpec::html(&resumed_page)],
    );
    fixture.set_page(
        host,
        "/next",
        &format!(
            r#"<html><body><p>next stage5flag page</p><a href="{root_url}">Home</a></body></html>"#
        ),
    );
    fixture.set_page(
        sub_host,
        "/sub",
        &format!(
            r#"<html><body><p>sub stage5flag page</p><a href="{root_url}">Home</a></body></html>"#
        ),
    );
    fixture.set_route(
        host,
        "/pixel.png",
        RouteSpec {
            status: 200,
            body: b"PNGDATA".to_vec(),
            content_type: "image/png".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    external_fixture.set_page(
        outside_host,
        "/outside",
        "<html><body>outside</body></html>",
    );

    let gateway = Arc::new(SessionGateway::new("FakeChrome/159.0.0"));
    gateway.push_verification_harvest(Ok(session_snapshot(vec![
        cookie("session", harvested_canary, host, true, "/", false, true),
        cookie(
            "session",
            other_host_canary,
            sub_host,
            true,
            "/",
            false,
            true,
        ),
    ])));
    let dyn_gateway: Arc<dyn BrowserGateway> = gateway.clone();
    register_test_browser_gateway(domain, dyn_gateway);

    let temp = TempDir::new("security-redaction");
    let profile_root = temp.path.join("profiles");
    fs::create_dir_all(&profile_root).expect("profile root");
    fs::create_dir_all(profile_root.join("Default")).expect("profile default");
    fs::write(
        profile_root.join("Default/Preferences"),
        br#"{"keep":true}"#,
    )
    .expect("seed profile preferences");
    let _hooks = TestBrowserHooks::install(&profile_root);

    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root_url);
    spec.save_raw_responses = true;
    spec.mirror_site = true;
    spec.pattern_sets = vec![pattern_set("stage5flag")];
    let secrets = RunSecrets {
        imported_cookie_header: Some(format!(
            "session={imported_canary}; theme=dark; sid={short_import}"
        )),
    };
    let secrets_debug = format!("{secrets:?}");
    for canary in [imported_canary, harvested_canary, other_host_canary] {
        assert!(
            !secrets_debug.contains(canary),
            "RunSecrets Debug leaked secret"
        );
    }
    assert!(!secrets_debug.contains(short_import));

    let (handle, mut rx) = start_run(&run_dir, spec, secrets).await;
    let mut events = Vec::new();
    let pending = wait_for_required(&mut rx, &mut events, Duration::from_secs(5)).await;
    assert_eq!(pending.host, host);
    assert_eq!(pending.attempt, 1);
    assert!(
        gateway.launch_calls().is_empty(),
        "verification browser must not open automatically"
    );
    handle
        .begin_verification()
        .await
        .expect("begin verification");
    handle
        .complete_verification()
        .await
        .expect("complete verification");
    wait_for_resolution(
        &mut rx,
        &mut events,
        VerificationOutcome::Resumed,
        Duration::from_secs(5),
    )
    .await;
    let snapshot = wait_run(&handle, Duration::from_secs(15)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 3, "root, next, and sub pages");
    assert_eq!(snapshot.progress.failed, 0);
    assert_eq!(snapshot.pending_verification, None);
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }

    // Request-side proof that both cookies were actually used, with the
    // imported cookie remaining host-only and the same-name other-host cookie
    // not clobbering either the retry or the subdomain request.
    let root_requests = fixture.requests_for_host(host);
    let root_page_requests: Vec<_> = root_requests
        .iter()
        .filter(|request| request.path == "/")
        .collect();
    assert_eq!(root_page_requests.len(), 2, "challenge + retry");
    let first_cookie = root_page_requests[0].cookie.as_deref().unwrap_or_default();
    assert!(
        first_cookie.contains(&format!("session={imported_canary}")),
        "{first_cookie}"
    );
    assert!(first_cookie.contains("theme=dark"), "{first_cookie}");
    assert!(
        first_cookie.contains(&format!("sid={short_import}")),
        "{first_cookie}"
    );
    assert!(!first_cookie.contains(harvested_canary), "{first_cookie}");

    let retry_cookie = root_page_requests[1].cookie.as_deref().unwrap_or_default();
    assert!(
        retry_cookie.contains(&format!("session={harvested_canary}")),
        "harvested same-name cookie must win: {retry_cookie}"
    );
    assert!(!retry_cookie.contains(imported_canary), "{retry_cookie}");
    assert!(!retry_cookie.contains(other_host_canary), "{retry_cookie}");
    assert!(retry_cookie.contains("theme=dark"), "{retry_cookie}");
    assert_eq!(
        root_page_requests[1].user_agent.as_deref(),
        Some("SecurityFixtureAgent/1.0")
    );

    let sub_requests = fixture.requests_for_host(sub_host);
    assert_eq!(sub_requests.len(), 1);
    let sub_cookie = sub_requests[0].cookie.as_deref().unwrap_or_default();
    assert!(
        sub_cookie.contains(&format!("session={other_host_canary}")),
        "other-host harvested cookie must apply on its own host: {sub_cookie}"
    );
    assert!(!sub_cookie.contains(imported_canary), "{sub_cookie}");
    assert!(!sub_cookie.contains(harvested_canary), "{sub_cookie}");
    assert!(!sub_cookie.contains(short_import), "{sub_cookie}");
    assert!(external_fixture.requests().is_empty());

    // Verification browser lifecycle and isolated profile path.
    let launch_calls = gateway.launch_calls();
    assert_eq!(launch_calls.len(), 1);
    assert!(launch_calls[0].headful);
    assert!(launch_calls[0].profile_dir.starts_with(&profile_root));
    assert!(gateway.visible_profile().is_none());
    let gateway_events = gateway.events();
    let launch = gateway_events
        .iter()
        .position(|event| event == "launch_verification")
        .expect("launch event");
    let harvest = gateway_events
        .iter()
        .position(|event| event == "harvest_verification")
        .expect("harvest event");
    let close = gateway_events
        .iter()
        .position(|event| event == "close_verification")
        .expect("close event");
    assert!(launch < harvest && harvest < close);

    // Outputs exist and contain real crawled data; no empty-vacuous scans.
    let manifest: RunManifest =
        serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read manifest"))
            .expect("parse manifest");
    assert_eq!(manifest.state, RunState::Completed);
    assert!(
        manifest.files.iter().any(|file| file.kind == "raw"),
        "raw files expected"
    );
    assert!(
        manifest.files.iter().any(|file| file.kind == "mirror"),
        "mirror files expected"
    );
    assert!(
        manifest.files.iter().any(|file| file.kind == "asset"),
        "mirrored asset expected"
    );
    for file in &manifest.files {
        let bytes = fs::read(run_dir.join(&file.path)).expect("manifest file exists");
        assert_eq!(bytes.len() as u64, file.size_bytes, "{}", file.path);
    }
    let matches = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    let matches_jsonl =
        fs::read_to_string(run_dir.join("flags/matches.jsonl")).expect("matches.jsonl");
    assert_eq!(
        matches.items.len(),
        3,
        "root, next, and sub pages should each yield one match"
    );
    assert_eq!(matches_jsonl.lines().count(), matches.items.len());
    assert!(!matches_jsonl.trim().is_empty());
    let links = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await
        .expect("internal links");
    assert!(!links.items.is_empty());
    for csv in [
        "links/internal.csv",
        "links/external.csv",
        "links/excluded.csv",
        "flags/matches.jsonl",
        "logs/run.log",
        "run.json",
    ] {
        assert!(run_dir.join(csv).is_file(), "missing {csv}");
    }
    let run_log = fs::read_to_string(run_dir.join("logs/run.log")).expect("run.log");
    assert!(!run_log.trim().is_empty());

    // In-memory API/debug/event surfaces.
    let snapshot_debug = format!("{snapshot:?}");
    let config_debug = format!("{:?}", handle.config().await.expect("config"));
    let subdomains_debug = format!("{:?}", handle.subdomains().await.expect("subdomains"));
    let links_debug = format!(
        "{:?}",
        handle
            .links(LinkQuery::new(LinkClassification::Internal))
            .await
            .expect("links")
    );
    let matches_debug = format!("{matches:?}");
    let files_debug = format!("{:?}", handle.files(None).await.expect("files"));
    let logs_debug = format!("{:?}", handle.logs(None, 500).await.expect("logs"));
    let events_debug = format!("{events:?}");
    let events_json = serde_json::to_string(&events).expect("events json");
    let cookie_debug = format!(
        "{:?}",
        cookie("session", harvested_canary, host, true, "/", false, true)
    );
    let session_debug = format!(
        "{:?}",
        session_snapshot(vec![cookie(
            "session",
            harvested_canary,
            host,
            true,
            "/",
            false,
            true
        )])
    );
    let reader = RunReader::open(&run_dir).expect("reader");
    let reader_debug = format!(
        "{:?} {:?} {:?} {:?} {:?} {:?} {:?}",
        reader.snapshot().expect("reader snapshot"),
        reader.config().expect("reader config"),
        reader.subdomains().expect("reader subdomains"),
        reader
            .links(LinkQuery::new(LinkClassification::Internal))
            .expect("reader links"),
        reader
            .matches(MatchQuery::default())
            .expect("reader matches"),
        reader.files(None).expect("reader files"),
        reader.logs(None, 500).expect("reader logs")
    );
    for canary in [imported_canary, harvested_canary, other_host_canary] {
        for (label, text) in [
            ("snapshot", &snapshot_debug),
            ("config", &config_debug),
            ("subdomains", &subdomains_debug),
            ("links", &links_debug),
            ("matches", &matches_debug),
            ("files", &files_debug),
            ("logs", &logs_debug),
            ("events", &events_debug),
            ("events_json", &events_json),
            ("cookie_debug", &cookie_debug),
            ("session_debug", &session_debug),
            ("reader_debug", &reader_debug),
            ("secrets_debug", &secrets_debug),
        ] {
            assert!(
                !text.contains(canary),
                "secret canary leaked via {label}: {text}"
            );
        }
    }

    // Raw database bytes including WAL/SHM where present while the handle is
    // still alive, then every file in the run directory and profile root.
    for canary in [imported_canary, harvested_canary, other_host_canary] {
        assert_sqlite_files_scanned(&run_dir, canary);
        assert_canary_absent_from_tree(&run_dir, canary);
        assert_canary_absent_from_tree(&profile_root, canary);
    }
    assert!(
        !run_log.contains(&format!("sid={short_import}")),
        "short cookie pair must not appear raw in run.log"
    );
    assert!(!matches_jsonl.contains(&format!("sid={short_import}")));

    drop(handle);
    // Closed event stream confirms the supervisor and its sender shut down.
    let closed = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await;
    assert!(
        matches!(closed, Ok(None)),
        "event channel did not close cleanly after run ended: {closed:?}"
    );
    // Re-scan after the writer connection is dropped and WAL may checkpoint.
    for canary in [imported_canary, harvested_canary, other_host_canary] {
        assert_canary_absent_from_tree(&run_dir, canary);
        assert_canary_absent_from_tree(&profile_root, canary);
    }
    assert_eq!(
        fs::read_to_string(profile_root.join("Default/Preferences")).expect("profile prefs"),
        r#"{"keep":true}"#,
        "deterministic fake-gateway run must not write secrets into profile preferences"
    );
}

#[tokio::test]
async fn deliberate_log_and_error_lines_containing_canaries_are_redacted() {
    let imported_canary = "imported-log-canary-1133";
    let harvested_canary = "harvested-log-canary-2244";
    let temp = TempDir::new("security-deliberate-redaction");
    let run_dir = temp.run_dir("run");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    let spec = spec_for("https://redact-security.test/");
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
        imported_cookie_header: Some(format!("session={imported_canary}; sid=z9")),
    });
    store.add_redaction_values(vec![harvested_canary.to_owned()]);
    store.add_short_redaction_values(vec!["cd".to_owned()]);

    let message = format!(
        "deliberate failure Cookie: session={imported_canary}; sid=z9\n\
         Authorization: Bearer {harvested_canary}\n\
         Set-Cookie: sid=cd; Path=/\n\
         session token check {harvested_canary} and sid=z9 rejected\n\
         secret value cd should vanish\n\
         normal z9 prose keeps cd without alphabet corruption"
    );
    store
        .append_log(LogLevel::Error, &message)
        .await
        .expect("append log");
    store
        .set_state(
            RunState::Paused,
            Some(PauseReason::StorageError),
            Some(format!(
                "storage error exposed {imported_canary}, {harvested_canary}, and session sid=z9"
            )),
            "2026-12-16T00:00:01.000Z",
        )
        .await
        .expect("set state");
    store.export_snapshot().await.expect("export snapshot");

    let logs = store.list_logs(None, 20).expect("logs");
    let log_message = &logs.items[0].message;
    for secret in [
        imported_canary,
        harvested_canary,
        "sid=z9",
        "secret value cd",
        "session sid=z9",
    ] {
        assert!(
            !log_message.contains(secret),
            "deliberate log line leaked {secret}: {log_message}"
        );
    }
    assert!(
        log_message.contains("normal z9 prose keeps cd without alphabet corruption"),
        "short values must not corrupt unrelated prose: {log_message}"
    );
    assert!(log_message.contains("[REDACTED]"));
    let error_summary = store
        .load_run()
        .expect("load run")
        .error_summary
        .expect("error summary");
    for secret in [imported_canary, harvested_canary, "sid=z9", "z9"] {
        assert!(
            !error_summary.contains(secret),
            "error summary leaked {secret}: {error_summary}"
        );
    }
    let snapshot_debug = format!("{:?}", store.load_run().expect("run"));
    let logs_debug = format!("{logs:?}");
    for text in [&snapshot_debug, &logs_debug] {
        for secret in [imported_canary, harvested_canary, "sid=z9"] {
            assert!(
                !text.contains(secret),
                "debug output leaked {secret}: {text}"
            );
        }
    }

    let run_log = fs::read_to_string(run_dir.join("logs/run.log")).expect("run.log");
    let manifest_text = fs::read_to_string(run_dir.join("run.json")).expect("run.json");
    for text in [&run_log, &manifest_text] {
        for secret in [
            imported_canary,
            harvested_canary,
            "sid=z9",
            "sid=cd",
            "secret value cd",
        ] {
            assert!(
                !text.contains(secret),
                "exported file leaked {secret}: {text}"
            );
        }
    }
    assert!(run_log.contains("normal z9 prose keeps cd without alphabet corruption"));
    let error = CrawlError::Storage {
        path: None,
        message: store.redact_text(&format!(
            "deliberate error Cookie: session={imported_canary}\ntoken {harvested_canary} sid=z9"
        )),
    };
    let error_text = format!("{error:?} {error}");
    for secret in [imported_canary, harvested_canary, "sid=z9"] {
        assert!(
            !error_text.contains(secret),
            "error debug/display leaked {secret}: {error_text}"
        );
    }
    for secret in [imported_canary, harvested_canary] {
        assert_sqlite_files_scanned(&run_dir, secret);
        assert_canary_absent_from_tree(&run_dir, secret);
    }
    assert_canary_absent_from_tree(&run_dir, "sid=z9");
}

#[test]
fn profile_preferences_disable_password_autofill_and_browser_source_never_clears_cookies() {
    let temp = TempDir::new("security-profile-prefs");
    let profile = temp.path.join("profile");
    fs::create_dir_all(profile.join("Default")).expect("profile default");
    fs::write(
        profile.join("Default/Preferences"),
        r#"{
            "keep": true,
            "profile": {"keep_profile": true, "password_manager_enabled": true},
            "autofill": {"keep_autofill": true, "enabled": true, "profile_enabled": true}
        }"#,
    )
    .expect("seed preferences");
    prepare_profile_preferences(&profile).expect("prepare profile preferences");
    prepare_profile_preferences(&profile).expect("idempotent prepare");
    let prefs: serde_json::Value = serde_json::from_slice(
        &fs::read(profile.join("Default/Preferences")).expect("read preferences"),
    )
    .expect("preferences json");
    assert_eq!(prefs["keep"], true);
    assert_eq!(prefs["profile"]["keep_profile"], true);
    assert_eq!(prefs["autofill"]["keep_autofill"], true);
    assert_eq!(prefs["credentials_enable_service"], false);
    assert_eq!(prefs["credentials_enable_autofill"], false);
    assert_eq!(prefs["profile"]["password_manager_enabled"], false);
    assert_eq!(prefs["profile"]["password_manager_leak_detection"], false);
    assert_eq!(prefs["autofill"]["enabled"], false);
    assert_eq!(prefs["autofill"]["profile_enabled"], false);
    assert!(
        fs::read_dir(profile.join("Default"))
            .expect("profile default entries")
            .flatten()
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".Preferences.tmp-")),
        "atomic preferences rewrite must not leave temp files"
    );

    // Real-browser CDP paths must never call cookie-clearing APIs (upstream hang).
    let sources = [
        (
            "browser/chromium.rs",
            include_str!("../src/browser/chromium.rs"),
        ),
        ("browser/mod.rs", include_str!("../src/browser/mod.rs")),
        (
            "browser/session.rs",
            include_str!("../src/browser/session.rs"),
        ),
        (
            "browser/render.rs",
            include_str!("../src/browser/render.rs"),
        ),
    ];
    let forbidden = [
        "clear_cookies",
        "clearCookies",
        "clearBrowserCookies",
        "Storage.clearCookies",
        "Network.clearBrowserCookies",
    ];
    for (name, source) in sources {
        for needle in forbidden {
            assert!(
                !source.contains(needle),
                "{name} must not invoke cookie-clearing CDP call {needle}"
            );
        }
    }
    assert!(include_str!("../src/browser/chromium.rs").contains("prepare_profile_preferences"));
    assert!(include_str!("../src/browser/chromium.rs").contains("credentials_enable_service"));
    assert!(include_str!("../src/browser/chromium.rs").contains("credentials_enable_autofill"));

    // Cookie/secret types never print values in Debug.
    let canary = "profile-debug-canary-5566";
    let browser_cookie = cookie("sid", canary, "example.test", true, "/", true, true);
    let snapshot = session_snapshot(vec![browser_cookie.clone()]);
    let secrets = RunSecrets {
        imported_cookie_header: Some(format!("sid={canary}; short=qz")),
    };
    for (label, text) in [
        ("BrowserCookie", format!("{browser_cookie:?}")),
        ("SessionSnapshot", format!("{snapshot:?}")),
        ("RunSecrets", format!("{secrets:?}")),
    ] {
        assert!(
            !text.contains(canary),
            "{label} Debug leaked secret: {text}"
        );
    }
    assert!(!format!("{secrets:?}").contains("qz"));
}
