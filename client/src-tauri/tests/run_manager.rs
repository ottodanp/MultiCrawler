mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use multicrawler_client_lib::db::{AppDb, AppSettings};
use multicrawler_client_lib::error::CmdError;
use multicrawler_client_lib::events::{AppEvent, EVENT_FLUSH_INTERVAL, EventPump, map_run_event};
use multicrawler_client_lib::manager::run_handle::{RunSummary, StartRunRequest};
use multicrawler_client_lib::manager::{FolderOpener, RunManager};
use multicrawler_crawler::http::register_test_host_override;
use multicrawler_crawler::{
    DataKind, JsMode, LogEntry, LogLevel, PSL_SNAPSHOT_DATE, PauseReason, PendingVerification,
    RequestGate, RunEvent, RunProgress, RunState, Scope, VerificationOutcome, VerificationReason,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::json;
use support::{EventCapture, TempDir, TestServer, failing_channel, site_input};
use uuid::Uuid;

#[derive(Default)]
struct RecordingOpener {
    paths: Mutex<Vec<PathBuf>>,
}

impl RecordingOpener {
    fn snapshot(&self) -> Vec<PathBuf> {
        self.paths.lock().expect("opener lock").clone()
    }
}

impl FolderOpener for RecordingOpener {
    fn reveal(&self, path: &Path) -> Result<(), CmdError> {
        self.paths
            .lock()
            .expect("opener lock")
            .push(path.to_path_buf());
        Ok(())
    }
}

async fn setup_manager(temp: &TempDir) -> (RunManager, Arc<RecordingOpener>, PathBuf, PathBuf) {
    let db_path = temp.join("app-data").join("app.db");
    let output_root = temp.join("outputs");
    let db = AppDb::open(&db_path).expect("open app db");
    db.set_app_settings(AppSettings {
        output_root: output_root.to_string_lossy().into_owned(),
        global_concurrency: 8,
    })
    .await
    .expect("set test settings");
    let opener = Arc::new(RecordingOpener::default());
    let manager = RunManager::new_with_local_data(
        db,
        RequestGate::new(8),
        opener.clone() as Arc<dyn FolderOpener>,
        temp.join("local-app-data"),
    );
    (manager, opener, output_root, db_path)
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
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

fn events_for<'a>(events: &'a [serde_json::Value], run_id: &str) -> Vec<&'a serde_json::Value> {
    events
        .iter()
        .filter(|event| event["run_id"] == run_id)
        .collect()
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

fn query_count(db_path: &Path, table: &str) -> i64 {
    let connection = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .expect("open app db read-only");
    connection
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count rows")
}

fn progress_event(run_id: &str, seq: u64, done: u64) -> RunEvent {
    RunEvent::RunProgress {
        run_id: run_id.to_owned(),
        seq,
        state: RunState::Running,
        progress: RunProgress {
            done,
            ..RunProgress::default()
        },
    }
}

fn log_entry(seq: u64) -> LogEntry {
    LogEntry {
        seq,
        at: "2026-12-17T00:00:00.000Z".to_owned(),
        level: LogLevel::Info,
        message: format!("line {seq}"),
    }
}

#[test]
fn progress_and_finished_events_forward_live_telemetry_fields() {
    let progress = RunProgress {
        queued: 2,
        in_flight: 1,
        done: 3,
        failed: 4,
        skipped: 5,
        excluded: 6,
        pages_per_second: Some(1.25),
        active_hosts: 2,
        in_flight_requests: 3,
        downloaded_bytes: 4096,
        uploaded_bytes: 1024,
    };
    let progress_event = RunEvent::RunProgress {
        run_id: "run-telemetry".to_owned(),
        seq: 17,
        state: RunState::Running,
        progress: progress.clone(),
    };
    let mapped = map_run_event(progress_event.clone());
    match &mapped {
        AppEvent::RunProgress {
            run_id,
            seq,
            state,
            queued,
            in_flight,
            done,
            failed,
            skipped,
            excluded,
            pages_per_second,
            active_hosts,
            in_flight_requests,
            downloaded_bytes,
            uploaded_bytes,
        } => {
            assert_eq!(run_id, "run-telemetry");
            assert_eq!(*seq, 17);
            assert_eq!(*state, RunState::Running);
            assert_eq!((*queued, *in_flight, *done), (2, 1, 3));
            assert_eq!((*failed, *skipped, *excluded), (4, 5, 6));
            assert_eq!(*pages_per_second, Some(1.25));
            assert_eq!(*active_hosts, 2);
            assert_eq!(
                (*in_flight_requests, *downloaded_bytes, *uploaded_bytes),
                (3, 4096, 1024)
            );
        }
        other => panic!("unexpected mapped event: {other:?}"),
    }
    assert_eq!(
        serde_json::to_value(&mapped).expect("run_progress JSON"),
        json!({
            "type": "run_progress",
            "run_id": "run-telemetry",
            "seq": 17,
            "state": "running",
            "queued": 2,
            "in_flight": 1,
            "done": 3,
            "failed": 4,
            "skipped": 5,
            "excluded": 6,
            "pages_per_second": 1.25,
            "active_hosts": 2,
            "in_flight_requests": 3,
            "downloaded_bytes": 4096,
            "uploaded_bytes": 1024
        })
    );

    // Coalescing keeps the latest telemetry and crawler-assigned seq.
    let mut pump = EventPump::new();
    assert!(pump.push(progress_event).is_empty());
    let latest = RunProgress {
        done: 7,
        in_flight_requests: 1,
        downloaded_bytes: 8192,
        uploaded_bytes: 2048,
        ..progress.clone()
    };
    assert!(
        pump.push(RunEvent::RunProgress {
            run_id: "run-telemetry".to_owned(),
            seq: 18,
            state: RunState::Running,
            progress: latest,
        })
        .is_empty()
    );
    let flushed = pump.flush();
    assert_eq!(flushed.len(), 1);
    match &flushed[0] {
        AppEvent::RunProgress {
            seq,
            done,
            in_flight_requests,
            downloaded_bytes,
            uploaded_bytes,
            ..
        } => {
            assert_eq!(*seq, 18);
            assert_eq!(*done, 7);
            assert_eq!(
                (*in_flight_requests, *downloaded_bytes, *uploaded_bytes),
                (1, 8192, 2048)
            );
        }
        other => panic!("unexpected flushed event: {other:?}"),
    }

    // RunFinished carries final telemetry through the nested RunProgress JSON.
    let finished = map_run_event(RunEvent::RunFinished {
        run_id: "run-telemetry".to_owned(),
        seq: 19,
        state: RunState::Completed,
        output_dir: PathBuf::from("C:/outputs/run-telemetry"),
        progress: RunProgress {
            in_flight_requests: 0,
            downloaded_bytes: 12_000,
            uploaded_bytes: 3_000,
            ..progress
        },
    });
    let finished_json = serde_json::to_value(&finished).expect("run_finished JSON");
    assert_eq!(finished_json["type"], "run_finished");
    assert_eq!(finished_json["seq"], 19);
    assert_eq!(finished_json["progress"]["in_flight_requests"], 0);
    assert_eq!(finished_json["progress"]["downloaded_bytes"], 12_000);
    assert_eq!(finished_json["progress"]["uploaded_bytes"], 3_000);
    assert_eq!(
        key_set(&finished_json["progress"]),
        strs(&[
            "queued",
            "in_flight",
            "done",
            "failed",
            "skipped",
            "excluded",
            "pages_per_second",
            "active_hosts",
            "in_flight_requests",
            "downloaded_bytes",
            "uploaded_bytes",
        ])
    );

    // Additive fields are optional for older producers and default to zero.
    let legacy: AppEvent = serde_json::from_value(json!({
        "type": "run_progress",
        "run_id": "legacy-run",
        "seq": 1,
        "state": "running",
        "queued": 1,
        "in_flight": 0,
        "done": 0,
        "failed": 0,
        "skipped": 0,
        "excluded": 0,
        "pages_per_second": null,
        "active_hosts": 1
    }))
    .expect("legacy run_progress deserializes");
    match legacy {
        AppEvent::RunProgress {
            in_flight_requests,
            downloaded_bytes,
            uploaded_bytes,
            ..
        } => assert_eq!(
            (in_flight_requests, downloaded_bytes, uploaded_bytes),
            (0, 0, 0)
        ),
        other => panic!("unexpected legacy event: {other:?}"),
    }
}

#[tokio::test]
async fn fixture_run_completes_with_directory_events_logs_and_immutable_snapshot() {
    let server = TestServer::start().await;
    server.set_delay("/", Duration::from_millis(250));
    let temp = TempDir::new("run-complete");
    let (manager, opener, output_root, db_path) = setup_manager(&temp).await;
    let root_url = format!("{}/", server.base_url());
    let site = manager
        .db()
        .save_site(site_input("Fixture Site", &root_url))
        .await
        .expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);

    let start = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    assert_eq!(
        Uuid::parse_str(&start.batch_id).unwrap().get_version_num(),
        7
    );
    assert_eq!(
        Uuid::parse_str(&start.run.run_id)
            .unwrap()
            .get_version_num(),
        7
    );
    assert_eq!(start.run.site_id, site.site_id);
    assert_eq!(start.run.batch_id, start.batch_id);
    assert_eq!(start.run.site_name, "Fixture Site");
    assert_eq!(start.run.registrable_domain, "127.0.0.1");
    assert_eq!(start.run.root_url, root_url);
    assert!(matches!(
        start.run.state,
        RunState::Queued | RunState::Running
    ));
    assert_eq!(start.run.pending_verification, None);
    assert_eq!(start.run.pause_reason, None);
    assert_eq!(start.run.error_summary, None);

    let output_dir = PathBuf::from(&start.run.output_dir);
    assert!(output_dir.is_dir(), "run directory must exist");
    assert!(output_dir.starts_with(&output_root));
    let dir_name = output_dir
        .file_name()
        .and_then(|name| name.to_str())
        .expect("utf-8 run directory name");
    assert!(dir_name.starts_with("127-0-0-1_"), "dir name: {dir_name}");
    assert!(dir_name.ends_with(&start.run.run_id[..8]));

    let initial_state: String = Connection::open(&db_path)
        .expect("open app db raw")
        .query_row(
            "SELECT state FROM runs WHERE run_id = ?1",
            [&start.run.run_id],
            |row| row.get(0),
        )
        .expect("read initial run row");
    assert!(
        initial_state == "queued" || initial_state == "running",
        "unexpected initial app-DB state: {initial_state}"
    );
    let live = manager
        .get_run(&start.run.run_id)
        .await
        .expect("live get_run");
    assert_eq!(live.run_id, start.run.run_id);
    assert!(matches!(live.state, RunState::Queued | RunState::Running));
    assert_eq!(live.pending_verification, None);
    assert_eq!(live.registrable_domain, "127.0.0.1");
    assert!(
        live.progress.total_urls() >= 1,
        "live progress should count the seed URL: {:?}",
        live.progress
    );
    assert_eq!(
        key_set(&serde_json::to_value(&live).expect("serialize RunSummary")),
        strs(&[
            "run_id",
            "batch_id",
            "site_id",
            "site_name",
            "root_url",
            "registrable_domain",
            "output_dir",
            "state",
            "pause_reason",
            "error_summary",
            "created_at",
            "started_at",
            "finished_at",
            "progress",
            "pending_verification",
        ])
    );
    assert_eq!(
        key_set(&serde_json::to_value(&start).expect("serialize StartRunResult")),
        strs(&["batch_id", "run"])
    );

    let final_run = wait_for_terminal(&manager, &start.run.run_id).await;
    assert_eq!(final_run.state, RunState::Completed);
    let events = collect_until(
        &capture,
        |events| {
            events_for(events, &start.run.run_id)
                .iter()
                .any(|event| event["type"] == "run_finished")
        },
        "run_finished event",
    )
    .await;
    assert_eq!(final_run.pause_reason, None);
    assert_eq!(final_run.error_summary, None);
    assert_eq!(final_run.pending_verification, None);
    assert_eq!(final_run.progress.done, 1);
    assert_eq!(final_run.progress.failed, 0);
    assert_eq!(final_run.progress.skipped, 0);
    assert_eq!(final_run.progress.queued, 0);
    assert_eq!(final_run.progress.in_flight, 0);
    assert_eq!(final_run.progress.active_hosts, 1);
    assert!(final_run.started_at.is_some());
    assert!(final_run.finished_at.is_some());
    assert!(!final_run.created_at.is_empty());
    assert_eq!(final_run.output_dir, start.run.output_dir);
    for relative in [
        "run.json",
        "run.db",
        "links/internal.csv",
        "links/external.csv",
        "links/excluded.csv",
        "logs/run.log",
    ] {
        assert!(
            output_dir.join(relative).is_file(),
            "missing run output {relative}"
        );
    }

    let config = manager
        .get_run_config(&start.run.run_id)
        .await
        .expect("run config");
    assert_eq!(config.root_url, root_url);
    assert_eq!(config.registrable_domain, "127.0.0.1");
    assert_eq!(config.scope, Scope::HostExact);
    assert_eq!(config.per_site_concurrency, 4);
    assert_eq!(config.request_delay_ms, 0);
    assert_eq!(config.max_depth, 5);
    assert_eq!(config.max_pages, 10_000);
    assert!(config.url_include_patterns.is_empty());
    assert!(config.url_exclude_patterns.is_empty());
    assert!(!config.respect_robots_txt);
    assert_eq!(config.js_mode, JsMode::Auto);
    assert!(!config.save_raw_responses);
    assert!(!config.mirror_site);
    assert!(config.browser_fallback_enabled);
    assert!(config.pattern_sets.is_empty());
    assert_eq!(config.psl_snapshot_date, PSL_SNAPSHOT_DATE);
    assert_eq!(config.snapshot_hash.len(), 64);
    let config_json = serde_json::to_string(&config).expect("serialize config");
    assert!(!config_json.contains("secret"));
    assert!(!config_json.contains("cookie"));
    assert_eq!(
        key_set(&serde_json::to_value(&config).expect("serialize RunConfigSnapshot")),
        strs(&[
            "root_url",
            "registrable_domain",
            "scope",
            "per_site_concurrency",
            "request_delay_ms",
            "max_depth",
            "max_pages",
            "url_include_patterns",
            "url_exclude_patterns",
            "respect_robots_txt",
            "js_mode",
            "save_raw_responses",
            "mirror_site",
            "browser_fallback_enabled",
            "pattern_sets",
            "psl_snapshot_date",
            "snapshot_hash",
        ])
    );

    let mut updated_site = site_input("Renamed Site", "https://changed.example/");
    updated_site.site_id = Some(site.site_id.clone());
    updated_site.max_depth = 9;
    manager
        .db()
        .save_site(updated_site)
        .await
        .expect("update saved site");
    let config_after = manager
        .get_run_config(&start.run.run_id)
        .await
        .expect("config after site edit");
    assert_eq!(config_after, config, "run snapshot must stay immutable");
    let run_after = manager
        .get_run(&start.run.run_id)
        .await
        .expect("run after site edit");
    assert_eq!(run_after.site_name, "Fixture Site");
    assert_eq!(run_after.root_url, root_url);

    let run_events = events_for(&events, &start.run.run_id);
    assert!(
        run_events
            .iter()
            .any(|event| { event["type"] == "run_state_changed" && event["state"] == "running" })
    );
    let finished = run_events
        .iter()
        .find(|event| event["type"] == "run_finished")
        .expect("run_finished event");
    assert_eq!(finished["state"], "completed");
    assert_eq!(finished["output_dir"], start.run.output_dir);
    assert!(opener.snapshot().is_empty());
}

#[tokio::test]
async fn active_queries_overlay_live_telemetry_and_completed_history_reports_zero() {
    let server = TestServer::start().await;
    let host = "127.0.0.1";
    let root_body =
        r#"<html><body><a href="/p0">p0</a><a href="/p1">p1</a><a href="/p2">p2</a></body></html>"#;
    let child_bodies = [
        "<html><body>telemetry child 0 payload</body></html>",
        "<html><body>telemetry child 1 payload</body></html>",
        "<html><body>telemetry child 2 payload</body></html>",
    ];
    server.set_page(host, "/", root_body);
    for (index, body) in child_bodies.iter().enumerate() {
        server.set_page_with_delay(
            host,
            &format!("/p{index}"),
            body,
            Duration::from_millis(2500),
        );
    }
    let temp = TempDir::new("run-telemetry-live");
    let (manager, _opener, _output_root, _db_path) = setup_manager(&temp).await;
    let mut input = site_input("Telemetry Site", &format!("{}/", server.base_url()));
    input.js_mode = JsMode::Never;
    let site = manager.db().save_site(input).await.expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            per_site_concurrency: Some(3),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    let live = loop {
        let summary = manager.get_run(&run_id).await.expect("live run");
        if summary.progress.in_flight_requests == 3 {
            break summary;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected three live in-flight requests, last progress: {:?}",
            summary.progress
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(live.state, RunState::Running);
    assert_eq!(live.progress.in_flight_requests, 3);
    assert_eq!(live.progress.in_flight, 3);
    let root_len = root_body.len() as u64;
    assert!(
        live.progress.downloaded_bytes >= root_len,
        "root body bytes must be counted before delayed children complete: {:?}",
        live.progress
    );
    assert!(live.progress.uploaded_bytes > 0);
    let live_downloaded = live.progress.downloaded_bytes;
    let live_uploaded = live.progress.uploaded_bytes;

    let batch = manager
        .get_batch(&started.batch_id)
        .await
        .expect("active batch telemetry");
    let member = batch
        .runs
        .iter()
        .find(|run| run.run_id == run_id)
        .expect("active batch member");
    assert_eq!(member.progress.in_flight_requests, 3);
    assert_eq!(member.progress.downloaded_bytes, live_downloaded);
    assert_eq!(member.progress.uploaded_bytes, live_uploaded);

    let page = manager
        .list_runs(None, None, None, Some(10))
        .await
        .expect("active list_runs telemetry");
    let listed = page
        .items
        .iter()
        .find(|run| run.run_id == run_id)
        .expect("active listed run");
    assert_eq!(listed.progress.in_flight_requests, 3);
    assert_eq!(listed.progress.downloaded_bytes, live_downloaded);
    assert_eq!(listed.progress.uploaded_bytes, live_uploaded);

    let finished = wait_for_terminal(&manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    assert_eq!(finished.progress.done, 4);
    let events = collect_until(
        &capture,
        |events| {
            let run_events = events_for(events, &run_id);
            run_events
                .iter()
                .any(|event| event["type"] == "run_finished" && event["state"] == "completed")
                && run_events.iter().any(|event| {
                    event["type"] == "run_progress"
                        && event["in_flight_requests"]
                            .as_u64()
                            .is_some_and(|value| value > 0)
                })
        },
        "live telemetry progress and run_finished events",
    )
    .await;
    let live_progress_event = events_for(&events, &run_id)
        .into_iter()
        .find(|event| {
            event["type"] == "run_progress"
                && event["in_flight_requests"]
                    .as_u64()
                    .is_some_and(|value| value > 0)
        })
        .expect("active telemetry progress event");
    assert_eq!(
        key_set(live_progress_event),
        strs(&[
            "type",
            "run_id",
            "seq",
            "state",
            "queued",
            "in_flight",
            "done",
            "failed",
            "skipped",
            "excluded",
            "pages_per_second",
            "active_hosts",
            "in_flight_requests",
            "downloaded_bytes",
            "uploaded_bytes",
        ])
    );
    assert!(live_progress_event["downloaded_bytes"].as_u64().is_some());
    assert!(live_progress_event["uploaded_bytes"].as_u64().unwrap() > 0);
    let finished_event = events_for(&events, &run_id)
        .into_iter()
        .find(|event| event["type"] == "run_finished")
        .expect("run_finished event");
    let expected_downloaded = root_body.len() as u64
        + child_bodies
            .iter()
            .map(|body| body.len() as u64)
            .sum::<u64>();
    assert_eq!(finished_event["progress"]["in_flight_requests"], 0);
    assert_eq!(
        finished_event["progress"]["downloaded_bytes"],
        expected_downloaded
    );
    assert!(
        finished_event["progress"]["uploaded_bytes"]
            .as_u64()
            .unwrap()
            > 0
    );

    // Once the run is terminal the app-DB stored history reports zero
    // live-only telemetry while durable counters remain intact.
    let stored_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let summary = manager.get_run(&run_id).await.expect("completed summary");
        if summary.state == RunState::Completed
            && summary.progress.in_flight_requests == 0
            && summary.progress.downloaded_bytes == 0
            && summary.progress.uploaded_bytes == 0
        {
            assert_eq!(summary.progress.done, 4);
            break;
        }
        assert!(
            tokio::time::Instant::now() < stored_deadline,
            "completed stored summary must report zero telemetry: {:?}",
            summary.progress
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let stored = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("stored row read")
        .expect("stored row");
    assert_eq!(stored.state, RunState::Completed);
    assert_eq!(
        (
            stored.progress.in_flight_requests,
            stored.progress.downloaded_bytes,
            stored.progress.uploaded_bytes
        ),
        (0, 0, 0)
    );
    let stored_summary = RunSummary::from(stored);
    assert_eq!(
        (
            stored_summary.progress.in_flight_requests,
            stored_summary.progress.downloaded_bytes,
            stored_summary.progress.uploaded_bytes
        ),
        (0, 0, 0)
    );
    let completed_batch = manager
        .get_batch(&started.batch_id)
        .await
        .expect("completed batch");
    let completed_member = completed_batch
        .runs
        .iter()
        .find(|run| run.run_id == run_id)
        .expect("completed batch member");
    assert_eq!(
        (
            completed_member.progress.in_flight_requests,
            completed_member.progress.downloaded_bytes,
            completed_member.progress.uploaded_bytes
        ),
        (0, 0, 0)
    );
    let completed_page = manager
        .list_runs(None, None, None, Some(10))
        .await
        .expect("completed history list");
    let completed_listed = completed_page
        .items
        .iter()
        .find(|run| run.run_id == run_id)
        .expect("completed listed run");
    assert_eq!(
        (
            completed_listed.progress.in_flight_requests,
            completed_listed.progress.downloaded_bytes,
            completed_listed.progress.uploaded_bytes
        ),
        (0, 0, 0)
    );
}

#[tokio::test]
async fn paused_stored_summary_reports_zero_telemetry_after_live_progress() {
    let server = TestServer::start().await;
    let host = "127.0.0.1";
    server.set_page_with_delay(
        host,
        "/",
        "<html><body>slow pause telemetry</body></html>",
        Duration::from_millis(1500),
    );
    let temp = TempDir::new("run-telemetry-paused");
    let (manager, _opener, _output_root, _db_path) = setup_manager(&temp).await;
    let mut input = site_input("Paused Telemetry Site", &format!("{}/", server.base_url()));
    input.js_mode = JsMode::Never;
    let site = manager.db().save_site(input).await.expect("save site");
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let live = loop {
        let summary = manager.get_run(&run_id).await.expect("live summary");
        if summary.progress.in_flight_requests > 0 && summary.progress.uploaded_bytes > 0 {
            break summary;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "expected live in-flight telemetry before pause, last progress: {:?}",
            summary.progress
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(live.state, RunState::Running);
    assert!(live.progress.in_flight_requests > 0);
    assert!(live.progress.uploaded_bytes > 0);

    let paused = manager.pause_run(&run_id).await.expect("pause run");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    let stored = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("stored paused read")
        .expect("stored paused row");
    assert_eq!(stored.state, RunState::Paused);
    assert_eq!(stored.pause_reason, Some(PauseReason::User));
    assert_eq!(
        (
            stored.progress.in_flight_requests,
            stored.progress.downloaded_bytes,
            stored.progress.uploaded_bytes
        ),
        (0, 0, 0),
        "stored paused progress must not persist live telemetry"
    );
    let stored_summary = RunSummary::from(stored);
    assert_eq!(
        (
            stored_summary.progress.in_flight_requests,
            stored_summary.progress.downloaded_bytes,
            stored_summary.progress.uploaded_bytes
        ),
        (0, 0, 0),
        "RunSummary::from(stored paused row) reports zero telemetry"
    );
}

#[tokio::test]
async fn duplicate_domain_rejected_while_non_terminal_and_other_domain_accepted() {
    let server = TestServer::start().await;
    server.set_delay("/", Duration::from_millis(500));
    let other_host = "other.duplicate.example.com";
    register_test_host_override(other_host, server.addr());
    let temp = TempDir::new("run-duplicate");
    let (manager, _opener, _output_root, _db_path) = setup_manager(&temp).await;
    let site_a = manager
        .db()
        .save_site(site_input("Site A", &format!("{}/", server.base_url())))
        .await
        .expect("save site A");
    let site_b = manager
        .db()
        .save_site(site_input(
            "Site B",
            &format!("{}/second", server.base_url()),
        ))
        .await
        .expect("save site B");
    let site_c = manager
        .db()
        .save_site(site_input(
            "Site C",
            &format!("http://{other_host}:{}/", server.addr().port()),
        ))
        .await
        .expect("save site C");

    let first = manager
        .start_run(StartRunRequest {
            site_id: site_a.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start first run");
    let rejected = manager
        .start_run(StartRunRequest {
            site_id: site_b.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect_err("same registrable domain must be rejected while non-terminal");
    assert_eq!(rejected.code, "domain_in_use");
    assert_eq!(rejected.field.as_deref(), Some("site_id"));

    let other = manager
        .start_run(StartRunRequest {
            site_id: site_c.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("different registrable domain accepted");
    assert_ne!(other.run.run_id, first.run.run_id);
    assert_eq!(other.run.registrable_domain, "example.com");

    let other_final = wait_for_terminal(&manager, &other.run.run_id).await;
    assert_eq!(other_final.state, RunState::Completed);
    let first_final = wait_for_terminal(&manager, &first.run.run_id).await;
    assert_eq!(first_final.state, RunState::Completed);

    let again = manager
        .start_run(StartRunRequest {
            site_id: site_b.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("same domain accepted once previous run is terminal");
    assert_eq!(again.run.registrable_domain, "127.0.0.1");
    let again_final = wait_for_terminal(&manager, &again.run.run_id).await;
    assert_eq!(again_final.state, RunState::Completed);
}

#[tokio::test]
async fn subscribe_events_orders_dto_payloads_and_resubscribe_replaces_stale_channel() {
    let server = TestServer::start().await;
    let temp = TempDir::new("run-events");
    let (manager, _opener, _output_root, _db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input(
            "Events Site",
            &format!("{}/", server.base_url()),
        ))
        .await
        .expect("save site");

    manager.subscribe_events(failing_channel());
    let first = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run with stale subscriber");
    let first_final = wait_for_terminal(&manager, &first.run.run_id).await;
    assert_eq!(
        first_final.state,
        RunState::Completed,
        "a failing channel must not stop the run"
    );

    let (capture_a, channel_a) = EventCapture::new();
    manager.subscribe_events(channel_a);
    let second = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run after resubscribe");
    let second_final = wait_for_terminal(&manager, &second.run.run_id).await;
    assert_eq!(second_final.state, RunState::Completed);
    let events = collect_until(
        &capture_a,
        |events| {
            events_for(events, &second.run.run_id)
                .iter()
                .any(|event| event["type"] == "run_finished")
        },
        "second run finished event",
    )
    .await;
    let second_events = events_for(&events, &second.run.run_id);
    assert!(!second_events.is_empty());
    let mut last_seq = 0;
    for event in &second_events {
        let seq = event["seq"].as_u64().expect("numeric seq");
        assert!(
            seq > last_seq,
            "seq must strictly increase: {second_events:?}"
        );
        last_seq = seq;
        assert_eq!(event["run_id"], second.run.run_id);
        match event["type"].as_str().expect("event type") {
            "run_state_changed" => assert_eq!(
                key_set(event),
                strs(&[
                    "type",
                    "run_id",
                    "seq",
                    "state",
                    "at",
                    "pause_reason",
                    "error_summary"
                ])
            ),
            "run_progress" => assert_eq!(
                key_set(event),
                strs(&[
                    "type",
                    "run_id",
                    "seq",
                    "state",
                    "queued",
                    "in_flight",
                    "done",
                    "failed",
                    "skipped",
                    "excluded",
                    "pages_per_second",
                    "active_hosts",
                    "in_flight_requests",
                    "downloaded_bytes",
                    "uploaded_bytes"
                ])
            ),
            "run_log" => {
                assert_eq!(key_set(event), strs(&["type", "run_id", "seq", "entries"]));
                let entries = event["entries"].as_array().expect("log entries array");
                assert!(!entries.is_empty());
                for entry in entries {
                    assert_eq!(key_set(entry), strs(&["seq", "at", "level", "message"]));
                }
            }
            "run_finished" => {
                assert_eq!(
                    key_set(event),
                    strs(&["type", "run_id", "seq", "state", "output_dir", "progress"])
                );
                assert_eq!(
                    key_set(&event["progress"]),
                    strs(&[
                        "queued",
                        "in_flight",
                        "done",
                        "failed",
                        "skipped",
                        "excluded",
                        "pages_per_second",
                        "active_hosts",
                        "in_flight_requests",
                        "downloaded_bytes",
                        "uploaded_bytes"
                    ])
                );
            }
            other => panic!("unexpected event type {other}"),
        }
    }
    let states: Vec<&str> = second_events
        .iter()
        .filter(|event| event["type"] == "run_state_changed")
        .map(|event| event["state"].as_str().expect("state string"))
        .collect();
    assert_eq!(states, vec!["running", "completed"]);
    let running_pos = second_events
        .iter()
        .position(|event| event["type"] == "run_state_changed" && event["state"] == "running")
        .expect("running state event");
    let finished_pos = second_events
        .iter()
        .position(|event| event["type"] == "run_finished")
        .expect("finished event");
    assert!(running_pos < finished_pos, "running must precede finished");
    let finished = &second_events[finished_pos];
    assert_eq!(finished["state"], "completed");
    assert_eq!(finished["output_dir"], second_final.output_dir);
    assert_eq!(finished["progress"]["done"], 1);
    let state_event = &second_events[running_pos];
    assert!(state_event["pause_reason"].is_null());
    assert!(state_event["error_summary"].is_null());
    assert!(!state_event["at"].as_str().expect("at string").is_empty());
    assert!(second_events.iter().any(|event| event["type"] == "run_log"));

    let (capture_b, channel_b) = EventCapture::new();
    manager.subscribe_events(channel_b);
    capture_a.clear();
    let third = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run after replacing subscriber");
    wait_for_terminal(&manager, &third.run.run_id).await;
    let b_events = collect_until(
        &capture_b,
        |events| {
            events_for(events, &third.run.run_id)
                .iter()
                .any(|event| event["type"] == "run_finished")
        },
        "third run finished event on replaced channel",
    )
    .await;
    assert!(events_for(&b_events, &third.run.run_id).len() >= 2);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        events_for(&capture_a.snapshot(), &third.run.run_id).is_empty(),
        "replaced channel must not receive further events"
    );
}

#[test]
fn event_pump_coalesces_bursts_batches_logs_and_preserves_order() {
    assert_eq!(EVENT_FLUSH_INTERVAL, Duration::from_millis(250));
    assert_eq!(1000 / EVENT_FLUSH_INTERVAL.as_millis(), 4);

    let run_id = "run-1";
    let mut pump = EventPump::new();
    for seq in 1..=100 {
        assert!(
            pump.push(progress_event(run_id, seq, seq)).is_empty(),
            "progress waits for the next flush tick"
        );
    }
    assert!(!pump.is_empty());
    let flushed = pump.flush();
    assert_eq!(flushed.len(), 1);
    match &flushed[0] {
        AppEvent::RunProgress {
            run_id: id,
            seq,
            done,
            ..
        } => {
            assert_eq!(id, run_id);
            assert_eq!(*seq, 100);
            assert_eq!(*done, 100);
        }
        other => panic!("unexpected event {other:?}"),
    }
    assert!(pump.is_empty());

    let mut delivered = Vec::new();
    for bucket in 0..4 {
        for offset in 1..=25 {
            let seq = bucket * 25 + offset;
            delivered.extend(pump.push(progress_event(run_id, seq, seq)));
        }
        delivered.extend(pump.flush());
    }
    delivered.extend(pump.flush());
    assert_eq!(
        delivered.len(),
        4,
        "one second at 250 ms ticks emits at most four updates"
    );
    let delivered_seq: Vec<u64> = delivered
        .iter()
        .map(|event| match event {
            AppEvent::RunProgress { seq, .. } => *seq,
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(delivered_seq, vec![25, 50, 75, 100]);

    let mut pump = EventPump::new();
    assert!(
        pump.push(RunEvent::RunLog {
            run_id: run_id.to_owned(),
            seq: 1,
            entries: vec![log_entry(1)],
        })
        .is_empty()
    );
    assert!(
        pump.push(RunEvent::RunLog {
            run_id: run_id.to_owned(),
            seq: 2,
            entries: vec![log_entry(2), log_entry(3)],
        })
        .is_empty()
    );
    assert!(
        pump.push(RunEvent::RunDataChanged {
            run_id: run_id.to_owned(),
            seq: 3,
            kinds: vec![DataKind::Subdomains, DataKind::Links],
        })
        .is_empty()
    );
    assert!(
        pump.push(RunEvent::RunDataChanged {
            run_id: run_id.to_owned(),
            seq: 4,
            kinds: vec![DataKind::Links, DataKind::Files],
        })
        .is_empty()
    );
    let flushed = pump.flush();
    assert_eq!(flushed.len(), 2);
    match &flushed[0] {
        AppEvent::RunLog { seq, entries, .. } => {
            assert_eq!(*seq, 2);
            assert_eq!(
                entries.iter().map(|entry| entry.seq).collect::<Vec<_>>(),
                vec![1, 2, 3]
            );
        }
        other => panic!("unexpected event {other:?}"),
    }
    match &flushed[1] {
        AppEvent::RunDataChanged { seq, kinds, .. } => {
            assert_eq!(*seq, 4);
            assert_eq!(
                kinds,
                &vec![DataKind::Subdomains, DataKind::Links, DataKind::Files]
            );
        }
        other => panic!("unexpected event {other:?}"),
    }

    let mut pump = EventPump::new();
    assert!(
        pump.push(RunEvent::RunLog {
            run_id: run_id.to_owned(),
            seq: 1,
            entries: vec![log_entry(1)],
        })
        .is_empty()
    );
    assert!(pump.push(progress_event(run_id, 2, 1)).is_empty());
    let emitted = pump.push(RunEvent::RunStateChanged {
        run_id: run_id.to_owned(),
        seq: 3,
        state: RunState::Completed,
        pause_reason: None,
        error_summary: None,
        at: "2026-12-17T00:00:01.000Z".to_owned(),
    });
    let emitted_seq: Vec<u64> = emitted
        .iter()
        .map(|event| match event {
            AppEvent::RunLog { seq, .. }
            | AppEvent::RunProgress { seq, .. }
            | AppEvent::RunStateChanged { seq, .. } => *seq,
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(emitted_seq, vec![1, 2, 3]);
    assert!(pump.is_empty());

    let required = map_run_event(RunEvent::VerificationRequired {
        run_id: run_id.to_owned(),
        seq: 9,
        pending: PendingVerification {
            host: "example.com".to_owned(),
            origin: "https://example.com".to_owned(),
            attempt: 1,
            reason: VerificationReason::Challenge,
        },
    });
    assert_eq!(
        serde_json::to_value(required).expect("serialize verification_required"),
        json!({
            "type": "verification_required",
            "run_id": "run-1",
            "seq": 9,
            "host": "example.com",
            "origin": "https://example.com",
            "attempt": 1,
            "reason": "challenge"
        })
    );
    let resolved = map_run_event(RunEvent::VerificationResolved {
        run_id: run_id.to_owned(),
        seq: 10,
        host: "example.com".to_owned(),
        outcome: VerificationOutcome::Resumed,
    });
    assert_eq!(
        serde_json::to_value(resolved).expect("serialize verification_resolved"),
        json!({
            "type": "verification_resolved",
            "run_id": "run-1",
            "seq": 10,
            "host": "example.com",
            "outcome": "resumed"
        })
    );
}

#[tokio::test]
async fn list_run_logs_pages_newest_entries_oldest_to_newest_without_gaps() {
    let server = TestServer::start().await;
    server.set_delay("/", Duration::from_millis(200));
    let temp = TempDir::new("run-logs");
    let (manager, _opener, _output_root, _db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input("Logs Site", &format!("{}/", server.base_url())))
        .await
        .expect("save site");
    let start = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let active_page = manager
            .list_run_logs(&start.run.run_id, None, Some(10))
            .await
            .expect("active logs");
        if !active_page.items.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no logs appeared while run was active"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let final_run = wait_for_terminal(&manager, &start.run.run_id).await;
    assert_eq!(final_run.state, RunState::Completed);
    let all = manager
        .list_run_logs(&start.run.run_id, None, Some(100))
        .await
        .expect("all logs");
    assert!(
        all.items.len() >= 2,
        "expected multiple log entries: {:?}",
        all.items
    );
    assert_eq!(all.next_cursor, None);
    for pair in all.items.windows(2) {
        assert!(pair[0].seq < pair[1].seq);
    }
    let default_page = manager
        .list_run_logs(&start.run.run_id, None, None)
        .await
        .expect("default page");
    assert_eq!(default_page, all);

    let mut pages: Vec<Vec<LogEntry>> = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page = manager
            .list_run_logs(&start.run.run_id, cursor.as_deref(), Some(2))
            .await
            .expect("paged logs");
        assert!(page.items.len() <= 2);
        for pair in page.items.windows(2) {
            assert!(pair[0].seq < pair[1].seq);
        }
        pages.push(page.items);
        match page.next_cursor {
            Some(next) => {
                assert_ne!(Some(next.clone()), cursor, "cursor must advance");
                cursor = Some(next);
            }
            None => break,
        }
    }
    assert!(pages.len() >= 2, "expected multiple pages: {pages:?}");
    assert_eq!(
        pages[0].last().expect("newest page entry").seq,
        all.items.last().expect("latest log entry").seq,
        "first page holds the newest entries"
    );
    for pair in pages.windows(2) {
        assert!(
            pair[1].last().expect("older page entry").seq
                < pair[0].first().expect("newer page entry").seq,
            "older page must precede newer page"
        );
    }
    let mut combined: Vec<LogEntry> = pages.into_iter().rev().flatten().collect();
    combined.sort_by_key(|entry| entry.seq);
    assert_eq!(combined, all.items);

    let error = manager
        .list_run_logs(&start.run.run_id, Some("not-a-cursor"), Some(2))
        .await
        .expect_err("invalid cursor rejected");
    assert_eq!(error.code, "invalid_config");
    assert_eq!(error.field.as_deref(), Some("cursor"));

    let error = manager
        .list_run_logs("01900000-0000-7000-8000-000000009999", None, None)
        .await
        .expect_err("unknown run logs rejected");
    assert_eq!(error.code, "not_found");
    assert_eq!(error.field.as_deref(), Some("run_id"));
}

#[tokio::test]
async fn open_run_folder_validates_destinations_and_reports_missing_folders() {
    let server = TestServer::start().await;
    let temp = TempDir::new("run-folders");
    let (manager, opener, _output_root, _db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input(
            "Folders Site",
            &format!("{}/", server.base_url()),
        ))
        .await
        .expect("save site");
    let start = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let final_run = wait_for_terminal(&manager, &start.run.run_id).await;
    assert_eq!(final_run.state, RunState::Completed);
    let output_dir = PathBuf::from(&final_run.output_dir);

    manager
        .open_run_folder(&start.run.run_id, None)
        .await
        .expect("open run root");
    manager
        .open_run_folder(&start.run.run_id, Some("links"))
        .await
        .expect("open links folder");
    let opened = opener.snapshot();
    assert_eq!(opened.len(), 2);
    assert_eq!(
        opened[0],
        fs::canonicalize(&output_dir).expect("canonical run root")
    );
    assert_eq!(
        opened[1],
        fs::canonicalize(output_dir.join("links")).expect("canonical links folder")
    );

    let another_run_path = output_dir.to_string_lossy().into_owned();
    let invalid_subpaths = [
        "..",
        "../other",
        "links/..",
        "C:\\Windows",
        "/absolute",
        "unknown",
        "links/nested",
        "LINKS",
        "",
        another_run_path.as_str(),
    ];
    for bad in invalid_subpaths {
        let error = manager
            .open_run_folder(&start.run.run_id, Some(bad))
            .await
            .expect_err("invalid subpath rejected");
        assert_eq!(error.code, "validation_error", "{bad}: {error:?}");
        assert_eq!(error.field.as_deref(), Some("subpath"));
    }
    assert_eq!(
        opener.snapshot().len(),
        2,
        "opener not called for rejected subpaths"
    );

    let error = manager
        .open_run_folder(&start.run.run_id, Some("saved"))
        .await
        .expect_err("missing saved folder rejected");
    assert_eq!(error.code, "not_found");
    assert_eq!(error.field.as_deref(), Some("subpath"));

    let error = manager
        .open_run_folder("01900000-0000-7000-8000-000000009999", None)
        .await
        .expect_err("unknown run rejected");
    assert_eq!(error.code, "not_found");
    assert_eq!(error.field.as_deref(), Some("run_id"));

    let remove_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match fs::remove_dir_all(&output_dir) {
            Ok(()) => break,
            Err(error) if tokio::time::Instant::now() < remove_deadline => {
                let _ = error;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("remove run directory: {error}"),
        }
    }
    let error = manager
        .open_run_folder(&start.run.run_id, None)
        .await
        .expect_err("missing run folder rejected");
    assert_eq!(error.code, "not_found");
    assert_eq!(error.field.as_deref(), Some("run_id"));
    assert_eq!(opener.snapshot().len(), 2);
    let history = manager
        .get_run(&start.run.run_id)
        .await
        .expect("history preserved after folder removal");
    assert_eq!(history.state, RunState::Completed);
    assert_eq!(history.output_dir, final_run.output_dir);
    let logs_error = manager
        .list_run_logs(&start.run.run_id, None, None)
        .await
        .expect_err("missing run db reported");
    assert_eq!(logs_error.code, "not_found");
    assert_eq!(logs_error.field.as_deref(), Some("run_id"));
}

#[tokio::test]
async fn start_run_errors_leave_no_rows_and_valid_overrides_update_only_the_run_and_gate() {
    let server = TestServer::start().await;
    let temp = TempDir::new("run-edge");
    let (manager, opener, output_root, db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input("Edge Site", &format!("{}/", server.base_url())))
        .await
        .expect("save site");

    let error = manager
        .start_run(StartRunRequest {
            site_id: "01900000-0000-7000-8000-000000009999".to_owned(),
            ..StartRunRequest::default()
        })
        .await
        .expect_err("unknown site rejected");
    assert_eq!(error.code, "not_found");
    assert_eq!(error.field.as_deref(), Some("site_id"));

    for (request, field) in [
        (
            StartRunRequest {
                site_id: site.site_id.clone(),
                per_site_concurrency: Some(0),
                ..StartRunRequest::default()
            },
            "per_site_concurrency",
        ),
        (
            StartRunRequest {
                site_id: site.site_id.clone(),
                per_site_concurrency: Some(33),
                ..StartRunRequest::default()
            },
            "per_site_concurrency",
        ),
        (
            StartRunRequest {
                site_id: site.site_id.clone(),
                global_concurrency: Some(0),
                ..StartRunRequest::default()
            },
            "global_concurrency",
        ),
        (
            StartRunRequest {
                site_id: site.site_id.clone(),
                global_concurrency: Some(129),
                ..StartRunRequest::default()
            },
            "global_concurrency",
        ),
    ] {
        let error = manager
            .start_run(request)
            .await
            .expect_err("invalid override rejected");
        assert_eq!(error.code, "validation_error");
        assert_eq!(error.field.as_deref(), Some(field));
    }
    assert_eq!(query_count(&db_path, "runs"), 0);
    assert_eq!(query_count(&db_path, "batches"), 0);

    let blocked_root = temp.join("blocked-output");
    fs::write(&blocked_root, b"not a directory").expect("write blocking file");
    manager
        .db()
        .set_app_settings(AppSettings {
            output_root: blocked_root.to_string_lossy().into_owned(),
            global_concurrency: 8,
        })
        .await
        .expect("set blocked output root");
    let error = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect_err("unwritable output root rejected");
    assert_eq!(error.code, "storage_error");
    assert_eq!(query_count(&db_path, "runs"), 0, "no orphan run row");
    assert_eq!(query_count(&db_path, "batches"), 0, "no orphan batch row");
    assert_eq!(
        manager
            .db()
            .get_app_settings()
            .await
            .expect("settings")
            .global_concurrency,
        8
    );

    let saved_root = AppSettings {
        output_root: output_root.to_string_lossy().into_owned(),
        global_concurrency: 8,
    };
    manager
        .db()
        .set_app_settings(saved_root.clone())
        .await
        .expect("restore output root");
    fs::create_dir_all(&output_root).expect("create saved output root");
    let other_root = temp.join("other-root");
    fs::create_dir_all(&other_root).expect("create other root");
    for rejected in [
        other_root.to_string_lossy().into_owned(),
        "relative/path".to_owned(),
        String::new(),
    ] {
        let error = manager
            .start_run(StartRunRequest {
                site_id: site.site_id.clone(),
                output_root: Some(rejected),
                ..StartRunRequest::default()
            })
            .await
            .expect_err("unapproved output root rejected");
        assert_eq!(error.code, "validation_error");
        assert_eq!(error.field.as_deref(), Some("output_root"));
    }
    assert!(
        fs::read_dir(&other_root)
            .expect("read other root")
            .next()
            .is_none(),
        "rejected override must not create files"
    );
    assert!(
        fs::read_dir(&output_root)
            .expect("read saved root")
            .next()
            .is_none(),
        "rejected override must not create run directories"
    );
    assert_eq!(query_count(&db_path, "runs"), 0);
    assert_eq!(
        manager.db().get_app_settings().await.expect("settings"),
        saved_root
    );

    let equivalent_override = format!("{}.", output_root.display());
    let start = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            per_site_concurrency: Some(2),
            global_concurrency: Some(2),
            output_root: Some(equivalent_override),
        })
        .await
        .expect("accepted canonical-equivalent override");
    assert_eq!(start.run.state, RunState::Queued);
    let settings = manager.db().get_app_settings().await.expect("settings");
    assert_eq!(settings.global_concurrency, 2);
    assert_eq!(settings.output_root, saved_root.output_root);
    let final_run = wait_for_terminal(&manager, &start.run.run_id).await;
    assert_eq!(final_run.state, RunState::Completed);
    assert!(PathBuf::from(&final_run.output_dir).starts_with(&output_root));

    let config = manager
        .get_run_config(&start.run.run_id)
        .await
        .expect("run config");
    assert_eq!(config.per_site_concurrency, 2);
    let stored_site = manager
        .db()
        .get_site(&site.site_id)
        .await
        .expect("get site")
        .expect("site exists");
    assert_eq!(
        stored_site.per_site_concurrency, 4,
        "site defaults unchanged by run override"
    );
    let connection = Connection::open(&db_path).expect("open app db raw");
    let batch_global: i64 = connection
        .query_row(
            "SELECT global_concurrency FROM batches WHERE batch_id = ?1",
            [&start.batch_id],
            |row| row.get(0),
        )
        .expect("read batch global concurrency");
    assert_eq!(batch_global, 2);
    drop(connection);

    let gate = manager.gate();
    let first_permit = gate.acquire().await;
    let second_permit = gate.acquire().await;
    let third = tokio::time::timeout(Duration::from_millis(60), gate.acquire()).await;
    assert!(third.is_err(), "gate must block a third permit at limit 2");
    drop(first_permit);
    drop(second_permit);

    let second = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run with saved defaults");
    let second_final = wait_for_terminal(&manager, &second.run.run_id).await;
    assert_eq!(second_final.state, RunState::Completed);
    let second_config = manager
        .get_run_config(&second.run.run_id)
        .await
        .expect("second run config");
    assert_eq!(second_config.per_site_concurrency, 4);
    assert_eq!(query_count(&db_path, "runs"), 2);

    assert_eq!(
        manager
            .get_run("01900000-0000-7000-8000-000000009999")
            .await
            .expect_err("unknown get_run")
            .code,
        "not_found"
    );
    assert_eq!(
        manager
            .get_run_config("01900000-0000-7000-8000-000000009999")
            .await
            .expect_err("unknown get_run_config")
            .code,
        "not_found"
    );
    assert!(opener.snapshot().is_empty());
}
