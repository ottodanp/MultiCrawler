mod support;

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use multicrawler_client_lib::db::{AppDb, AppSettings, NewBatchRecord, NewRunRecord};
use multicrawler_client_lib::error::CmdError;
use multicrawler_client_lib::events::AppEvent;
use multicrawler_client_lib::manager::batch::StartBatchRequest;
use multicrawler_client_lib::manager::history::RunPage;
use multicrawler_client_lib::manager::run_handle::{RunSummary, StartRunRequest};
use multicrawler_client_lib::manager::{FolderOpener, RunManager};
use multicrawler_crawler::browser::{
    clear_test_browser_gateways, register_test_browser_unavailable,
};
use multicrawler_crawler::http::register_test_host_override;
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::{
    CrawlRunSpec, JsMode, PauseReason, PendingVerification, RequestGate, RunProgress, RunReader,
    RunSnapshot, RunState, VerificationReason,
};
use rusqlite::{Connection, OpenFlags};
use support::{EventCapture, TempDir, TestServer, site_input};
use uuid::Uuid;

#[derive(Default)]
struct RecordingOpener {
    paths: Mutex<Vec<PathBuf>>,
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

struct ManagerFixture {
    manager: RunManager,
    output_root: PathBuf,
    db_path: PathBuf,
    local_data_root: PathBuf,
}

async fn setup_manager(temp: &TempDir) -> ManagerFixture {
    let db_path = temp.join("app-data").join("app.db");
    let output_root = temp.join("outputs");
    let local_data_root = temp.join("local-app-data");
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
        opener as Arc<dyn FolderOpener>,
        local_data_root.clone(),
    );
    ManagerFixture {
        manager,
        output_root,
        db_path,
        local_data_root,
    }
}

fn http_site(
    name: &str,
    host: &str,
    port: u16,
    path: &str,
) -> multicrawler_client_lib::db::SiteInput {
    let mut site = site_input(name, &format!("http://{host}:{port}{path}"));
    site.js_mode = JsMode::Never;
    site
}

fn override_hosts(server: &TestServer, hosts: &[&str]) {
    for host in hosts {
        register_test_host_override(host, server.addr());
    }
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

fn dir_entry_count(path: &Path) -> usize {
    fs::read_dir(path)
        .map(|entries| entries.count())
        .unwrap_or(0)
}

fn seeded_record(
    run_id: &str,
    batch_id: &str,
    site_id: &str,
    host: &str,
    output_dir: &Path,
    created_at: &str,
) -> NewRunRecord {
    let spec = CrawlRunSpec {
        root_url: format!("https://{host}/"),
        ..CrawlRunSpec::default()
    };
    let config = spec.snapshot().expect("config snapshot");
    NewRunRecord {
        run_id: run_id.to_owned(),
        batch_id: batch_id.to_owned(),
        site_id: site_id.to_owned(),
        site_name: host.to_owned(),
        root_url: config.root_url.clone(),
        registrable_domain: config.registrable_domain.clone(),
        output_dir: output_dir.to_string_lossy().into_owned(),
        config,
        created_at: created_at.to_owned(),
        batch_global_concurrency: 8,
        update_global_concurrency: None,
    }
}

#[tokio::test]
async fn start_batch_validates_atomically_and_runs_two_sites_under_one_batch() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host_a = "one.batchone.test";
    let host_a2 = "two.batchone.test";
    let host_b = "one.batchtwo.test";
    override_hosts(&server, &[host_a, host_a2, host_b]);
    server.set_page(host_a, "/", "<html><a href=\"/next\">Next</a></html>");
    server.set_page(host_a, "/next", "<html>next</html>");
    server.set_page_with_delay(
        host_a2,
        "/",
        "<html>slow</html>",
        Duration::from_millis(1200),
    );
    server.set_page(host_b, "/", "<html>B root</html>");

    let temp = TempDir::new("batch-main");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site_a = manager
        .db()
        .save_site(http_site("Site A", host_a, port, "/"))
        .await
        .expect("save site A");
    let site_a2 = manager
        .db()
        .save_site(http_site("Site A2", host_a2, port, "/"))
        .await
        .expect("save site A2");
    let site_b = manager
        .db()
        .save_site(http_site("Site B", host_b, port, "/"))
        .await
        .expect("save site B");

    // Duplicate registrable domain inside one batch is rejected atomically.
    let duplicate = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![site_a.site_id.clone(), site_a2.site_id.clone()],
            global_concurrency: Some(3),
            output_root: None,
        })
        .await
        .expect_err("duplicate domain rejected");
    assert_eq!(duplicate.code, "domain_in_use");
    assert_eq!(duplicate.field.as_deref(), Some("site_ids"));
    assert_eq!(query_count(&fixture.db_path, "batches"), 0);
    assert_eq!(query_count(&fixture.db_path, "runs"), 0);
    assert_eq!(dir_entry_count(&fixture.output_root), 0);
    assert_eq!(
        manager
            .db()
            .get_app_settings()
            .await
            .expect("settings")
            .global_concurrency,
        8
    );

    // Unknown site is rejected before any row or directory is created.
    let unknown = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![
                site_b.site_id.clone(),
                "01900000-0000-7000-8000-000000009999".to_owned(),
            ],
            global_concurrency: None,
            output_root: None,
        })
        .await
        .expect_err("unknown site rejected");
    assert_eq!(unknown.code, "not_found");
    assert_eq!(unknown.field.as_deref(), Some("site_id"));
    assert_eq!(query_count(&fixture.db_path, "batches"), 0);
    assert_eq!(query_count(&fixture.db_path, "runs"), 0);
    assert_eq!(dir_entry_count(&fixture.output_root), 0);

    // Empty site_ids and out-of-range concurrency are validation errors.
    let empty = manager
        .start_batch(StartBatchRequest {
            site_ids: Vec::new(),
            global_concurrency: None,
            output_root: None,
        })
        .await
        .expect_err("empty batch rejected");
    assert_eq!(empty.code, "validation_error");
    assert_eq!(empty.field.as_deref(), Some("site_ids"));
    for limit in [0_u32, 129] {
        let error = manager
            .start_batch(StartBatchRequest {
                site_ids: vec![site_b.site_id.clone()],
                global_concurrency: Some(limit),
                output_root: None,
            })
            .await
            .expect_err("invalid global concurrency rejected");
        assert_eq!(error.code, "validation_error");
        assert_eq!(error.field.as_deref(), Some("global_concurrency"));
    }
    assert_eq!(query_count(&fixture.db_path, "batches"), 0);

    // An already-active registrable domain blocks the whole batch atomically.
    let active = manager
        .start_run(StartRunRequest {
            site_id: site_a2.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start active run");
    let rejected_active = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![site_a.site_id.clone(), site_b.site_id.clone()],
            global_concurrency: Some(3),
            output_root: None,
        })
        .await
        .expect_err("active domain rejected");
    assert_eq!(rejected_active.code, "domain_in_use");
    assert_eq!(rejected_active.field.as_deref(), Some("site_ids"));
    assert_eq!(query_count(&fixture.db_path, "batches"), 1);
    assert_eq!(query_count(&fixture.db_path, "runs"), 1);
    assert_eq!(dir_entry_count(&fixture.output_root), 1);
    let cancelled = manager
        .cancel_run(&active.run.run_id)
        .await
        .expect("cancel active run");
    assert_eq!(cancelled.state, RunState::Cancelled);

    // A valid two-site batch creates both runs and directories under one batch.
    let started = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![site_a.site_id.clone(), site_b.site_id.clone()],
            global_concurrency: Some(3),
            output_root: None,
        })
        .await
        .expect("start batch");
    assert_eq!(
        Uuid::parse_str(&started.batch_id)
            .expect("batch id UUID")
            .get_version_num(),
        7
    );
    assert_eq!(started.runs.len(), 2);
    assert_eq!(
        key_set(&serde_json::to_value(&started).expect("batch result JSON")),
        strs(&["batch_id", "runs"])
    );
    assert_ne!(started.runs[0].run_id, started.runs[1].run_id);
    assert_ne!(started.runs[0].output_dir, started.runs[1].output_dir);
    for run in &started.runs {
        assert_eq!(run.batch_id, started.batch_id);
        assert_eq!(run.state, RunState::Queued);
        let dir = PathBuf::from(&run.output_dir);
        assert!(dir.is_dir());
        assert!(dir.starts_with(&fixture.output_root));
    }
    let settings = manager.db().get_app_settings().await.expect("settings");
    assert_eq!(settings.global_concurrency, 3);
    assert_eq!(
        settings.output_root,
        fixture.output_root.to_string_lossy().into_owned()
    );
    let connection = Connection::open(&fixture.db_path).expect("open app db");
    let batch_global: i64 = connection
        .query_row(
            "SELECT global_concurrency FROM batches WHERE batch_id = ?1",
            [&started.batch_id],
            |row| row.get(0),
        )
        .expect("batch global");
    assert_eq!(batch_global, 3);
    drop(connection);

    let final_a = wait_for_terminal(manager, &started.runs[0].run_id).await;
    let final_b = wait_for_terminal(manager, &started.runs[1].run_id).await;
    assert_eq!(final_a.state, RunState::Completed);
    assert_eq!(final_b.state, RunState::Completed);
    assert_eq!(final_a.progress.done, 2);
    assert_eq!(final_b.progress.done, 1);
    assert!(
        server
            .requests_for_host(host_a)
            .contains(&"/next".to_owned())
    );
    assert!(server.requests_for_host(host_b).contains(&"/".to_owned()));
    for run in [&final_a, &final_b] {
        assert!(PathBuf::from(&run.output_dir).join("run.json").is_file());
        assert!(PathBuf::from(&run.output_dir).join("run.db").is_file());
    }
    // The event pump mirrors crawler seq values into the durable fence.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    for run_id in [&started.runs[0].run_id, &started.runs[1].run_id] {
        loop {
            let stored = manager
                .db()
                .get_run(run_id)
                .await
                .expect("stored fence read")
                .expect("stored run");
            if stored.last_event_seq > 0 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "event pump did not advance last_event_seq for {run_id}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    // Shared gate reflects the batch launch limit.
    let gate = manager.gate();
    let permits = [
        gate.acquire().await,
        gate.acquire().await,
        gate.acquire().await,
    ];
    let fourth = tokio::time::timeout(Duration::from_millis(60), gate.acquire()).await;
    assert!(
        fourth.is_err(),
        "gate must block a fourth permit at limit 3"
    );
    drop(permits);

    let batch = manager
        .get_batch(&started.batch_id)
        .await
        .expect("get_batch");
    assert_eq!(
        key_set(&serde_json::to_value(&batch).expect("batch JSON")),
        strs(&[
            "batch_id",
            "created_at",
            "global_concurrency",
            "total_runs",
            "active_runs",
            "queued_runs",
            "completed_runs",
            "failed_runs",
            "runs",
        ])
    );
    assert_eq!(batch.batch_id, started.batch_id);
    assert_eq!(batch.global_concurrency, 3);
    assert_eq!(batch.total_runs, 2);
    assert_eq!(batch.active_runs, 0);
    assert_eq!(batch.queued_runs, 0);
    assert_eq!(batch.completed_runs, 2);
    assert_eq!(batch.failed_runs, 0);
    assert_eq!(batch.runs.len(), 2);
    for run in &batch.runs {
        assert_eq!(
            key_set(&serde_json::to_value(run).expect("run JSON")),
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
    }
    let unknown_batch = manager
        .get_batch("01900000-0000-7000-8000-000000009997")
        .await
        .expect_err("unknown batch");
    assert_eq!(unknown_batch.code, "not_found");
    assert_eq!(unknown_batch.field.as_deref(), Some("batch_id"));

    // Reload-safe: a reconstructed manager reproduces the same batch overview.
    let batch_id = started.batch_id.clone();
    let db = AppDb::open(&fixture.db_path).expect("reopen app db");
    let reloaded = RunManager::bootstrap_with_local_data(
        db,
        Arc::new(RecordingOpener::default()) as Arc<dyn FolderOpener>,
        fixture.local_data_root.clone(),
    )
    .expect("reload manager");
    let reloaded_batch = reloaded.get_batch(&batch_id).await.expect("reloaded batch");
    assert_eq!(reloaded_batch, batch);
}

#[tokio::test]
async fn batch_output_root_override_requires_approval_and_does_not_change_settings() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host_a = "one.rootone.test";
    let host_b = "one.roottwo.test";
    override_hosts(&server, &[host_a, host_b]);
    server.set_page(host_a, "/", "<html>A</html>");
    server.set_page(host_b, "/", "<html>B</html>");
    let temp = TempDir::new("batch-root");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site_a = manager
        .db()
        .save_site(http_site("Root A", host_a, port, "/"))
        .await
        .expect("save site A");
    let site_b = manager
        .db()
        .save_site(http_site("Root B", host_b, port, "/"))
        .await
        .expect("save site B");
    let saved_settings = manager.db().get_app_settings().await.expect("settings");

    let other_root = temp.join("other-root");
    fs::create_dir_all(&other_root).expect("create other root");
    for rejected in [
        other_root.to_string_lossy().into_owned(),
        "relative/path".to_owned(),
        String::new(),
        temp.join("missing-root").to_string_lossy().into_owned(),
    ] {
        let error = manager
            .start_batch(StartBatchRequest {
                site_ids: vec![site_a.site_id.clone()],
                global_concurrency: None,
                output_root: Some(rejected),
            })
            .await
            .expect_err("unapproved batch output root rejected");
        assert_eq!(error.code, "validation_error");
        assert_eq!(error.field.as_deref(), Some("output_root"));
    }
    assert_eq!(query_count(&fixture.db_path, "batches"), 0);
    assert_eq!(query_count(&fixture.db_path, "runs"), 0);
    assert_eq!(dir_entry_count(&other_root), 0);
    assert_eq!(
        manager.db().get_app_settings().await.expect("settings"),
        saved_settings
    );

    // Picker-retained directory (U8 helper) is accepted for only this batch.
    let retained_root = temp.join("retained-root");
    fs::create_dir_all(&retained_root).expect("create retained root");
    let canonical_retained = manager
        .retain_output_root(&retained_root)
        .expect("retain root");
    assert_eq!(
        canonical_retained,
        fs::canonicalize(&retained_root).expect("canonical retained")
    );
    let started = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![site_a.site_id.clone(), site_b.site_id.clone()],
            global_concurrency: Some(4),
            output_root: Some(retained_root.to_string_lossy().into_owned()),
        })
        .await
        .expect("retained root accepted");
    for run in &started.runs {
        assert!(PathBuf::from(&run.output_dir).starts_with(&canonical_retained));
    }
    let after = manager.db().get_app_settings().await.expect("settings");
    assert_eq!(after.output_root, saved_settings.output_root);
    assert_eq!(after.global_concurrency, 4);
    for run in &started.runs {
        let final_run = wait_for_terminal(manager, &run.run_id).await;
        assert_eq!(final_run.state, RunState::Completed);
    }
    assert_eq!(dir_entry_count(&fixture.output_root), 0);

    // The saved root itself remains valid, including canonical-equivalent spelling.
    fs::create_dir_all(&fixture.output_root).expect("create saved root");
    let equivalent = format!("{}.", fixture.output_root.display());
    let saved_root_batch = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![site_a.site_id.clone()],
            global_concurrency: None,
            output_root: Some(equivalent),
        })
        .await
        .expect("saved root accepted");
    let final_run = wait_for_terminal(manager, &saved_root_batch.runs[0].run_id).await;
    assert_eq!(final_run.state, RunState::Completed);
    assert!(PathBuf::from(&final_run.output_dir).starts_with(&fixture.output_root));
    assert_eq!(
        manager
            .db()
            .get_app_settings()
            .await
            .expect("settings")
            .output_root,
        saved_settings.output_root
    );

    // A retained-equivalent spelling containing `..` is canonicalized before
    // storage, so the run summary does not retain the raw non-canonical path.
    let nested = retained_root.join("nested");
    fs::create_dir_all(&nested).expect("nested retained dir");
    let equivalent_spelling = retained_root.join("nested").join("..");
    let retained_equivalent = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![site_b.site_id.clone()],
            global_concurrency: None,
            output_root: Some(equivalent_spelling.to_string_lossy().into_owned()),
        })
        .await
        .expect("retained-equivalent output root accepted");
    let run = &retained_equivalent.runs[0];
    let output_dir = PathBuf::from(&run.output_dir);
    assert!(
        output_dir.starts_with(&canonical_retained),
        "canonical retained root expected: {}",
        output_dir.display()
    );
    assert!(
        !run.output_dir.contains(".."),
        "stored output_dir must be canonical: {}",
        run.output_dir
    );
    let final_run = wait_for_terminal(manager, &run.run_id).await;
    assert_eq!(final_run.state, RunState::Completed);
    assert_eq!(
        manager
            .db()
            .get_app_settings()
            .await
            .expect("settings")
            .output_root,
        saved_settings.output_root
    );
}

#[tokio::test]
async fn immediate_restart_after_terminal_overlay_does_not_report_domain_in_use() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.terminalrace.test";
    override_hosts(&server, &[host]);
    server.set_page(host, "/", "<html>terminal race</html>");
    let temp = TempDir::new("batch-terminal-race");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(http_site("Terminal Race", host, port, "/"))
        .await
        .expect("save site");
    for iteration in 0..40 {
        let started = manager
            .start_batch(StartBatchRequest {
                site_ids: vec![site.site_id.clone()],
                global_concurrency: None,
                output_root: None,
            })
            .await
            .unwrap_or_else(|error| {
                panic!("iteration {iteration}: immediate restart rejected: {error:?}")
            });
        assert_eq!(started.runs.len(), 1);
        let final_run = wait_for_terminal(manager, &started.runs[0].run_id).await;
        assert_eq!(
            final_run.state,
            RunState::Completed,
            "iteration {iteration} run must complete"
        );
    }
}

#[tokio::test]
async fn domain_conflict_rules_stay_strict_across_terminal_untracked_and_duplicate_states() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let terminal_hosts = [
        "one.completedterminal.test",
        "one.errorterminal.test",
        "one.cancelledterminal.test",
        "one.failedterminal.test",
    ];
    let active_host = "one.activeconflict.test";
    let sibling_host = "two.activeconflict.test";
    let duplicate_hosts = ["one.dupbatch.test", "two.dupbatch.test"];
    let all_hosts = [
        terminal_hosts[0],
        terminal_hosts[1],
        terminal_hosts[2],
        terminal_hosts[3],
        active_host,
        sibling_host,
        duplicate_hosts[0],
        duplicate_hosts[1],
    ];
    override_hosts(&server, &all_hosts);
    for host in &all_hosts {
        server.set_page(host, "/", "<html>ok</html>");
    }
    server.set_page_with_delay(
        active_host,
        "/",
        "<html>slow active</html>",
        Duration::from_millis(600),
    );
    let temp = TempDir::new("batch-conflict-rules");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;

    // Completed, completed-with-errors, cancelled, and failed persisted rows
    // for each domain are terminal and must not block a new batch.
    let terminal_states = [
        RunState::Completed,
        RunState::CompletedWithErrors,
        RunState::Cancelled,
        RunState::Failed,
    ];
    let mut terminal_sites = Vec::new();
    let mut terminal_records = Vec::new();
    let mut terminal_run_ids = Vec::new();
    let terminal_batch_id = Uuid::now_v7().to_string();
    for (index, host) in terminal_hosts.iter().enumerate() {
        let site = manager
            .db()
            .save_site(http_site(&format!("Terminal {index}"), host, port, "/"))
            .await
            .expect("save terminal site");
        let run_id = Uuid::now_v7().to_string();
        let dir = temp.join(&format!("seed-terminal-{index}"));
        terminal_records.push(seeded_record(
            &run_id,
            &terminal_batch_id,
            &site.site_id,
            host,
            &dir,
            "2026-12-17T00:00:00.000Z",
        ));
        terminal_run_ids.push(run_id);
        terminal_sites.push(site);
    }
    manager
        .db()
        .insert_batch(NewBatchRecord {
            batch_id: terminal_batch_id,
            created_at: "2026-12-17T00:00:00.000Z".to_owned(),
            global_concurrency: 8,
            update_global_concurrency: None,
            runs: terminal_records,
        })
        .await
        .expect("insert terminal rows");
    for (index, state) in terminal_states.iter().enumerate() {
        manager
            .db()
            .sync_run_snapshot(
                &terminal_run_ids[index],
                RunSnapshot {
                    state: *state,
                    pause_reason: None,
                    error_summary: None,
                    progress: RunProgress::default(),
                    pending_verification: None,
                },
                "2026-12-17T00:00:01.000Z",
            )
            .await
            .expect("seed terminal state");
    }
    let started = manager
        .start_batch(StartBatchRequest {
            site_ids: terminal_sites
                .iter()
                .map(|site| site.site_id.clone())
                .collect(),
            global_concurrency: None,
            output_root: None,
        })
        .await
        .expect("terminal states for every domain must not block launch");
    assert_eq!(started.runs.len(), terminal_states.len());
    for run in &started.runs {
        let final_run = wait_for_terminal(manager, &run.run_id).await;
        assert_eq!(final_run.state, RunState::Completed);
    }

    // Non-terminal rows with no active handle (untracked queued/running/
    // awaiting/paused/interrupted) remain strictly blocking.
    let untracked_states = [
        ("one.queueduntracked.test", RunState::Queued, None),
        ("one.runninguntracked.test", RunState::Running, None),
        (
            "one.awaitinguntracked.test",
            RunState::AwaitingVerification,
            None,
        ),
        (
            "one.pauseduntracked.test",
            RunState::Paused,
            Some(PauseReason::User),
        ),
        ("one.interrupteduntracked.test", RunState::Interrupted, None),
    ];
    for (index, (host, state, reason)) in untracked_states.iter().enumerate() {
        let site = manager
            .db()
            .save_site(http_site(&format!("Untracked {index}"), host, port, "/"))
            .await
            .expect("save untracked site");
        let batch_id = Uuid::now_v7().to_string();
        let run_id = Uuid::now_v7().to_string();
        let dir = temp.join(&format!("seed-untracked-{index}"));
        manager
            .db()
            .insert_run_with_batch(seeded_record(
                &run_id,
                &batch_id,
                &site.site_id,
                host,
                &dir,
                "2026-12-17T00:00:00.000Z",
            ))
            .await
            .expect("insert untracked row");
        manager
            .db()
            .sync_run_snapshot(
                &run_id,
                RunSnapshot {
                    state: *state,
                    pause_reason: *reason,
                    error_summary: None,
                    progress: RunProgress::default(),
                    pending_verification: None,
                },
                "2026-12-17T00:00:01.000Z",
            )
            .await
            .expect("seed untracked non-terminal state");
        let batches_before = query_count(&fixture.db_path, "batches");
        let runs_before = query_count(&fixture.db_path, "runs");
        let error = manager
            .start_run(StartRunRequest {
                site_id: site.site_id.clone(),
                ..StartRunRequest::default()
            })
            .await
            .expect_err("untracked non-terminal state must block launch");
        assert_eq!(error.code, "domain_in_use", "state {state:?}: {error:?}");
        assert_eq!(error.field.as_deref(), Some("site_id"));
        assert_eq!(query_count(&fixture.db_path, "batches"), batches_before);
        assert_eq!(query_count(&fixture.db_path, "runs"), runs_before);
    }

    // Duplicate registrable domains inside one batch remain rejected.
    let duplicate_a = manager
        .db()
        .save_site(http_site("Dup A", duplicate_hosts[0], port, "/"))
        .await
        .expect("save duplicate site A");
    let duplicate_b = manager
        .db()
        .save_site(http_site("Dup B", duplicate_hosts[1], port, "/"))
        .await
        .expect("save duplicate site B");
    let batches_before = query_count(&fixture.db_path, "batches");
    let runs_before = query_count(&fixture.db_path, "runs");
    let duplicate = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![duplicate_a.site_id.clone(), duplicate_b.site_id.clone()],
            global_concurrency: None,
            output_root: None,
        })
        .await
        .expect_err("duplicate registrable domain in same batch rejected");
    assert_eq!(duplicate.code, "domain_in_use");
    assert_eq!(duplicate.field.as_deref(), Some("site_ids"));
    assert_eq!(query_count(&fixture.db_path, "batches"), batches_before);
    assert_eq!(query_count(&fixture.db_path, "runs"), runs_before);

    // Concurrent start_run/start_batch calls while a domain is active both
    // reject; once that run reaches terminal, the same domain is allowed.
    let active_site = manager
        .db()
        .save_site(http_site("Active Conflict", active_host, port, "/"))
        .await
        .expect("save active site");
    let sibling_site = manager
        .db()
        .save_site(http_site("Sibling Conflict", sibling_host, port, "/"))
        .await
        .expect("save sibling site");
    let active_started = manager
        .start_run(StartRunRequest {
            site_id: active_site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start active run");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while server.requests_for_host(active_host).is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "active run request not observed"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (concurrent_run, concurrent_batch) = tokio::join!(
        manager.start_run(StartRunRequest {
            site_id: sibling_site.site_id.clone(),
            ..StartRunRequest::default()
        }),
        manager.start_batch(StartBatchRequest {
            site_ids: vec![sibling_site.site_id.clone()],
            global_concurrency: None,
            output_root: None,
        }),
    );
    let run_error = concurrent_run.expect_err("concurrent start_run rejected");
    assert_eq!(run_error.code, "domain_in_use");
    assert_eq!(run_error.field.as_deref(), Some("site_id"));
    let batch_error = concurrent_batch.expect_err("concurrent start_batch rejected");
    assert_eq!(batch_error.code, "domain_in_use");
    assert_eq!(batch_error.field.as_deref(), Some("site_ids"));
    let active_final = wait_for_terminal(manager, &active_started.run.run_id).await;
    assert_eq!(active_final.state, RunState::Completed);
    let sibling_started = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![sibling_site.site_id.clone()],
            global_concurrency: None,
            output_root: None,
        })
        .await
        .expect("same domain allowed after active run reaches terminal");
    let sibling_final = wait_for_terminal(manager, &sibling_started.runs[0].run_id).await;
    assert_eq!(sibling_final.state, RunState::Completed);
}

#[tokio::test]
async fn batch_launch_rolls_back_rows_directories_gate_and_setting_on_supervisor_failure() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host_ok = "ok.rollbackok.test";
    let host_bad = "bad.rollbackbad.test";
    override_hosts(&server, &[host_ok, host_bad]);
    server.set_page(host_ok, "/", "<html>ok</html>");
    server.set_page(host_bad, "/", "<html>bad</html>");
    register_test_browser_unavailable("rollbackbad.test");
    let temp = TempDir::new("batch-rollback");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let ok_site = manager
        .db()
        .save_site(http_site("Rollback OK", host_ok, port, "/"))
        .await
        .expect("save ok site");
    let mut bad_input = http_site("Rollback Bad", host_bad, port, "/");
    bad_input.js_mode = JsMode::Always;
    let bad_site = manager
        .db()
        .save_site(bad_input)
        .await
        .expect("save bad site");

    let error = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![ok_site.site_id.clone(), bad_site.site_id.clone()],
            global_concurrency: Some(2),
            output_root: None,
        })
        .await
        .expect_err("browser-unavailable supervisor must fail launch");
    assert_eq!(error.code, "browser_unavailable");
    clear_test_browser_gateways();
    assert_eq!(query_count(&fixture.db_path, "batches"), 0);
    assert_eq!(query_count(&fixture.db_path, "runs"), 0);
    assert_eq!(dir_entry_count(&fixture.output_root), 0);
    assert_eq!(
        manager
            .db()
            .get_app_settings()
            .await
            .expect("settings")
            .global_concurrency,
        8
    );
    let gate = manager.gate();
    let mut permits = Vec::new();
    for _ in 0..8 {
        permits.push(gate.acquire().await);
    }
    let ninth = tokio::time::timeout(Duration::from_millis(60), gate.acquire()).await;
    assert!(
        ninth.is_err(),
        "gate limit must be restored to 8 after rollback"
    );
    drop(permits);
}

#[tokio::test]
async fn get_batch_counts_every_state_including_completed_with_errors() {
    let temp = TempDir::new("batch-states");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let batch_id = Uuid::now_v7().to_string();
    let site_id = Uuid::now_v7().to_string();
    let states = [
        RunState::Queued,
        RunState::Running,
        RunState::AwaitingVerification,
        RunState::Paused,
        RunState::Interrupted,
        RunState::Cancelled,
        RunState::Completed,
        RunState::CompletedWithErrors,
        RunState::Failed,
    ];
    let mut records = Vec::new();
    let mut run_ids = Vec::new();
    let created_at = "2026-12-17T00:00:00.000Z".to_owned();
    for (index, _) in states.iter().enumerate() {
        let run_id = Uuid::now_v7().to_string();
        let dir = temp.join(&format!("seed-dir-{index}"));
        records.push(seeded_record(
            &run_id,
            &batch_id,
            &site_id,
            "seeded.batchstates.test",
            &dir,
            &created_at,
        ));
        run_ids.push(run_id);
    }
    manager
        .db()
        .insert_batch(NewBatchRecord {
            batch_id: batch_id.clone(),
            created_at: created_at.clone(),
            global_concurrency: 6,
            update_global_concurrency: None,
            runs: records,
        })
        .await
        .expect("insert seeded batch");
    for (index, state) in states.iter().enumerate() {
        let pending = (*state == RunState::AwaitingVerification).then(|| PendingVerification {
            host: "seeded.batchstates.test".to_owned(),
            origin: "https://seeded.batchstates.test".to_owned(),
            attempt: 1,
            reason: VerificationReason::Challenge,
        });
        let snapshot = RunSnapshot {
            state: *state,
            pause_reason: (*state == RunState::Paused).then_some(PauseReason::User),
            error_summary: (*state == RunState::Failed).then(|| "seed failure".to_owned()),
            progress: RunProgress {
                queued: 1,
                done: index as u64,
                active_hosts: 1,
                ..RunProgress::default()
            },
            pending_verification: pending,
        };
        manager
            .db()
            .sync_run_snapshot(&run_ids[index], snapshot, "2026-12-17T00:00:02.000Z")
            .await
            .expect("seed run state");
    }
    let batch = manager.get_batch(&batch_id).await.expect("get_batch");
    assert_eq!(batch.total_runs, 9);
    assert_eq!(batch.queued_runs, 1);
    assert_eq!(batch.active_runs, 4);
    assert_eq!(batch.completed_runs, 2);
    assert_eq!(batch.failed_runs, 2);
    assert_eq!(batch.global_concurrency, 6);
    assert_eq!(batch.runs.len(), 9);
    let counted: HashMap<RunState, &RunSummary> =
        batch.runs.iter().map(|run| (run.state, run)).collect();
    assert!(counted.contains_key(&RunState::CompletedWithErrors));
    assert_eq!(
        counted[&RunState::CompletedWithErrors].progress.done,
        7,
        "member summaries include progress counts"
    );
    assert_eq!(
        counted[&RunState::AwaitingVerification]
            .pending_verification
            .as_ref()
            .expect("pending verification")
            .attempt,
        1
    );
    assert_eq!(
        counted[&RunState::Paused].pause_reason,
        Some(PauseReason::User)
    );
    assert_eq!(
        counted[&RunState::Failed].error_summary.as_deref(),
        Some("seed failure")
    );
    let connected: Connection = Connection::open(&fixture.db_path).expect("open app db");
    let batch_created: String = connected
        .query_row(
            "SELECT created_at FROM batches WHERE batch_id = ?1",
            [&batch_id],
            |row| row.get(0),
        )
        .expect("batch created_at");
    assert_eq!(batch.created_at, batch_created);
}

#[tokio::test]
async fn batch_progress_events_are_exact_and_agree_with_get_batch() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host_ok = "ok.progresseventone.test";
    let host_bad = "bad.progresseventtwo.test";
    override_hosts(&server, &[host_ok, host_bad]);
    server.set_page(host_ok, "/", "<html>ok</html>");
    server.set_status_page(host_bad, "/", 500, "<html>server error</html>");
    let temp = TempDir::new("batch-events");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let ok_site = manager
        .db()
        .save_site(http_site("Progress OK", host_ok, port, "/"))
        .await
        .expect("save ok site");
    let bad_site = manager
        .db()
        .save_site(http_site("Progress Bad", host_bad, port, "/"))
        .await
        .expect("save bad site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![ok_site.site_id.clone(), bad_site.site_id.clone()],
            global_concurrency: None,
            output_root: None,
        })
        .await
        .expect("start batch");
    let mut finals = Vec::new();
    for run in &started.runs {
        finals.push(wait_for_terminal(manager, &run.run_id).await);
    }
    assert_eq!(finals[0].state, RunState::Completed);
    assert!(
        matches!(
            finals[1].state,
            RunState::CompletedWithErrors | RunState::Failed
        ),
        "unexpected failure state: {:?}",
        finals[1].state
    );
    let events = collect_until(
        &capture,
        |events| {
            events.iter().any(|event| {
                event["type"] == "batch_progress"
                    && event["batch_id"] == started.batch_id
                    && event["total_runs"] == 2
                    && event["active_runs"] == 0
                    && event["queued_runs"] == 0
                    && event["completed_runs"].as_u64().unwrap_or(0)
                        + event["failed_runs"].as_u64().unwrap_or(0)
                        == 2
            })
        },
        "final batch_progress",
    )
    .await;
    let batch = manager
        .get_batch(&started.batch_id)
        .await
        .expect("get_batch");
    assert_eq!(batch.total_runs, 2);
    assert_eq!(batch.active_runs, 0);
    assert_eq!(batch.queued_runs, 0);
    let expected_completed = batch
        .runs
        .iter()
        .filter(|run| {
            matches!(
                run.state,
                RunState::Completed | RunState::CompletedWithErrors
            )
        })
        .count() as u64;
    assert_eq!(batch.completed_runs, expected_completed);
    let progress_events: Vec<&serde_json::Value> = events
        .iter()
        .filter(|event| event["type"] == "batch_progress" && event["batch_id"] == started.batch_id)
        .collect();
    assert!(!progress_events.is_empty());
    for event in &progress_events {
        assert_eq!(
            key_set(event),
            strs(&[
                "type",
                "batch_id",
                "total_runs",
                "active_runs",
                "queued_runs",
                "completed_runs",
                "failed_runs",
            ])
        );
        assert_eq!(event["total_runs"], 2);
    }
    let last = progress_events.last().expect("last batch_progress");
    assert_eq!(last["active_runs"], batch.active_runs);
    assert_eq!(last["queued_runs"], batch.queued_runs);
    assert_eq!(last["completed_runs"], batch.completed_runs);
    assert_eq!(last["failed_runs"], batch.failed_runs);
    assert_eq!(last["total_runs"], batch.total_runs);
    assert!(
        events.iter().any(|event| {
            event["type"] == "run_finished" && event["run_id"] == started.runs[0].run_id
        }),
        "run events remain on the same channel"
    );
    let _ = serde_json::to_value(AppEvent::BatchProgress {
        batch_id: started.batch_id.clone(),
        total_runs: 2,
        active_runs: 0,
        queued_runs: 0,
        completed_runs: 1,
        failed_runs: 1,
    })
    .expect("AppEvent serializes");
}

#[tokio::test]
async fn list_runs_filters_every_state_by_host_and_paginates_newest_first() {
    let temp = TempDir::new("list-runs");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let batch_id = Uuid::now_v7().to_string();
    let site_id = Uuid::now_v7().to_string();
    let states = [
        RunState::Queued,
        RunState::Running,
        RunState::AwaitingVerification,
        RunState::Paused,
        RunState::Interrupted,
        RunState::Cancelled,
        RunState::Completed,
        RunState::CompletedWithErrors,
        RunState::Failed,
    ];
    let hosts = [
        "historyone.test",
        "historytwo.test",
        "historyone.test",
        "historytwo.test",
        "historyone.test",
        "historytwo.test",
        "historyone.test",
        "historytwo.test",
        "historyone.test",
    ];
    let mut records = Vec::new();
    let mut run_ids = Vec::new();
    for (index, _) in states.iter().enumerate() {
        let run_id = Uuid::now_v7().to_string();
        let created_at = format!("2026-12-17T00:00:0{index}.000Z");
        let dir = temp.join(&format!("history-dir-{index}"));
        records.push(seeded_record(
            &run_id,
            &batch_id,
            &site_id,
            hosts[index],
            &dir,
            &created_at,
        ));
        run_ids.push(run_id);
    }
    manager
        .db()
        .insert_batch(NewBatchRecord {
            batch_id: batch_id.clone(),
            created_at: "2026-12-17T00:00:00.000Z".to_owned(),
            global_concurrency: 8,
            update_global_concurrency: None,
            runs: records,
        })
        .await
        .expect("insert history batch");
    for (index, state) in states.iter().enumerate() {
        let snapshot = RunSnapshot {
            state: *state,
            pause_reason: (*state == RunState::Paused).then_some(PauseReason::User),
            error_summary: (*state == RunState::Failed).then(|| "history failure".to_owned()),
            progress: RunProgress {
                queued: 2,
                in_flight: 1,
                done: 3 + index as u64,
                failed: 1,
                skipped: 0,
                excluded: 0,
                pages_per_second: Some(1.5),
                active_hosts: 1,
                in_flight_requests: 0,
                downloaded_bytes: 0,
                uploaded_bytes: 0,
            },
            pending_verification: None,
        };
        manager
            .db()
            .sync_run_snapshot(&run_ids[index], snapshot, "2026-12-17T00:01:00.000Z")
            .await
            .expect("seed history state");
    }

    let all = manager
        .list_runs(None, None, None, Some(200))
        .await
        .expect("list all runs");
    assert_eq!(
        key_set(&serde_json::to_value(&all).expect("RunPage JSON")),
        strs(&["items", "next_cursor"])
    );
    assert_eq!(all.items.len(), 9);
    assert_eq!(all.next_cursor, None);
    let mut previous_created: Option<String> = None;
    for item in &all.items {
        assert!(PathBuf::from(&item.output_dir).starts_with(temp.path()));
        if let Some(previous) = &previous_created {
            assert!(
                previous >= &item.created_at,
                "newest-first ordering violated: {previous} then {}",
                item.created_at
            );
        }
        previous_created = Some(item.created_at.clone());
    }
    let completed = all
        .items
        .iter()
        .find(|item| item.state == RunState::CompletedWithErrors)
        .expect("completed_with_errors listed");
    assert_eq!(
        completed.output_dir,
        temp.join("history-dir-7").to_string_lossy()
    );
    assert_eq!(completed.progress.done, 10);
    assert_eq!(completed.progress.failed, 1);
    assert_eq!(completed.progress.pages_per_second, Some(1.5));

    for state in states {
        let page = manager
            .list_runs(Some(state.as_str()), None, None, Some(200))
            .await
            .expect("state-filtered runs");
        assert_eq!(page.items.len(), 1, "state filter {}", state.as_str());
        assert_eq!(page.items[0].state, state);
    }
    let by_host = manager
        .list_runs(None, Some("HISTORYONE.TEST."), None, Some(200))
        .await
        .expect("host-filtered runs");
    assert_eq!(by_host.items.len(), 5);
    assert!(
        by_host
            .items
            .iter()
            .all(|run| run.registrable_domain == "historyone.test")
    );
    let by_subdomain_input = manager
        .list_runs(None, Some("www.historyone.test"), None, Some(200))
        .await
        .expect("subdomain host filter maps to registrable domain");
    assert_eq!(by_subdomain_input.items.len(), 5);
    let host_and_state = manager
        .list_runs(
            Some("completed_with_errors"),
            Some("historytwo.test"),
            None,
            None,
        )
        .await
        .expect("state+host filter");
    assert_eq!(host_and_state.items.len(), 1);
    assert_eq!(host_and_state.items[0].state, RunState::CompletedWithErrors);

    // Pagination walks every row exactly once with an opaque cursor.
    let mut collected = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let page: RunPage = manager
            .list_runs(None, None, cursor.as_deref(), Some(2))
            .await
            .expect("paged runs");
        pages += 1;
        assert!(page.items.len() <= 2);
        collected.extend(page.items);
        match page.next_cursor {
            Some(next) => {
                assert_ne!(Some(next.clone()), cursor, "cursor must advance");
                cursor = Some(next);
            }
            None => break,
        }
    }
    assert_eq!(pages, 5);
    assert_eq!(
        collected.iter().map(|run| &run.run_id).collect::<Vec<_>>(),
        all.items.iter().map(|run| &run.run_id).collect::<Vec<_>>()
    );

    let default_page = manager
        .list_runs(None, None, None, None)
        .await
        .expect("default page");
    assert_eq!(default_page.items.len(), 9);
    for (result, field) in [
        (
            manager.list_runs(Some("bogus"), None, None, None).await,
            "state",
        ),
        (
            manager.list_runs(None, Some("   "), None, None).await,
            "host",
        ),
        (
            manager
                .list_runs(None, None, Some("not-a-cursor"), None)
                .await,
            "cursor",
        ),
        (manager.list_runs(None, None, None, Some(0)).await, "limit"),
        (
            manager.list_runs(None, None, None, Some(201)).await,
            "limit",
        ),
    ] {
        let error = result.expect_err("invalid list_runs argument");
        assert_eq!(error.code, "validation_error");
        assert_eq!(error.field.as_deref(), Some(field));
    }
}

#[tokio::test]
async fn two_active_batches_share_gate_when_lowered_and_raised() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let hosts = ["one.gateone.test", "one.gatetwo.test", "one.gatethree.test"];
    for host in hosts {
        override_hosts(&server, &[host]);
        let links: String = (0..12)
            .map(|index| format!("<a href=\"/p{index}\">p{index}</a>"))
            .collect();
        server.set_page(host, "/", &format!("<html>{links}</html>"));
        for index in 0..12 {
            server.set_page_with_delay(
                host,
                &format!("/p{index}"),
                "<html>page</html>",
                Duration::from_millis(120),
            );
        }
    }
    let temp = TempDir::new("batch-gate");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let mut sites = Vec::new();
    for (index, host) in hosts.iter().enumerate() {
        let mut input = http_site(&format!("Gate {index}"), host, port, "/");
        input.per_site_concurrency = 2;
        sites.push(manager.db().save_site(input).await.expect("save site"));
    }

    let first = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![sites[0].site_id.clone()],
            global_concurrency: Some(8),
            output_root: None,
        })
        .await
        .expect("start first batch");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while server.requests_for_host(hosts[0]).is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "first batch idle");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Starting a second batch with global_concurrency=2 lowers the shared gate.
    let second = manager
        .start_batch(StartBatchRequest {
            site_ids: vec![sites[1].site_id.clone()],
            global_concurrency: Some(2),
            output_root: None,
        })
        .await
        .expect("start second batch while lowering cap");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while server.requests_for_host(hosts[1]).is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "second batch idle");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Let requests that were already in flight when the cap was lowered finish.
    tokio::time::sleep(Duration::from_millis(180)).await;
    server.reset_concurrency_peaks();
    let saw_lowered_activity = tokio::time::timeout(Duration::from_millis(350), async {
        loop {
            if server.max_concurrent_requests() > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok();
    assert!(
        saw_lowered_activity,
        "lowered gate should still make progress"
    );
    assert!(
        server.max_concurrent_requests() <= 2,
        "lowered alive batches must never exceed cap 2; saw {}",
        server.max_concurrent_requests()
    );
    assert!(server.max_concurrent_for_host(hosts[0]) <= 2);
    assert!(server.max_concurrent_for_host(hosts[1]) <= 2);

    // Raising the shared gate via a new run admits waiting work immediately.
    let raised = manager
        .start_run(StartRunRequest {
            site_id: sites[2].site_id.clone(),
            per_site_concurrency: Some(2),
            global_concurrency: Some(4),
            output_root: None,
        })
        .await
        .expect("raise cap with a new run");
    assert_eq!(
        manager
            .db()
            .get_app_settings()
            .await
            .expect("settings")
            .global_concurrency,
        4
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while server.max_concurrent_requests() < 3 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "raised gate should admit more than 2 concurrent requests; saw {}",
            server.max_concurrent_requests()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        server.max_concurrent_requests() <= 4,
        "raised cap must not be exceeded; saw {}",
        server.max_concurrent_requests()
    );
    for host in &hosts {
        assert!(
            server.max_concurrent_for_host(host) <= 2,
            "per-site concurrency cap exceeded for {host}"
        );
    }

    for run in first
        .runs
        .iter()
        .chain(second.runs.iter())
        .map(|run| run.run_id.clone())
        .chain(std::iter::once(raised.run.run_id.clone()))
    {
        let final_run = wait_for_terminal(manager, &run).await;
        assert_eq!(final_run.state, RunState::Completed);
    }
    assert!(server.max_concurrent_requests() <= 4);
}

#[tokio::test]
async fn pause_and_resume_lifecycle_and_reload_safety() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.pauseresume.test";
    override_hosts(&server, &[host]);
    server.set_page(
        host,
        "/",
        "<html><a href=\"/one\">1</a><a href=\"/two\">2</a></html>",
    );
    server.set_page_with_delay(host, "/one", "<html>one</html>", Duration::from_millis(600));
    server.set_page_with_delay(host, "/two", "<html>two</html>", Duration::from_millis(600));
    let temp = TempDir::new("pause-resume");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(http_site("Pause Site", host, port, "/"))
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while server.requests_for_host(host).is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no request arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let paused = manager.pause_run(&run_id).await.expect("pause active run");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    let requests_at_pause = server.requests_for_host(host).len();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        server.requests_for_host(host).len(),
        requests_at_pause,
        "paused run must stop issuing requests"
    );
    let resumed = manager.resume_run(&run_id).await.expect("resume run");
    assert!(matches!(
        resumed.state,
        RunState::Running | RunState::Queued
    ));
    let finished = wait_for_terminal(manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    assert_eq!(finished.progress.done, 3);
    assert_eq!(finished.progress.failed, 0);
    assert_eq!(
        manager
            .resume_run(&run_id)
            .await
            .expect_err("terminal completed run cannot resume")
            .code,
        "invalid_state_transition"
    );

    // A paused run survives reconstruction unchanged.
    let second_temp = TempDir::new("pause-reload");
    let second_fixture = setup_manager(&second_temp).await;
    let second = &second_fixture.manager;
    let second_server = TestServer::start().await;
    let second_port = second_server.addr().port();
    let second_host = "one.pausereload.test";
    override_hosts(&second_server, &[second_host]);
    second_server.set_page(second_host, "/", "<html><a href=\"/slow\">slow</a></html>");
    second_server.set_page_with_delay(
        second_host,
        "/slow",
        "<html>slow</html>",
        Duration::from_millis(900),
    );
    let second_site = second
        .db()
        .save_site(http_site("Pause Reload", second_host, second_port, "/"))
        .await
        .expect("save second site");
    let second_started = second
        .start_run(StartRunRequest {
            site_id: second_site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start second run");
    let second_run_id = second_started.run.run_id.clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while second_server.requests_for_host(second_host).is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no request arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let paused = second
        .pause_run(&second_run_id)
        .await
        .expect("pause second run");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    let db = AppDb::open(&second_fixture.db_path).expect("reopen app db");
    let reloaded = RunManager::bootstrap_with_local_data(
        db,
        Arc::new(RecordingOpener::default()) as Arc<dyn FolderOpener>,
        second_fixture.local_data_root.clone(),
    )
    .expect("reload manager");
    let after_reload = reloaded
        .get_run(&second_run_id)
        .await
        .expect("paused run after reload");
    assert_eq!(after_reload.state, RunState::Paused);
    assert_eq!(after_reload.pause_reason, Some(PauseReason::User));
    assert_eq!(after_reload.progress, paused.progress);
    let resumed = reloaded
        .resume_run(&second_run_id)
        .await
        .expect("resume after reload");
    assert!(matches!(
        resumed.state,
        RunState::Running | RunState::Queued
    ));
    let finished = wait_for_terminal(&reloaded, &second_run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    assert_eq!(finished.progress.done, 2);
}

#[tokio::test]
async fn cancel_run_finalizes_cancelled_outputs_and_rejects_resume_for_all_terminal_states() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.cancelrun.test";
    override_hosts(&server, &[host]);
    server.set_page_with_delay(
        host,
        "/",
        "<html>slow cancel</html>",
        Duration::from_millis(800),
    );
    let temp = TempDir::new("cancel-run");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(http_site("Cancel Site", host, port, "/"))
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while server.requests_for_host(host).is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no request arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let cancelled = manager.cancel_run(&run_id).await.expect("cancel run");
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert!(cancelled.finished_at.is_some());
    assert_eq!(cancelled.pause_reason, None);
    let output_dir = PathBuf::from(&cancelled.output_dir);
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
            "cancelled run must finalize {relative}"
        );
    }
    let resume_error = manager
        .resume_run(&run_id)
        .await
        .expect_err("cancelled run cannot resume");
    assert_eq!(resume_error.code, "invalid_state_transition");
    assert_eq!(resume_error.field.as_deref(), Some("run_id"));
    let recancel = manager
        .cancel_run(&run_id)
        .await
        .expect_err("cancelled run cannot cancel again");
    assert_eq!(recancel.code, "invalid_state_transition");

    // Resume rejects every terminal state in RunManager before touching crawler APIs.
    let batch_id = Uuid::now_v7().to_string();
    let site_id = Uuid::now_v7().to_string();
    let terminal_states = [
        RunState::Cancelled,
        RunState::Completed,
        RunState::CompletedWithErrors,
        RunState::Failed,
    ];
    let mut records = Vec::new();
    let mut terminal_ids = Vec::new();
    for (index, _) in terminal_states.iter().enumerate() {
        let id = Uuid::now_v7().to_string();
        let dir = temp.join(&format!("terminal-{index}"));
        fs::create_dir_all(&dir).expect("terminal dir");
        records.push(seeded_record(
            &id,
            &batch_id,
            &site_id,
            "terminal.cancelstates.test",
            &dir,
            "2026-12-17T00:00:00.000Z",
        ));
        terminal_ids.push(id);
    }
    manager
        .db()
        .insert_batch(NewBatchRecord {
            batch_id: batch_id.clone(),
            created_at: "2026-12-17T00:00:00.000Z".to_owned(),
            global_concurrency: 8,
            update_global_concurrency: None,
            runs: records,
        })
        .await
        .expect("insert terminal batch");
    for (index, state) in terminal_states.iter().enumerate() {
        let snapshot = RunSnapshot {
            state: *state,
            pause_reason: None,
            error_summary: None,
            progress: RunProgress::default(),
            pending_verification: None,
        };
        manager
            .db()
            .sync_run_snapshot(&terminal_ids[index], snapshot, "2026-12-17T00:00:02.000Z")
            .await
            .expect("seed terminal");
        let error = manager
            .resume_run(&terminal_ids[index])
            .await
            .expect_err("terminal state cannot resume");
        assert_eq!(error.code, "invalid_state_transition");
        assert_eq!(error.field.as_deref(), Some("run_id"));
    }
    let _ = manager.get_session_status(&site.site_id).await;
}

#[tokio::test]
async fn clean_shutdown_pauses_active_runs_with_app_close_without_auto_resume() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.shutdownhook.test";
    override_hosts(&server, &[host]);
    server.set_page_with_delay(
        host,
        "/",
        "<html>slow shutdown</html>",
        Duration::from_millis(1500),
    );
    let temp = TempDir::new("shutdown-hook");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let site = manager
        .db()
        .save_site(http_site("Shutdown Site", host, port, "/"))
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while server.requests_for_host(host).is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no request arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let shutdown_started = tokio::time::Instant::now();
    manager
        .shutdown()
        .await
        .expect("clean shutdown pause succeeds");
    assert!(
        shutdown_started.elapsed()
            < multicrawler_client_lib::manager::lifecycle::SHUTDOWN_GRACE + Duration::from_secs(2),
        "shutdown must be bounded"
    );
    let paused = manager
        .get_run(&run_id)
        .await
        .expect("paused after shutdown");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::AppClose));
    let events = collect_until(
        &capture,
        |events| {
            events.iter().any(|event| {
                event["type"] == "run_state_changed"
                    && event["run_id"] == run_id
                    && event["state"] == "paused"
                    && event["pause_reason"] == "app_close"
            })
        },
        "app_close run_state_changed event",
    )
    .await;
    assert!(
        events
            .iter()
            .all(|event| !(event["type"] == "run_state_changed"
                && event["run_id"] == run_id
                && event["state"] == "paused"
                && event["pause_reason"] == "user")),
        "shutdown must not emit a user pause reason: {events:?}"
    );
    let run_dir = PathBuf::from(&paused.output_dir);
    let crawler_snapshot = RunReader::open(&run_dir)
        .expect("open crawler run reader")
        .snapshot()
        .expect("crawler run snapshot");
    assert_eq!(crawler_snapshot.state, RunState::Paused);
    assert_eq!(crawler_snapshot.pause_reason, Some(PauseReason::AppClose));
    assert_eq!(crawler_snapshot.pending_verification, None);
    let manifest: RunManifest =
        serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read run manifest"))
            .expect("parse run manifest");
    assert_eq!(manifest.state, RunState::Paused);
    assert_eq!(manifest.pause_reason, Some(PauseReason::AppClose));
    let requests_at_shutdown = server.requests_for_host(host).len();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        server.requests_for_host(host).len(),
        requests_at_shutdown,
        "shutdown pauses active runs"
    );
    let db = AppDb::open(&fixture.db_path).expect("reopen app db");
    let reloaded = RunManager::bootstrap_with_local_data(
        db,
        Arc::new(RecordingOpener::default()) as Arc<dyn FolderOpener>,
        fixture.local_data_root.clone(),
    )
    .expect("reload manager");
    let after_restart = reloaded.get_run(&run_id).await.expect("after restart");
    assert_eq!(after_restart.state, RunState::Paused);
    assert_eq!(after_restart.pause_reason, Some(PauseReason::AppClose));
    let requests_after_restart = server.requests_for_host(host).len();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        server.requests_for_host(host).len(),
        requests_after_restart,
        "nothing resumes automatically on startup"
    );
}

async fn seed_fresh_store_run(
    fixture: &ManagerFixture,
    name: &str,
    host: &str,
    port: u16,
    created_at: &str,
) -> (String, String, PathBuf) {
    let manager = &fixture.manager;
    let mut input = http_site(name, host, port, "/");
    input.js_mode = JsMode::Never;
    let site = manager.db().save_site(input).await.expect("save site");
    let run_id = Uuid::now_v7().to_string();
    let batch_id = Uuid::now_v7().to_string();
    let run_dir = fixture.output_root.join(format!("seed-{run_id}"));
    fs::create_dir_all(&run_dir).expect("seed run dir");
    let config = CrawlRunSpec {
        root_url: format!("http://{host}:{port}/"),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    }
    .snapshot()
    .expect("seed config");
    manager
        .db()
        .insert_run_with_batch(NewRunRecord {
            run_id: run_id.clone(),
            batch_id,
            site_id: site.site_id.clone(),
            site_name: site.name.clone(),
            root_url: config.root_url.clone(),
            registrable_domain: config.registrable_domain.clone(),
            output_dir: run_dir.to_string_lossy().into_owned(),
            config,
            created_at: created_at.to_owned(),
            batch_global_concurrency: 8,
            update_global_concurrency: None,
        })
        .await
        .expect("insert seed run");
    manager
        .db()
        .update_run_state_from_event(
            &run_id,
            1,
            RunState::Interrupted,
            None,
            Some("simulated crash before crawler store"),
            "2026-12-17T00:00:01.000Z",
        )
        .await
        .expect("mark seed interrupted");
    (site.site_id, run_id, run_dir)
}

#[tokio::test]
async fn queued_cancel_emits_batch_progress_for_direct_db_transition() {
    let temp = TempDir::new("queued-cancel-progress");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let batch_id = Uuid::now_v7().to_string();
    let run_id = Uuid::now_v7().to_string();
    let site_id = Uuid::now_v7().to_string();
    let created_at = "2026-12-17T00:00:00.000Z".to_owned();
    let dir = temp.join("queued-run");
    manager
        .db()
        .insert_batch(NewBatchRecord {
            batch_id: batch_id.clone(),
            created_at: created_at.clone(),
            global_concurrency: 8,
            update_global_concurrency: None,
            runs: vec![seeded_record(
                &run_id,
                &batch_id,
                &site_id,
                "queued.cancelprogress.test",
                &dir,
                &created_at,
            )],
        })
        .await
        .expect("insert queued batch");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let cancelled = manager
        .cancel_run(&run_id)
        .await
        .expect("cancel queued run directly");
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert_eq!(cancelled.pending_verification, None);
    assert!(cancelled.finished_at.is_some());
    let events = collect_until(
        &capture,
        |events| {
            events.iter().any(|event| {
                event["type"] == "batch_progress"
                    && event["batch_id"] == batch_id
                    && event["total_runs"] == 1
                    && event["queued_runs"] == 0
                    && event["failed_runs"] == 1
            })
        },
        "queued cancel batch_progress",
    )
    .await;
    let event = events
        .iter()
        .rev()
        .find(|event| event["type"] == "batch_progress" && event["batch_id"] == batch_id)
        .expect("batch_progress event");
    assert_eq!(
        key_set(event),
        strs(&[
            "type",
            "batch_id",
            "total_runs",
            "active_runs",
            "queued_runs",
            "completed_runs",
            "failed_runs",
        ])
    );
    let batch = manager.get_batch(&batch_id).await.expect("get_batch");
    assert_eq!(batch.total_runs, 1);
    assert_eq!(batch.active_runs, 0);
    assert_eq!(batch.queued_runs, 0);
    assert_eq!(batch.completed_runs, 0);
    assert_eq!(batch.failed_runs, 1);
    assert_eq!(event["active_runs"], batch.active_runs);
    assert_eq!(event["queued_runs"], batch.queued_runs);
    assert_eq!(event["completed_runs"], batch.completed_runs);
    assert_eq!(event["failed_runs"], batch.failed_runs);
    assert_eq!(event["total_runs"], batch.total_runs);
}

#[tokio::test]
async fn concurrent_resume_starts_only_one_supervisor() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.concurrentresume.test";
    override_hosts(&server, &[host]);
    server.set_page_with_delay(
        host,
        "/",
        "<html>resume once</html>",
        Duration::from_millis(250),
    );
    let temp = TempDir::new("resume-concurrent");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let (_site_id, run_id, run_dir) = seed_fresh_store_run(
        &fixture,
        "Concurrent Resume",
        host,
        port,
        "2026-12-17T00:00:00.000Z",
    )
    .await;
    let (first, second) = tokio::join!(manager.resume_run(&run_id), manager.resume_run(&run_id));
    let successes = [&first, &second]
        .iter()
        .filter(|result| result.is_ok())
        .count();
    assert_eq!(
        successes, 1,
        "exactly one concurrent resume must start: {first:?} {second:?}"
    );
    for result in [&first, &second] {
        if let Err(error) = result {
            assert_eq!(error.code, "invalid_state_transition", "{error:?}");
        }
    }
    let final_run = wait_for_terminal(manager, &run_id).await;
    assert_eq!(final_run.state, RunState::Completed);
    assert_eq!(final_run.progress.done, 1);
    assert_eq!(
        server
            .requests_for_host(host)
            .iter()
            .filter(|path| path.as_str() == "/")
            .count(),
        1,
        "only one supervisor must crawl the run"
    );
    assert!(run_dir.join("run.db").is_file());
    assert_eq!(
        manager
            .resume_run(&run_id)
            .await
            .expect_err("completed run rejected")
            .code,
        "invalid_state_transition"
    );
}

#[tokio::test]
async fn resume_serializes_with_cancel_and_ends_cancelled() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.resumecancel.test";
    override_hosts(&server, &[host]);
    server.set_page_with_delay(
        host,
        "/",
        "<html>slow cancel</html>",
        Duration::from_millis(900),
    );
    let temp = TempDir::new("resume-cancel-race");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let (_site_id, run_id, _run_dir) = seed_fresh_store_run(
        &fixture,
        "Resume Cancel Race",
        host,
        port,
        "2026-12-17T00:00:00.000Z",
    )
    .await;
    let (resume_result, cancel_result) =
        tokio::join!(manager.resume_run(&run_id), manager.cancel_run(&run_id));
    let cancelled = cancel_result.expect("cancel wins or cancels the resumed run");
    assert_eq!(cancelled.state, RunState::Cancelled);
    match resume_result {
        Ok(summary) => assert!(matches!(
            summary.state,
            RunState::Queued | RunState::Running
        )),
        Err(error) => assert_eq!(error.code, "invalid_state_transition", "{error:?}"),
    }
    let final_run = manager.get_run(&run_id).await.expect("final run");
    assert_eq!(final_run.state, RunState::Cancelled);
    assert!(final_run.finished_at.is_some());
    assert!(
        manager.shutdown().await.is_ok(),
        "no active handle may be left after cancel"
    );
    let requests = server.requests_for_host(host).len();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        server.requests_for_host(host).len(),
        requests,
        "cancelled race must not leave a live supervisor"
    );
    assert_eq!(
        manager
            .cancel_run(&run_id)
            .await
            .expect_err("terminal cancel rejected")
            .code,
        "invalid_state_transition"
    );
    assert_eq!(
        manager
            .resume_run(&run_id)
            .await
            .expect_err("cancelled cannot resume")
            .code,
        "invalid_state_transition"
    );
}

#[tokio::test]
async fn resume_serializes_with_start_run_and_delete_site() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.resumeserialize.test";
    override_hosts(&server, &[host]);
    server.set_page_with_delay(
        host,
        "/",
        "<html>slow resume</html>",
        Duration::from_millis(700),
    );
    let temp = TempDir::new("resume-serialize");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let (site_id, run_id, _run_dir) = seed_fresh_store_run(
        &fixture,
        "Resume Serialize",
        host,
        port,
        "2026-12-17T00:00:00.000Z",
    )
    .await;
    let (resume_result, start_result, delete_result) = tokio::join!(
        manager.resume_run(&run_id),
        manager.start_run(StartRunRequest {
            site_id: site_id.clone(),
            ..StartRunRequest::default()
        }),
        manager.delete_site(&site_id),
    );
    let resumed = resume_result.expect("resume succeeds under lock");
    assert!(matches!(
        resumed.state,
        RunState::Queued | RunState::Running
    ));
    let start_error = start_result.expect_err("active/interrupted row blocks start_run");
    assert_eq!(start_error.code, "domain_in_use");
    let delete_error = delete_result.expect_err("non-terminal row blocks delete_site");
    assert_eq!(delete_error.code, "site_in_use");
    let final_run = wait_for_terminal(manager, &run_id).await;
    assert_eq!(final_run.state, RunState::Completed);
    assert!(
        manager
            .db()
            .get_site(&site_id)
            .await
            .expect("site")
            .is_some()
    );
}

#[tokio::test]
async fn resume_mark_failure_leaves_no_supervisor_and_restores_state() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.resumemarkfailure.test";
    override_hosts(&server, &[host]);
    server.set_page(host, "/", "<html>mark failure</html>");
    let temp = TempDir::new("resume-mark-failure");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let (_site_id, run_id, run_dir) = seed_fresh_store_run(
        &fixture,
        "Resume Mark Failure",
        host,
        port,
        "2026-12-17T00:00:00.000Z",
    )
    .await;
    {
        let connection = Connection::open(&fixture.db_path).expect("open raw app db");
        connection
            .execute_batch(
                "CREATE TRIGGER fail_resume_running
                 BEFORE UPDATE OF state ON runs
                 WHEN NEW.state = 'running'
                 BEGIN
                     SELECT RAISE(ABORT, 'forced resume failure');
                 END;",
            )
            .expect("create failing trigger");
    }
    let error = manager
        .resume_run(&run_id)
        .await
        .expect_err("mark_run_resumed failure must abort resume");
    assert_eq!(error.code, "storage_error");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        server.requests_for_host(host).is_empty(),
        "no supervisor may start when resume state cannot be persisted"
    );
    assert!(
        !run_dir.join("run.db").exists(),
        "crawler store must not be initialized after failed state update"
    );
    let stored = manager.get_run(&run_id).await.expect("row");
    assert_eq!(stored.state, RunState::Interrupted);
    assert_eq!(
        stored.error_summary.as_deref(),
        Some("simulated crash before crawler store")
    );
    assert_eq!(
        manager
            .db()
            .get_run(&run_id)
            .await
            .expect("stored row read")
            .expect("stored row")
            .last_event_seq,
        1
    );
    let pause_error = manager
        .pause_run(&run_id)
        .await
        .expect_err("no handle was registered");
    assert_eq!(pause_error.code, "invalid_state_transition");
    assert!(manager.shutdown().await.is_ok());
}

#[tokio::test]
async fn resume_failure_restores_paused_state_and_does_not_lower_last_event_seq() {
    let temp = TempDir::new("resume-restore");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Restore Paused",
            "https://restore.example.test/",
        ))
        .await
        .expect("save site");
    let run_id = Uuid::now_v7().to_string();
    let batch_id = Uuid::now_v7().to_string();
    let run_dir = temp.join("restore-run");
    fs::create_dir_all(&run_dir).expect("run dir");
    // Make `run.db` a directory so fresh-store `CrawlRun::start` fails after
    // mark_run_resumed succeeds.
    fs::create_dir_all(run_dir.join("run.db")).expect("blocking run.db directory");
    let config = CrawlRunSpec {
        root_url: "https://restore.example.test/".to_owned(),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    }
    .snapshot()
    .expect("config");
    manager
        .db()
        .insert_run_with_batch(NewRunRecord {
            run_id: run_id.clone(),
            batch_id,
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
        .expect("insert run");
    manager
        .db()
        .update_run_state_from_event(
            &run_id,
            1,
            RunState::Running,
            None,
            None,
            "2026-12-17T00:00:01.000Z",
        )
        .await
        .expect("running event");
    let paused_progress = RunProgress {
        queued: 2,
        in_flight: 0,
        done: 3,
        failed: 1,
        skipped: 0,
        excluded: 0,
        pages_per_second: Some(2.5),
        active_hosts: 1,
        in_flight_requests: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
    };
    manager
        .db()
        .sync_run_snapshot(
            &run_id,
            RunSnapshot {
                state: RunState::Paused,
                pause_reason: Some(PauseReason::User),
                error_summary: Some("paused before restore".to_owned()),
                progress: paused_progress.clone(),
                pending_verification: None,
            },
            "2026-12-17T00:00:02.000Z",
        )
        .await
        .expect("paused snapshot");
    let error = manager
        .resume_run(&run_id)
        .await
        .expect_err("blocked run.db must fail fresh-store resume");
    assert_eq!(error.code, "storage_error");
    let restored = manager.get_run(&run_id).await.expect("restored run");
    assert_eq!(restored.state, RunState::Paused);
    assert_eq!(restored.pause_reason, Some(PauseReason::User));
    assert_eq!(
        restored.error_summary.as_deref(),
        Some("paused before restore")
    );
    assert_eq!(restored.progress, paused_progress);
    assert_eq!(
        manager
            .db()
            .get_run(&run_id)
            .await
            .expect("stored row read")
            .expect("stored row")
            .last_event_seq,
        1
    );
    assert!(manager.shutdown().await.is_ok());
}

#[tokio::test]
async fn shutdown_dispatches_pause_to_every_active_run_within_bound() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let hosts = ["one.shutdowntwo.test", "one.shutdownone.test"];
    for host in hosts {
        override_hosts(&server, &[host]);
        server.set_page_with_delay(
            host,
            "/",
            "<html>slow shutdown</html>",
            Duration::from_millis(1200),
        );
    }
    let temp = TempDir::new("shutdown-multiple");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let mut runs = Vec::new();
    for (index, host) in hosts.iter().enumerate() {
        let site = manager
            .db()
            .save_site(http_site(&format!("Shutdown {index}"), host, port, "/"))
            .await
            .expect("save site");
        let started = manager
            .start_run(StartRunRequest {
                site_id: site.site_id,
                ..StartRunRequest::default()
            })
            .await
            .expect("start run");
        runs.push(started.run.run_id);
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while hosts
        .iter()
        .any(|host| server.requests_for_host(host).is_empty())
    {
        assert!(tokio::time::Instant::now() < deadline, "active runs idle");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let started_at = tokio::time::Instant::now();
    let result = tokio::time::timeout(
        multicrawler_client_lib::manager::lifecycle::SHUTDOWN_GRACE + Duration::from_secs(1),
        manager.shutdown(),
    )
    .await
    .expect("shutdown must be bounded");
    result.expect("concurrent shutdown pause succeeds");
    assert!(
        started_at.elapsed()
            < multicrawler_client_lib::manager::lifecycle::SHUTDOWN_GRACE
                + multicrawler_client_lib::manager::lifecycle::SHUTDOWN_CHECKPOINT_GRACE
                + Duration::from_secs(1),
        "shutdown exceeded bounded grace windows"
    );
    for run_id in &runs {
        let summary = manager.get_run(run_id).await.expect("run after shutdown");
        assert_eq!(summary.state, RunState::Paused);
        assert_eq!(summary.pause_reason, Some(PauseReason::AppClose));
    }
}

#[tokio::test]
async fn fresh_store_resume_resets_high_event_fence_for_restarted_seq() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.fencefresh.test";
    override_hosts(&server, &[host]);
    server.set_page(host, "/", "<html>fresh fence reset</html>");
    let temp = TempDir::new("fresh-fence-reset");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let (_site_id, run_id, run_dir) = seed_fresh_store_run(
        &fixture,
        "Fresh Fence Reset",
        host,
        port,
        "2026-12-17T00:00:00.000Z",
    )
    .await;
    manager
        .db()
        .update_run_state_from_event(
            &run_id,
            500,
            RunState::Interrupted,
            None,
            Some("high fence"),
            "2026-12-17T00:00:02.000Z",
        )
        .await
        .expect("raise event fence");
    let stored = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("stored read")
        .expect("stored row");
    assert_eq!(stored.last_event_seq, 500);
    let resumed = manager.resume_run(&run_id).await.expect("fresh resume");
    assert!(matches!(
        resumed.state,
        RunState::Queued | RunState::Running
    ));
    let final_run = wait_for_terminal(manager, &run_id).await;
    assert_eq!(final_run.state, RunState::Completed);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let stored = manager
            .db()
            .get_run(&run_id)
            .await
            .expect("stored read")
            .expect("stored row");
        if stored.state.is_terminal()
            && stored.pending_verification.is_none()
            && stored.last_event_seq > 0
        {
            assert!(
                stored.last_event_seq < 500,
                "fresh store seq restarted at 1 must replace the old fence: {}",
                stored.last_event_seq
            );
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "fresh resumed events did not apply through reset fence: {stored:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(run_dir.join("run.db").is_file());
}

#[tokio::test]
async fn cancel_active_sync_failure_keeps_active_entry_for_terminal_overlay() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.cancelfail.test";
    override_hosts(&server, &[host]);
    server.set_page_with_delay(
        host,
        "/",
        "<html>slow cancel failure</html>",
        Duration::from_millis(1500),
    );
    let temp = TempDir::new("cancel-sync-failure");
    let fixture = setup_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(http_site("Cancel Sync Failure", host, port, "/"))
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while server.requests_for_host(host).is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "request not seen");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    {
        let connection = Connection::open(&fixture.db_path).expect("open raw app db");
        connection
            .execute_batch(
                "CREATE TRIGGER fail_cancel_sync
                 BEFORE UPDATE OF state ON runs
                 WHEN NEW.state = 'cancelled'
                 BEGIN
                     SELECT RAISE(ABORT, 'forced cancel sync failure');
                 END;",
            )
            .expect("create failing trigger");
    }
    let error = manager
        .cancel_run(&run_id)
        .await
        .expect_err("triggered sync failure surfaces error");
    assert_eq!(error.code, "storage_error", "{error:?}");
    tokio::time::sleep(Duration::from_millis(150)).await;
    let live = manager
        .get_run(&run_id)
        .await
        .expect("live terminal overlay");
    assert_eq!(live.state, RunState::Cancelled);
    let stale = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("stored read")
        .expect("stored row");
    assert!(
        !stale.state.is_terminal(),
        "app DB sync failed; active terminal handle must be retained instead: {stale:?}"
    );
    {
        let connection = Connection::open(&fixture.db_path).expect("open raw app db");
        connection
            .execute_batch("DROP TRIGGER fail_cancel_sync;")
            .expect("drop failing trigger");
    }
    // The retained active terminal handle lets a later command persist the
    // terminal snapshot and clear the active entry.
    let pause_error = manager
        .pause_run(&run_id)
        .await
        .expect_err("terminal pause rejected after syncing snapshot");
    assert_eq!(pause_error.code, "invalid_state_transition");
    let recovered = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("stored read")
        .expect("stored row");
    assert_eq!(recovered.state, RunState::Cancelled);
    assert_eq!(recovered.pending_verification, None);
    assert!(manager.shutdown().await.is_ok());
}
