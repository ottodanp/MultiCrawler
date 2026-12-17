mod support;

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use multicrawler_client_lib::db::{AppDb, AppSettings, NewRunRecord};
use multicrawler_client_lib::error::CmdError;
use multicrawler_client_lib::manager::batch::StartBatchRequest;
use multicrawler_client_lib::manager::run_handle::{RunSummary, StartRunRequest};
use multicrawler_client_lib::manager::{FolderOpener, RunManager};
use multicrawler_crawler::browser::{
    BoxFuture, BrowserGateway, BrowserRenderError, RenderOutcome, RenderRequest, SessionSnapshot,
    VerificationBrowserRequest, register_test_browser_gateway,
};
use multicrawler_crawler::http::register_test_host_override;
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::{
    CrawlRunSpec, JsMode, PauseReason, PendingVerification, RequestGate, RunReader, RunState,
    VerificationOutcome, VerificationReason,
};
use support::{EventCapture, TempDir, TestServer, read_file_retrying_transient_locks, site_input};
use uuid::Uuid;

#[derive(Default)]
struct RecordingOpener;

impl FolderOpener for RecordingOpener {
    fn reveal(&self, _path: &Path) -> Result<(), CmdError> {
        Ok(())
    }
}

struct FakeGateway {
    events: Mutex<Vec<String>>,
    open: AtomicBool,
    launch_calls: Mutex<Vec<VerificationBrowserRequest>>,
    harvest_calls: AtomicUsize,
    close_calls: AtomicUsize,
    launch_failures: AtomicUsize,
    harvests: Mutex<VecDeque<Result<SessionSnapshot, BrowserRenderError>>>,
    closes: Mutex<VecDeque<Result<(), BrowserRenderError>>>,
}

impl FakeGateway {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
            open: AtomicBool::new(false),
            launch_calls: Mutex::new(Vec::new()),
            harvest_calls: AtomicUsize::new(0),
            close_calls: AtomicUsize::new(0),
            launch_failures: AtomicUsize::new(0),
            harvests: Mutex::new(VecDeque::new()),
            closes: Mutex::new(VecDeque::new()),
        })
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().expect("gateway events").clone()
    }

    fn launch_calls(&self) -> Vec<VerificationBrowserRequest> {
        self.launch_calls.lock().expect("launch calls").clone()
    }

    fn harvest_calls(&self) -> usize {
        self.harvest_calls.load(Ordering::SeqCst)
    }

    fn close_calls(&self) -> usize {
        self.close_calls.load(Ordering::SeqCst)
    }

    fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    fn push_harvest(&self, result: Result<SessionSnapshot, BrowserRenderError>) {
        self.harvests
            .lock()
            .expect("harvest queue")
            .push_back(result);
    }

    fn push_close(&self, result: Result<(), BrowserRenderError>) {
        self.closes.lock().expect("close queue").push_back(result);
    }

    fn fail_next_launch(&self, count: usize) {
        self.launch_failures.store(count, Ordering::SeqCst);
    }
}

impl BrowserGateway for FakeGateway {
    fn browser_version(&self) -> Option<String> {
        Some("FakeChrome/159.0.0".to_owned())
    }

    fn render<'a>(
        &'a self,
        _request: RenderRequest<'a>,
    ) -> BoxFuture<'a, Result<RenderOutcome, BrowserRenderError>> {
        Box::pin(async {
            Err(BrowserRenderError::Failed(
                "render is not used by session fixtures".to_owned(),
            ))
        })
    }

    fn shutdown<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            self.open.store(false, Ordering::SeqCst);
            self.events
                .lock()
                .expect("gateway events")
                .push("shutdown".to_owned());
            Ok(())
        })
    }

    fn launch_verification_browser<'a>(
        &'a self,
        request: VerificationBrowserRequest,
    ) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            self.launch_calls
                .lock()
                .expect("launch calls")
                .push(request);
            self.events
                .lock()
                .expect("gateway events")
                .push("launch_verification".to_owned());
            if self
                .launch_failures
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                return Err(BrowserRenderError::LaunchFailed(
                    "fake verification launch failure".to_owned(),
                ));
            }
            self.open.store(true, Ordering::SeqCst);
            Ok(())
        })
    }

    fn harvest_verification_session<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<SessionSnapshot, BrowserRenderError>> {
        Box::pin(async move {
            self.harvest_calls.fetch_add(1, Ordering::SeqCst);
            self.events
                .lock()
                .expect("gateway events")
                .push("harvest_verification".to_owned());
            if !self.open.load(Ordering::SeqCst) {
                return Err(BrowserRenderError::Failed(
                    "no visible verification browser is open".to_owned(),
                ));
            }
            let next = self.harvests.lock().expect("harvest queue").pop_front();
            match next {
                Some(result) => result,
                None => Ok(SessionSnapshot::default()),
            }
        })
    }

    fn close_verification_browser<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserRenderError>> {
        Box::pin(async move {
            self.close_calls.fetch_add(1, Ordering::SeqCst);
            self.events
                .lock()
                .expect("gateway events")
                .push("close_verification".to_owned());
            self.open.store(false, Ordering::SeqCst);
            let next = self.closes.lock().expect("close queue").pop_front();
            match next {
                Some(result) => result,
                None => Ok(()),
            }
        })
    }
}

struct SessionFixture {
    manager: RunManager,
    db_path: PathBuf,
    local_data_root: PathBuf,
}

async fn setup_manager(temp: &TempDir) -> SessionFixture {
    let db_path = temp.join("app-data").join("app.db");
    let output_root = temp.join("outputs");
    let local_data_root = temp.join("local-app-data");
    let db = AppDb::open(&db_path).expect("open app db");
    db.set_app_settings(AppSettings {
        output_root: output_root.to_string_lossy().into_owned(),
        global_concurrency: 8,
    })
    .await
    .expect("set settings");
    let manager = RunManager::new_with_local_data(
        db,
        RequestGate::new(8),
        Arc::new(RecordingOpener) as Arc<dyn FolderOpener>,
        local_data_root.clone(),
    );
    SessionFixture {
        manager,
        db_path,
        local_data_root,
    }
}

fn register_host(server: &TestServer, host: &str) {
    register_test_host_override(host, server.addr());
}

fn register_gateway(domain: &str, gateway: &Arc<FakeGateway>) {
    let dyn_gateway: Arc<dyn BrowserGateway> = gateway.clone();
    register_test_browser_gateway(domain, dyn_gateway);
}

fn challenge_body() -> &'static str {
    "<html><head><title>Just a moment...</title></head><body>Checking your browser before accessing the site</body></html>"
}

fn set_challenge(server: &TestServer, host: &str, path: &str) {
    server.set_response(
        host,
        path,
        403,
        challenge_body(),
        &[("cf-mitigated", "challenge")],
    );
}

fn key_set(value: &serde_json::Value) -> BTreeSet<String> {
    value
        .as_object()
        .expect("JSON object")
        .keys()
        .cloned()
        .collect()
}

fn strs(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

async fn wait_for_terminal(manager: &RunManager, run_id: &str) -> RunSummary {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let summary = manager.get_run(run_id).await.expect("get_run during wait");
        if summary.state.is_terminal() {
            return summary;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "run {run_id} did not finish; last state {:?}",
            summary
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn collect_until<F>(
    capture: &EventCapture,
    predicate: F,
    label: &str,
) -> Vec<serde_json::Value>
where
    F: Fn(&[serde_json::Value]) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let events = capture.snapshot();
        if predicate(&events) {
            return events;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {label}: {events:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn required_count(events: &[serde_json::Value], run_id: &str, attempt: u8) -> usize {
    events
        .iter()
        .filter(|event| {
            event["type"] == "verification_required"
                && event["run_id"] == run_id
                && event["attempt"] == attempt
        })
        .count()
}

async fn wait_for_required(capture: &EventCapture, run_id: &str, attempt: u8) -> serde_json::Value {
    let events = collect_until(
        capture,
        |events| required_count(events, run_id, attempt) > 0,
        &format!("verification_required attempt {attempt} for {run_id}"),
    )
    .await;
    events
        .iter()
        .rev()
        .find(|event| {
            event["type"] == "verification_required"
                && event["run_id"] == run_id
                && event["attempt"] == attempt
        })
        .expect("verification_required event")
        .clone()
}

async fn wait_for_resolved(
    capture: &EventCapture,
    run_id: &str,
    outcome: &str,
) -> serde_json::Value {
    let events = collect_until(
        capture,
        |events| {
            events.iter().any(|event| {
                event["type"] == "verification_resolved"
                    && event["run_id"] == run_id
                    && event["outcome"] == outcome
            })
        },
        &format!("verification_resolved({outcome}) for {run_id}"),
    )
    .await;
    events
        .iter()
        .rev()
        .find(|event| {
            event["type"] == "verification_resolved"
                && event["run_id"] == run_id
                && event["outcome"] == outcome
        })
        .expect("verification_resolved event")
        .clone()
}

async fn wait_for_stored_pending(
    manager: &RunManager,
    run_id: &str,
    expected_attempt: Option<u8>,
) -> multicrawler_client_lib::db::StoredRun {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let stored = manager
            .db()
            .get_run(run_id)
            .await
            .expect("stored run read")
            .expect("stored run row");
        let matches = match expected_attempt {
            Some(attempt) => stored
                .pending_verification
                .as_ref()
                .is_some_and(|pending| pending.attempt == attempt),
            None => stored.pending_verification.is_none(),
        };
        if matches {
            return stored;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "stored pending did not reach {expected_attempt:?}: {stored:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_stored_terminal(
    manager: &RunManager,
    run_id: &str,
) -> multicrawler_client_lib::db::StoredRun {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let stored = manager
            .db()
            .get_run(run_id)
            .await
            .expect("stored run read")
            .expect("stored run row");
        if stored.state.is_terminal() && stored.pending_verification.is_none() {
            return stored;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "stored run did not reach terminal state: {stored:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn assert_tree_lacks(path: &Path, needle: &[u8], label: &str) {
    if !path.exists() {
        return;
    }
    let metadata = fs::symlink_metadata(path).expect("metadata");
    if metadata.is_file() {
        let bytes = read_file_retrying_transient_locks(path, "read file for canary scan");
        assert!(
            !bytes.windows(needle.len()).any(|window| window == needle),
            "canary leaked into {label}: {}",
            path.display()
        );
        return;
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(path).expect("read dir") {
            assert_tree_lacks(&entry.expect("entry").path(), needle, label);
        }
    }
}

#[tokio::test]
async fn begin_complete_attempt_two_and_resumed_flow_with_no_secret_leak() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.verifyflow.test";
    register_host(&server, host);
    set_challenge(&server, host, "/");
    let gateway = FakeGateway::new();
    register_gateway("verifyflow.test", &gateway);
    let temp = TempDir::new("session-flow");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input("Verify Flow", &format!("http://{host}:{port}/")))
        .await
        .expect("save site");
    let cookie_canary = format!("VERIFY-CANARY-{}", Uuid::now_v7().simple());
    manager
        .set_cookie_header(&site.site_id, &format!("session={cookie_canary}"))
        .await
        .expect("set cookie header");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();

    let required1 = wait_for_required(&capture, &run_id, 1).await;
    assert_eq!(
        key_set(&required1),
        strs(&[
            "type", "run_id", "seq", "host", "origin", "attempt", "reason"
        ])
    );
    assert_eq!(required1["host"], host);
    assert_eq!(required1["origin"], format!("http://{host}:{port}"));
    assert_eq!(required1["reason"], "challenge");
    assert!(required1["seq"].as_u64().is_some());
    assert!(
        gateway.launch_calls().is_empty(),
        "challenge detection must never open a browser automatically"
    );
    assert!(!gateway.events().contains(&"launch_verification".to_owned()));
    let stored = wait_for_stored_pending(manager, &run_id, Some(1)).await;
    assert_eq!(stored.state, RunState::AwaitingVerification);
    let pending = stored.pending_verification.expect("stored pending");
    assert_eq!(pending.host, host);
    assert_eq!(pending.attempt, 1);
    assert_eq!(pending.reason, VerificationReason::Challenge);
    let live = manager.get_run(&run_id).await.expect("awaiting summary");
    assert_eq!(live.state, RunState::AwaitingVerification);
    assert_eq!(live.pending_verification, Some(pending));
    let delete_error = manager
        .delete_site(&site.site_id)
        .await
        .expect_err("awaiting verification run blocks site deletion");
    assert_eq!(delete_error.code, "site_in_use");

    manager
        .begin_verification(&run_id)
        .await
        .expect("begin verification");
    let launches = gateway.launch_calls();
    assert_eq!(launches.len(), 1);
    assert_eq!(
        launches[0].origin.as_str(),
        format!("http://{host}:{port}/")
    );
    assert!(launches[0].headful);
    assert_eq!(
        launches[0]
            .profile_dir
            .file_name()
            .and_then(|name| name.to_str()),
        Some(multicrawler_crawler::browser::browser_site_key("verifyflow.test").as_str())
    );
    assert!(gateway.is_open());

    // Complete while the route still challenges: retry escalates to attempt 2.
    manager
        .complete_verification(&run_id)
        .await
        .expect("complete verification first attempt");
    let required2 = wait_for_required(&capture, &run_id, 2).await;
    assert_eq!(required2["attempt"], 2);
    assert_eq!(required2["reason"], "challenge");
    assert_eq!(gateway.harvest_calls(), 1);
    assert_eq!(gateway.close_calls(), 1);
    assert!(!gateway.is_open());
    let stored_attempt2 = wait_for_stored_pending(manager, &run_id, Some(2)).await;
    assert_eq!(
        stored_attempt2
            .pending_verification
            .as_ref()
            .expect("attempt 2 pending")
            .attempt,
        2
    );
    let live_attempt2 = manager.get_run(&run_id).await.expect("attempt 2 summary");
    assert_eq!(live_attempt2.state, RunState::AwaitingVerification);
    assert_eq!(
        live_attempt2
            .pending_verification
            .as_ref()
            .expect("live attempt 2 pending")
            .attempt,
        2
    );

    // Clear the challenge route, then complete attempt 2 to resume.
    server.set_page(host, "/", "<html><body>verification cleared</body></html>");
    let harvest_canary = format!("HARVEST-CANARY-{}", Uuid::now_v7().simple());
    let harvest = SessionSnapshot {
        cookies: vec![multicrawler_crawler::browser::BrowserCookie {
            name: "harvested".to_owned(),
            value: harvest_canary.clone(),
            domain: host.to_owned(),
            host_only: true,
            path: "/".to_owned(),
            expires_unix: None,
            secure: false,
            http_only: true,
        }],
        user_agent: Some("FakeChrome/159.0.0".to_owned()),
        client_hints: Vec::new(),
    };
    gateway.push_harvest(Ok(harvest));
    manager
        .begin_verification(&run_id)
        .await
        .expect("begin verification attempt 2");
    assert_eq!(gateway.launch_calls().len(), 2);
    assert!(gateway.is_open());
    manager
        .complete_verification(&run_id)
        .await
        .expect("complete verification attempt 2");
    let resolved = wait_for_resolved(&capture, &run_id, "resumed").await;
    assert_eq!(
        key_set(&resolved),
        strs(&["type", "run_id", "seq", "host", "outcome"])
    );
    assert_eq!(resolved["host"], host);
    assert!(resolved["seq"].as_u64().is_some());
    let finished = wait_for_terminal(manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    assert_eq!(finished.pending_verification, None);
    let stored_done = wait_for_stored_terminal(manager, &run_id).await;
    assert_eq!(stored_done.state, RunState::Completed);
    assert_eq!(gateway.close_calls(), 2);
    assert!(!gateway.is_open());

    let events = collect_until(
        &capture,
        |events| {
            events.iter().any(|event| {
                event["type"] == "run_finished"
                    && event["run_id"] == run_id
                    && event["state"] == "completed"
            })
        },
        "run_finished event for completed verification run",
    )
    .await;
    let event_text = serde_json::to_string(&events).expect("events JSON");
    assert!(!event_text.contains(&cookie_canary));
    assert!(!event_text.contains("HARVEST-CANARY"));
    assert!(!event_text.contains(&harvest_canary));
    assert_eq!(
        required_count(&events, &run_id, 1),
        1,
        "attempt 1 required once"
    );
    assert_eq!(required_count(&events, &run_id, 2), 1);
    let logs = manager
        .list_run_logs(&run_id, None, Some(100))
        .await
        .expect("run logs");
    let log_text = serde_json::to_string(&logs).expect("logs JSON");
    assert!(!log_text.contains(&cookie_canary));
    assert!(!log_text.contains("HARVEST-CANARY"));
    assert!(!log_text.contains(&harvest_canary));
    assert_tree_lacks(
        fixture.db_path.parent().expect("app data dir"),
        cookie_canary.as_bytes(),
        "app data",
    );
    assert_tree_lacks(
        Path::new(&finished.output_dir),
        cookie_canary.as_bytes(),
        "run output",
    );
    assert_tree_lacks(
        Path::new(&finished.output_dir),
        harvest_canary.as_bytes(),
        "run output",
    );
    assert_tree_lacks(
        &fixture.local_data_root,
        cookie_canary.as_bytes(),
        "local data root",
    );
    assert_tree_lacks(
        &fixture.local_data_root,
        harvest_canary.as_bytes(),
        "local data root",
    );
}

#[tokio::test]
async fn verification_failed_harvest_keeps_pending_and_retry_complete_succeeds() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.verifyfailed.test";
    register_host(&server, host);
    set_challenge(&server, host, "/");
    let gateway = FakeGateway::new();
    register_gateway("verifyfailed.test", &gateway);
    gateway.push_harvest(Err(BrowserRenderError::Failed(
        "fake harvest failure".to_owned(),
    )));
    let temp = TempDir::new("session-failed");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Verify Failed",
            &format!("http://{host}:{port}/"),
        ))
        .await
        .expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_required(&capture, &run_id, 1).await;
    wait_for_stored_pending(manager, &run_id, Some(1)).await;
    manager
        .begin_verification(&run_id)
        .await
        .expect("begin verification");
    assert!(gateway.is_open());
    let error = manager
        .complete_verification(&run_id)
        .await
        .expect_err("harvest failure surfaces typed error");
    assert_eq!(error.code, "verification_failed", "{error:?}");
    assert_eq!(error.field.as_deref(), Some("run_id"));
    assert!(!error.message.contains("CANARY"));
    let failed_event = wait_for_resolved(&capture, &run_id, "failed").await;
    assert_eq!(failed_event["host"], host);
    assert_eq!(
        key_set(&failed_event),
        strs(&["type", "run_id", "seq", "host", "outcome"])
    );
    let awaiting = manager.get_run(&run_id).await.expect("still awaiting");
    assert_eq!(awaiting.state, RunState::AwaitingVerification);
    let pending = awaiting
        .pending_verification
        .expect("pending kept after failure");
    assert_eq!(pending.attempt, 1);
    assert_eq!(pending.host, host);
    let stored = wait_for_stored_pending(manager, &run_id, Some(1)).await;
    assert_eq!(
        stored
            .pending_verification
            .as_ref()
            .expect("stored pending kept")
            .attempt,
        1
    );
    assert_eq!(stored.state, RunState::AwaitingVerification);

    // A later complete_verification succeeds; the browser is still open.
    server.set_page(host, "/", "<html><body>retry ok</body></html>");
    manager
        .complete_verification(&run_id)
        .await
        .expect("retry complete succeeds");
    wait_for_resolved(&capture, &run_id, "resumed").await;
    let finished = wait_for_terminal(manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    assert_eq!(finished.pending_verification, None);
    assert_eq!(gateway.close_calls(), 1);
    assert_eq!(gateway.harvest_calls(), 2);
}

#[tokio::test]
async fn skip_verification_closes_browser_blocks_origin_and_clears_pending() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.verifyskip.test";
    register_host(&server, host);
    set_challenge(&server, host, "/");
    let gateway = FakeGateway::new();
    register_gateway("verifyskip.test", &gateway);
    let temp = TempDir::new("session-skip");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input("Verify Skip", &format!("http://{host}:{port}/")))
        .await
        .expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_required(&capture, &run_id, 1).await;
    wait_for_stored_pending(manager, &run_id, Some(1)).await;
    manager
        .begin_verification(&run_id)
        .await
        .expect("begin verification");
    assert!(gateway.is_open());
    manager
        .skip_verification(&run_id)
        .await
        .expect("skip verification");
    let resolved = wait_for_resolved(&capture, &run_id, "skipped").await;
    assert_eq!(resolved["host"], host);
    assert_eq!(gateway.close_calls(), 1);
    assert!(!gateway.is_open());
    let finished = wait_for_terminal(manager, &run_id).await;
    assert_eq!(finished.state, RunState::CompletedWithErrors);
    assert_eq!(finished.pending_verification, None);
    let stored = wait_for_stored_terminal(manager, &run_id).await;
    assert_eq!(stored.state, RunState::CompletedWithErrors);
    let terminal_error = manager
        .begin_verification(&run_id)
        .await
        .expect_err("terminal run rejects verification commands");
    assert_eq!(terminal_error.code, "invalid_state_transition");
    assert_eq!(terminal_error.field.as_deref(), Some("run_id"));
}

#[tokio::test]
async fn verification_commands_reject_unknown_running_and_inactive_runs() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.verifyreject.test";
    register_host(&server, host);
    server.set_page_with_delay(host, "/", "<html>slow</html>", Duration::from_millis(900));
    let temp = TempDir::new("session-reject");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    for command in ["begin", "complete", "skip"] {
        let result = match command {
            "begin" => {
                manager
                    .begin_verification("01900000-0000-7000-8000-000000009999")
                    .await
            }
            "complete" => {
                manager
                    .complete_verification("01900000-0000-7000-8000-000000009999")
                    .await
            }
            _ => {
                manager
                    .skip_verification("01900000-0000-7000-8000-000000009999")
                    .await
            }
        };
        let error = result.expect_err("unknown run rejected");
        assert_eq!(error.code, "not_found");
        assert_eq!(error.field.as_deref(), Some("run_id"));
    }
    let site = manager
        .db()
        .save_site(site_input(
            "Verify Reject",
            &format!("http://{host}:{port}/"),
        ))
        .await
        .expect("save site");
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start active run");
    let run_id = started.run.run_id.clone();
    for result in [
        manager.begin_verification(&run_id).await,
        manager.complete_verification(&run_id).await,
        manager.skip_verification(&run_id).await,
    ] {
        let error = result.expect_err("non-awaiting active run rejected");
        assert_eq!(error.code, "invalid_state_transition");
        assert_eq!(error.field.as_deref(), Some("run_id"));
        assert!(
            error.message.contains("running") || error.message.contains("awaiting"),
            "unexpected error: {error:?}"
        );
    }
    manager
        .cancel_run(&run_id)
        .await
        .expect("cancel active run");
    let completed = wait_for_terminal(manager, &run_id).await;
    assert_eq!(completed.state, RunState::Cancelled);

    // Synthetic paused/interrupted rows without an active handle are rejected
    // with a clear no-active-handle state error.
    let config = CrawlRunSpec {
        root_url: format!("http://{host}:{port}/"),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    }
    .snapshot()
    .expect("config");
    for (index, state) in [(1_u32, RunState::Paused), (2, RunState::Interrupted)] {
        let inactive_id = Uuid::now_v7().to_string();
        let dir = temp.join(&format!("inactive-{index}"));
        fs::create_dir_all(&dir).expect("inactive dir");
        manager
            .db()
            .insert_run_with_batch(NewRunRecord {
                run_id: inactive_id.clone(),
                batch_id: Uuid::now_v7().to_string(),
                site_id: site.site_id.clone(),
                site_name: site.name.clone(),
                root_url: config.root_url.clone(),
                registrable_domain: config.registrable_domain.clone(),
                output_dir: dir.to_string_lossy().into_owned(),
                config: config.clone(),
                created_at: "2026-12-17T00:00:00.000Z".to_owned(),
                batch_global_concurrency: 8,
                update_global_concurrency: None,
            })
            .await
            .expect("insert inactive run");
        manager
            .db()
            .update_run_state_from_event(
                &inactive_id,
                1,
                state,
                (state == RunState::Paused).then_some(PauseReason::User),
                None,
                "2026-12-17T00:00:01.000Z",
            )
            .await
            .expect("set inactive state");
        let error = manager
            .begin_verification(&inactive_id)
            .await
            .expect_err("inactive verification rejected");
        assert_eq!(error.code, "invalid_state_transition");
        assert_eq!(error.field.as_deref(), Some("run_id"));
        assert!(
            error.message.contains("no active handle"),
            "unexpected error: {error:?}"
        );
    }
}

#[tokio::test]
async fn excluding_pending_host_clears_pending_and_rejects_followup_commands() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let root_host = "root.verifyexclude.test";
    let challenge_host = "challenge.verifyexclude.test";
    register_host(&server, root_host);
    register_host(&server, challenge_host);
    server.set_page(
        root_host,
        "/",
        &format!("<html><a href=\"http://{challenge_host}:{port}/challenge\">challenge</a></html>"),
    );
    set_challenge(&server, challenge_host, "/challenge");
    let gateway = FakeGateway::new();
    register_gateway("verifyexclude.test", &gateway);
    let temp = TempDir::new("session-exclude");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Verify Exclude",
            &format!("http://{root_host}:{port}/"),
        ))
        .await
        .expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    let required = wait_for_required(&capture, &run_id, 1).await;
    assert_eq!(required["host"], challenge_host);
    wait_for_stored_pending(manager, &run_id, Some(1)).await;
    manager
        .begin_verification(&run_id)
        .await
        .expect("begin verification on subdomain");
    assert!(gateway.is_open());
    let excluded = manager
        .exclude_subdomain(&run_id, challenge_host)
        .await
        .expect("exclude pending host");
    assert!(excluded.host == challenge_host);
    assert!(excluded.excluded_at.is_some());
    assert_eq!(gateway.close_calls(), 1);
    assert!(!gateway.is_open());
    let stored = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("stored read")
        .expect("stored row");
    assert!(
        stored.pending_verification.is_none(),
        "exclusion must clear pending in app DB immediately"
    );
    let summary = manager.get_run(&run_id).await.expect("run after exclusion");
    assert_eq!(summary.pending_verification, None);
    for result in [
        manager.begin_verification(&run_id).await,
        manager.complete_verification(&run_id).await,
        manager.skip_verification(&run_id).await,
    ] {
        let error = result.expect_err("no pending verification remains");
        assert_eq!(error.code, "invalid_state_transition");
        assert_eq!(error.field.as_deref(), Some("run_id"));
    }
    let skipped = wait_for_resolved(&capture, &run_id, "skipped").await;
    assert_eq!(skipped["host"], challenge_host);
    let finished = wait_for_terminal(manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    assert_eq!(finished.pending_verification, None);
}

#[tokio::test]
async fn exclude_serializes_with_concurrent_begin_verification_and_clears_pending() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let root_host = "root.verifyexclude2.test";
    let challenge_host = "challenge.verifyexclude2.test";
    register_host(&server, root_host);
    register_host(&server, challenge_host);
    server.set_page(
        root_host,
        "/",
        &format!("<html><a href=\"http://{challenge_host}:{port}/challenge\">challenge</a></html>"),
    );
    set_challenge(&server, challenge_host, "/challenge");
    let gateway = FakeGateway::new();
    register_gateway("verifyexclude2.test", &gateway);
    let temp = TempDir::new("session-exclude-race");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Verify Exclude Race",
            &format!("http://{root_host}:{port}/"),
        ))
        .await
        .expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_required(&capture, &run_id, 1).await;
    wait_for_stored_pending(manager, &run_id, Some(1)).await;
    let (begin_result, exclude_result) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            manager.begin_verification(&run_id),
            manager.exclude_subdomain(&run_id, challenge_host)
        )
    })
    .await
    .expect("begin/exclude must not deadlock");
    let excluded = exclude_result.expect("exclude succeeds under lifecycle lock");
    assert_eq!(excluded.host, challenge_host);
    match begin_result {
        Ok(()) => {}
        Err(error) => assert_eq!(error.code, "invalid_state_transition", "{error:?}"),
    }
    assert!(!gateway.is_open());
    let stored = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("stored read")
        .expect("stored row");
    assert!(
        stored.pending_verification.is_none(),
        "concurrent exclude must leave pending cleared: {stored:?}"
    );
    let summary = manager.get_run(&run_id).await.expect("run summary");
    assert_eq!(summary.pending_verification, None);
    let finished = wait_for_terminal(manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    assert_eq!(finished.pending_verification, None);
}

#[tokio::test]
async fn pause_preserves_pending_and_resume_reeimits_required_without_increment() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.verifypause.test";
    register_host(&server, host);
    set_challenge(&server, host, "/");
    let gateway = FakeGateway::new();
    register_gateway("verifypause.test", &gateway);
    let temp = TempDir::new("session-pause-pending");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Verify Pause",
            &format!("http://{host}:{port}/"),
        ))
        .await
        .expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_required(&capture, &run_id, 1).await;
    wait_for_stored_pending(manager, &run_id, Some(1)).await;
    manager
        .begin_verification(&run_id)
        .await
        .expect("begin verification");
    assert!(gateway.is_open());

    let paused = manager
        .pause_run(&run_id)
        .await
        .expect("pause awaiting verification");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    let pending = paused
        .pending_verification
        .expect("paused run keeps pending");
    assert_eq!(pending.attempt, 1);
    assert_eq!(pending.host, host);
    assert!(
        gateway.close_calls() >= 1,
        "pause must close verification browser"
    );
    assert!(!gateway.is_open());
    let stored_paused = wait_for_stored_pending(manager, &run_id, Some(1)).await;
    assert_eq!(stored_paused.state, RunState::Paused);

    let before_resume_required = required_count(&capture.snapshot(), &run_id, 1);
    let launches_before_resume = gateway.launch_calls().len();
    let resumed = manager.resume_run(&run_id).await.expect("resume run");
    assert!(matches!(
        resumed.state,
        RunState::AwaitingVerification | RunState::Running
    ));
    let events = collect_until(
        &capture,
        |events| required_count(events, &run_id, 1) > before_resume_required,
        "re-emitted verification_required after resume",
    )
    .await;
    let reemitted = events
        .iter()
        .rev()
        .find(|event| {
            event["type"] == "verification_required"
                && event["run_id"] == run_id
                && event["attempt"] == 1
        })
        .expect("re-emitted required");
    assert_eq!(
        reemitted["attempt"], 1,
        "attempt must not increment on resume"
    );
    assert_eq!(
        gateway.launch_calls().len(),
        launches_before_resume,
        "resume must not launch a browser automatically"
    );
    let stored_resumed = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("stored read after resume")
        .expect("stored row after resume");
    assert_eq!(stored_resumed.state, RunState::AwaitingVerification);
    assert_eq!(stored_resumed.pause_reason, None);
    let stored_pending = stored_resumed
        .pending_verification
        .expect("app DB persists pending after resume re-emit");
    assert_eq!(stored_pending.attempt, 1);
    assert_eq!(stored_pending.host, host);
    let live = manager.get_run(&run_id).await.expect("live after resume");
    assert_eq!(live.state, RunState::AwaitingVerification);
    assert_eq!(
        live.pending_verification
            .as_ref()
            .expect("pending after resume")
            .attempt,
        1
    );
    manager
        .skip_verification(&run_id)
        .await
        .expect("skip after resume");
    let finished = wait_for_terminal(manager, &run_id).await;
    assert_eq!(finished.state, RunState::CompletedWithErrors);
    assert_eq!(finished.pending_verification, None);
}

#[tokio::test]
async fn clean_shutdown_closes_verification_browser_and_preserves_pending_with_app_close() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.verifyshutdown.test";
    register_host(&server, host);
    set_challenge(&server, host, "/");
    let gateway = FakeGateway::new();
    register_gateway("verifyshutdown.test", &gateway);
    let temp = TempDir::new("session-shutdown-pending");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Verify Shutdown",
            &format!("http://{host}:{port}/"),
        ))
        .await
        .expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_required(&capture, &run_id, 1).await;
    wait_for_stored_pending(manager, &run_id, Some(1)).await;
    manager
        .begin_verification(&run_id)
        .await
        .expect("begin verification");
    assert!(gateway.is_open());
    let launched_before_shutdown = gateway.launch_calls().len();
    let shutdown_started = tokio::time::Instant::now();
    manager
        .shutdown()
        .await
        .expect("clean shutdown pause succeeds for awaiting verification run");
    assert!(
        shutdown_started.elapsed()
            < multicrawler_client_lib::manager::lifecycle::SHUTDOWN_GRACE + Duration::from_secs(2),
        "shutdown must be bounded"
    );
    assert!(
        gateway.close_calls() >= 1,
        "shutdown must close the visible verification browser"
    );
    assert!(!gateway.is_open());
    assert_eq!(gateway.launch_calls().len(), launched_before_shutdown);
    collect_until(
        &capture,
        |events| {
            events.iter().any(|event| {
                event["type"] == "run_state_changed"
                    && event["run_id"] == run_id
                    && event["state"] == "paused"
                    && event["pause_reason"] == "app_close"
            })
        },
        "app_close event for paused verification run",
    )
    .await;
    let live = manager.get_run(&run_id).await.expect("run after shutdown");
    assert_eq!(live.state, RunState::Paused);
    assert_eq!(live.pause_reason, Some(PauseReason::AppClose));
    let live_pending = live
        .pending_verification
        .expect("paused run keeps pending in summary");
    assert_eq!(live_pending.attempt, 1);
    assert_eq!(live_pending.host, host);
    let stored = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("stored read after shutdown")
        .expect("stored row after shutdown");
    assert_eq!(stored.state, RunState::Paused);
    assert_eq!(stored.pause_reason, Some(PauseReason::AppClose));
    let stored_pending = stored
        .pending_verification
        .expect("app DB preserves pending verification on clean shutdown");
    assert_eq!(stored_pending.attempt, 1);
    assert_eq!(stored_pending.host, host);
    let run_dir = PathBuf::from(&stored.output_dir);
    let crawler_snapshot = RunReader::open(&run_dir)
        .expect("open crawler run reader")
        .snapshot()
        .expect("crawler run snapshot");
    assert_eq!(crawler_snapshot.state, RunState::Paused);
    assert_eq!(crawler_snapshot.pause_reason, Some(PauseReason::AppClose));
    let crawler_pending = crawler_snapshot
        .pending_verification
        .expect("crawler run keeps pending verification on clean shutdown");
    assert_eq!(crawler_pending.attempt, 1);
    assert_eq!(crawler_pending.host, host);
    let manifest: RunManifest =
        serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read run manifest"))
            .expect("parse run manifest");
    assert_eq!(manifest.state, RunState::Paused);
    assert_eq!(manifest.pause_reason, Some(PauseReason::AppClose));
}

#[tokio::test]
async fn cancel_closes_verification_flow_and_clears_pending() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.verifycancel.test";
    register_host(&server, host);
    set_challenge(&server, host, "/");
    let gateway = FakeGateway::new();
    register_gateway("verifycancel.test", &gateway);
    let temp = TempDir::new("session-cancel-verify");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Verify Cancel",
            &format!("http://{host}:{port}/"),
        ))
        .await
        .expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_required(&capture, &run_id, 1).await;
    wait_for_stored_pending(manager, &run_id, Some(1)).await;
    manager
        .begin_verification(&run_id)
        .await
        .expect("begin verification");
    assert!(gateway.is_open());
    let cancelled = manager.cancel_run(&run_id).await.expect("cancel run");
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert_eq!(cancelled.pending_verification, None);
    assert!(
        gateway.close_calls() >= 1,
        "cancel must close verification browser"
    );
    assert!(!gateway.is_open());
    let stored = wait_for_stored_terminal(manager, &run_id).await;
    assert_eq!(stored.state, RunState::Cancelled);
    assert!(stored.last_event_seq > 0);
    for result in [
        manager.begin_verification(&run_id).await,
        manager.complete_verification(&run_id).await,
        manager.skip_verification(&run_id).await,
    ] {
        let error = result.expect_err("cancelled run rejects verification");
        assert_eq!(error.code, "invalid_state_transition");
        assert_eq!(error.field.as_deref(), Some("run_id"));
    }
}

#[tokio::test]
async fn batch_with_one_challenged_run_keeps_sibling_running_and_scopes_events() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host_challenged = "one.batchverifya.test";
    let host_ok = "one.batchverifyb.test";
    register_host(&server, host_challenged);
    register_host(&server, host_ok);
    set_challenge(&server, host_challenged, "/");
    server.set_page(host_ok, "/", "<html><body>sibling ok</body></html>");
    let gateway = FakeGateway::new();
    register_gateway("batchverifya.test", &gateway);
    let temp = TempDir::new("session-batch");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site_a = manager
        .db()
        .save_site(site_input(
            "Challenged Batch Site",
            &format!("http://{host_challenged}:{port}/"),
        ))
        .await
        .expect("save site A");
    let site_b = manager
        .db()
        .save_site(site_input(
            "Healthy Batch Site",
            &format!("http://{host_ok}:{port}/"),
        ))
        .await
        .expect("save site B");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![site_a.site_id.clone(), site_b.site_id.clone()],
            global_concurrency: None,
            output_root: None,
        })
        .await
        .expect("start batch");
    let run_a = started.runs[0].run_id.clone();
    let run_b = started.runs[1].run_id.clone();
    wait_for_required(&capture, &run_a, 1).await;
    let final_b = wait_for_terminal(manager, &run_b).await;
    assert_eq!(final_b.state, RunState::Completed);
    let live_a = manager
        .get_run(&run_a)
        .await
        .expect("challenged run summary");
    assert_eq!(live_a.state, RunState::AwaitingVerification);
    assert_eq!(
        live_a
            .pending_verification
            .as_ref()
            .expect("pending challenged run")
            .attempt,
        1
    );
    let batch = manager
        .get_batch(&started.batch_id)
        .await
        .expect("get_batch awaiting");
    assert_eq!(batch.total_runs, 2);
    assert_eq!(batch.active_runs, 1);
    assert_eq!(batch.completed_runs, 1);
    assert_eq!(batch.queued_runs, 0);
    let member_a = batch
        .runs
        .iter()
        .find(|run| run.run_id == run_a)
        .expect("member A");
    assert_eq!(member_a.state, RunState::AwaitingVerification);
    assert_eq!(
        member_a
            .pending_verification
            .as_ref()
            .expect("batch member A pending")
            .attempt,
        1
    );
    let member_b = batch
        .runs
        .iter()
        .find(|run| run.run_id == run_b)
        .expect("member B");
    assert_eq!(member_b.state, RunState::Completed);
    assert_eq!(member_b.pending_verification, None);

    let events = capture.snapshot();
    assert!(
        events
            .iter()
            .filter(|event| event["type"] == "verification_required")
            .all(|event| event["run_id"] == run_a),
        "verification events must belong only to the challenged run: {events:?}"
    );
    assert!(
        events
            .iter()
            .filter(|event| event["type"] == "verification_resolved")
            .all(|event| event["run_id"] == run_a)
    );
    assert!(gateway.launch_calls().is_empty());

    manager
        .skip_verification(&run_a)
        .await
        .expect("skip challenged run");
    let resolved = wait_for_resolved(&capture, &run_a, "skipped").await;
    assert_eq!(resolved["run_id"], run_a);
    let final_a = wait_for_terminal(manager, &run_a).await;
    assert_eq!(final_a.state, RunState::CompletedWithErrors);
    assert_eq!(final_a.pending_verification, None);
    let done_batch = manager
        .get_batch(&started.batch_id)
        .await
        .expect("get_batch done");
    assert_eq!(done_batch.total_runs, 2);
    assert_eq!(done_batch.active_runs, 0);
    assert_eq!(done_batch.completed_runs, 2);
    assert_eq!(done_batch.failed_runs, 0);
    assert!(
        done_batch
            .runs
            .iter()
            .all(|run| run.pending_verification.is_none())
    );
}

fn resolved_count(events: &[serde_json::Value], run_id: &str, outcome: &str) -> usize {
    events
        .iter()
        .filter(|event| {
            event["type"] == "verification_resolved"
                && event["run_id"] == run_id
                && event["outcome"] == outcome
        })
        .count()
}

#[tokio::test]
async fn verification_launch_and_close_failures_keep_pending_and_are_retryable() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.verifyretry.test";
    register_host(&server, host);
    set_challenge(&server, host, "/");
    let gateway = FakeGateway::new();
    register_gateway("verifyretry.test", &gateway);
    gateway.fail_next_launch(1);
    let temp = TempDir::new("session-retry-errors");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Verify Retry Errors",
            &format!("http://{host}:{port}/"),
        ))
        .await
        .expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_required(&capture, &run_id, 1).await;
    wait_for_stored_pending(manager, &run_id, Some(1)).await;

    let launch_error = manager
        .begin_verification(&run_id)
        .await
        .expect_err("launch failure surfaces error");
    assert_eq!(launch_error.code, "verification_failed", "{launch_error:?}");
    assert_eq!(launch_error.field.as_deref(), Some("run_id"));
    wait_for_resolved(&capture, &run_id, "failed").await;
    let after_launch = manager.get_run(&run_id).await.expect("still awaiting");
    assert_eq!(after_launch.state, RunState::AwaitingVerification);
    assert_eq!(
        after_launch
            .pending_verification
            .as_ref()
            .expect("pending after launch failure")
            .attempt,
        1
    );
    assert!(!gateway.is_open());

    manager
        .begin_verification(&run_id)
        .await
        .expect("begin retry succeeds");
    assert!(gateway.is_open());
    gateway.push_close(Err(BrowserRenderError::Failed(
        "fake close failure".to_owned(),
    )));
    let close_error = manager
        .complete_verification(&run_id)
        .await
        .expect_err("close failure surfaces error");
    assert_eq!(close_error.code, "verification_failed", "{close_error:?}");
    let events = collect_until(
        &capture,
        |events| resolved_count(events, &run_id, "failed") >= 2,
        "second failed resolution",
    )
    .await;
    assert_eq!(resolved_count(&events, &run_id, "failed"), 2);
    let after_close = manager.get_run(&run_id).await.expect("still awaiting");
    assert_eq!(after_close.state, RunState::AwaitingVerification);
    let pending = after_close
        .pending_verification
        .expect("pending after close failure");
    assert_eq!(pending.attempt, 1);
    assert_eq!(pending.host, host);
    assert!(!gateway.is_open());
    manager
        .skip_verification(&run_id)
        .await
        .expect("skip succeeds after failed resolution");
    wait_for_resolved(&capture, &run_id, "skipped").await;
    let finished = wait_for_terminal(manager, &run_id).await;
    assert_eq!(finished.state, RunState::CompletedWithErrors);
    assert_eq!(finished.pending_verification, None);
}

#[tokio::test]
async fn get_run_and_get_batch_refresh_pending_from_run_db_for_inactive_rows() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.verifyfallback.test";
    register_host(&server, host);
    server.set_page(host, "/", "<html>fallback page</html>");
    let temp = TempDir::new("session-fallback");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Fallback Site",
            &format!("http://{host}:{port}/"),
        ))
        .await
        .expect("save site");
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    let batch_id = started.batch_id.clone();
    let finished = wait_for_terminal(manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    let output_dir = finished.output_dir.clone();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let pending = PendingVerification {
        host: host.to_owned(),
        origin: format!("http://{host}:{port}"),
        attempt: 1,
        reason: VerificationReason::Challenge,
    };
    let pending_json = serde_json::to_string(&pending).expect("pending JSON");
    {
        let run_db = rusqlite::Connection::open(Path::new(&output_dir).join("run.db"))
            .expect("open run db raw");
        run_db
            .execute(
                "UPDATE run SET state = 'awaiting_verification', pending_verification_json = ?1,
                     finished_at = NULL, error_summary = NULL WHERE id = 1",
                rusqlite::params![pending_json],
            )
            .expect("seed run.db awaiting pending");
    }
    {
        let app_db = rusqlite::Connection::open(&fixture.db_path).expect("open app db raw");
        app_db
            .execute(
                "UPDATE runs SET state = 'interrupted', pending_verification_json = NULL,
                     finished_at = NULL WHERE run_id = ?1",
                rusqlite::params![run_id],
            )
            .expect("seed stale app DB row");
    }
    let db = AppDb::open(&fixture.db_path).expect("reopen app db");
    let reloaded = RunManager::bootstrap_with_local_data(
        db,
        Arc::new(RecordingOpener) as Arc<dyn FolderOpener>,
        fixture.local_data_root.clone(),
    )
    .expect("reload manager");
    // Force the app-DB pending record stale after reconciliation to prove the
    // RunReader fallback overlays pending verification for inactive rows.
    {
        let app_db = rusqlite::Connection::open(&fixture.db_path).expect("open app db raw");
        app_db
            .execute(
                "UPDATE runs SET pending_verification_json = NULL WHERE run_id = ?1",
                rusqlite::params![run_id],
            )
            .expect("clear app DB pending");
    }
    let summary = reloaded.get_run(&run_id).await.expect("get_run fallback");
    assert_eq!(summary.state, RunState::Interrupted);
    assert_eq!(summary.pending_verification, Some(pending.clone()));
    let batch = reloaded
        .get_batch(&batch_id)
        .await
        .expect("get_batch fallback");
    let member = batch
        .runs
        .iter()
        .find(|run| run.run_id == run_id)
        .expect("batch member");
    assert_eq!(member.state, RunState::Interrupted);
    assert_eq!(member.pending_verification, Some(pending));
    assert_eq!(batch.total_runs, 1);
    assert_eq!(batch.active_runs, 1);
    assert_eq!(batch.completed_runs, 0);
}

#[tokio::test]
async fn verification_event_mirror_persists_reloads_fences_and_clears() {
    let temp = TempDir::new("session-mirror");
    let db_path = temp.join("app-data").join("app.db");
    let db = AppDb::open(&db_path).expect("open app db");
    db.set_app_settings(AppSettings {
        output_root: temp.join("outputs").to_string_lossy().into_owned(),
        global_concurrency: 8,
    })
    .await
    .expect("settings");
    let site = db
        .save_site(site_input("Mirror Site", "https://mirror.example.test/"))
        .await
        .expect("save site");
    let config = CrawlRunSpec {
        root_url: "https://mirror.example.test/".to_owned(),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    }
    .snapshot()
    .expect("config");
    let run_id = Uuid::now_v7().to_string();
    let run_dir = temp.join("mirror-run");
    fs::create_dir_all(&run_dir).expect("run dir");
    db.insert_run_with_batch(NewRunRecord {
        run_id: run_id.clone(),
        batch_id: Uuid::now_v7().to_string(),
        site_id: site.site_id.clone(),
        site_name: site.name.clone(),
        root_url: config.root_url.clone(),
        registrable_domain: config.registrable_domain.clone(),
        output_dir: run_dir.to_string_lossy().into_owned(),
        config: config.clone(),
        created_at: "2026-12-17T00:00:00.000Z".to_owned(),
        batch_global_concurrency: 8,
        update_global_concurrency: None,
    })
    .await
    .expect("insert run");
    let at = "2026-12-17T00:00:01.000Z";
    assert!(
        db.update_run_state_from_event(&run_id, 1, RunState::Running, None, None, at)
            .await
            .expect("running event")
    );
    let pending = PendingVerification {
        host: "mirror.example.test".to_owned(),
        origin: "https://mirror.example.test".to_owned(),
        attempt: 1,
        reason: VerificationReason::Challenge,
    };
    assert!(
        db.update_run_verification_required(&run_id, 2, pending.clone())
            .await
            .expect("required mirror")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.pending_verification, Some(pending.clone()));
    assert_eq!(stored.last_event_seq, 2);
    drop(db);

    // Reload persistence.
    let db = AppDb::open(&db_path).expect("reopen app db");
    let reloaded = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(reloaded.pending_verification, Some(pending.clone()));
    assert_eq!(reloaded.last_event_seq, 2);
    // Failed resolution keeps pending and attempt unchanged, advances fence.
    assert!(
        db.update_run_verification_resolved(
            &run_id,
            3,
            "mirror.example.test",
            VerificationOutcome::Failed,
        )
        .await
        .expect("failed mirror")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.pending_verification, Some(pending.clone()));
    assert_eq!(stored.last_event_seq, 3);
    // Stale verification events at or below the fence are ignored.
    assert!(
        !db.update_run_verification_required(&run_id, 2, pending.clone())
            .await
            .expect("stale required")
    );
    assert!(
        !db.update_run_verification_resolved(
            &run_id,
            3,
            "mirror.example.test",
            VerificationOutcome::Resumed,
        )
        .await
        .expect("stale resolved")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.pending_verification, Some(pending.clone()));
    assert_eq!(stored.last_event_seq, 3);
    // Awaiting state + resolved blocked clears pending.
    assert!(
        db.update_run_state_from_event(&run_id, 4, RunState::AwaitingVerification, None, None, at,)
            .await
            .expect("awaiting event")
    );
    assert!(
        db.update_run_verification_resolved(
            &run_id,
            5,
            "mirror.example.test",
            VerificationOutcome::Blocked,
        )
        .await
        .expect("blocked mirror")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.pending_verification, None);
    assert_eq!(stored.last_event_seq, 5);

    // Attempt 2 required, then running state + resumed outcome clears pending.
    let pending2 = PendingVerification {
        attempt: 2,
        ..pending.clone()
    };
    assert!(
        db.update_run_verification_required(&run_id, 6, pending2.clone())
            .await
            .expect("required 2")
    );
    assert!(
        db.update_run_state_from_event(&run_id, 7, RunState::Running, None, None, at)
            .await
            .expect("running event")
    );
    assert!(
        db.update_run_verification_resolved(
            &run_id,
            8,
            "mirror.example.test",
            VerificationOutcome::Resumed,
        )
        .await
        .expect("resumed mirror")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.pending_verification, None);
    assert_eq!(stored.last_event_seq, 8);

    // Terminal state events clear pending as well.
    assert!(
        db.update_run_verification_required(&run_id, 9, pending.clone())
            .await
            .expect("required before terminal")
    );
    assert!(
        db.update_run_state_from_event(&run_id, 10, RunState::CompletedWithErrors, None, None, at,)
            .await
            .expect("terminal event")
    );
    let terminal = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(terminal.state, RunState::CompletedWithErrors);
    assert_eq!(terminal.pending_verification, None);
    assert_eq!(terminal.last_event_seq, 10);

    // BrowserOnly/Skipped outcomes and Cancelled state clear pending.
    let run_id2 = Uuid::now_v7().to_string();
    db.insert_run_with_batch(NewRunRecord {
        run_id: run_id2.clone(),
        batch_id: Uuid::now_v7().to_string(),
        site_id: site.site_id.clone(),
        site_name: site.name.clone(),
        root_url: config.root_url.clone(),
        registrable_domain: config.registrable_domain.clone(),
        output_dir: run_dir.to_string_lossy().into_owned(),
        config,
        created_at: "2026-12-17T00:00:00.000Z".to_owned(),
        batch_global_concurrency: 8,
        update_global_concurrency: None,
    })
    .await
    .expect("insert second run");
    assert!(
        db.update_run_state_from_event(&run_id2, 1, RunState::AwaitingVerification, None, None, at)
            .await
            .expect("awaiting2")
    );
    let mut seq = 2_u64;
    for outcome in [
        VerificationOutcome::BrowserOnly,
        VerificationOutcome::Skipped,
        VerificationOutcome::Resumed,
    ] {
        assert!(
            db.update_run_verification_required(&run_id2, seq, pending.clone())
                .await
                .expect("required outcome loop")
        );
        seq += 1;
        assert!(
            db.update_run_verification_resolved(&run_id2, seq, "mirror.example.test", outcome)
                .await
                .expect("resolved outcome loop")
        );
        seq += 1;
        let stored = db.get_run(&run_id2).await.expect("get").expect("row");
        assert_eq!(stored.pending_verification, None, "{outcome:?}");
    }
    assert!(
        db.update_run_verification_required(&run_id2, seq, pending)
            .await
            .expect("required before cancel")
    );
    seq += 1;
    assert!(
        db.update_run_state_from_event(&run_id2, seq, RunState::Cancelled, None, None, at)
            .await
            .expect("cancel event")
    );
    let cancelled = db.get_run(&run_id2).await.expect("get").expect("row");
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert_eq!(cancelled.pending_verification, None);
}
