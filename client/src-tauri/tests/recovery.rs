mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use multicrawler_client_lib::db::{AppDb, AppSettings, NewRunRecord};
use multicrawler_client_lib::error::CmdError;
use multicrawler_client_lib::manager::run_handle::{RunSummary, StartRunRequest};
use multicrawler_client_lib::manager::{FolderOpener, RunManager};
use multicrawler_crawler::http::register_test_host_override;
use multicrawler_crawler::{
    CrawlRunSpec, JsMode, PauseReason, PendingVerification, RequestGate, RunProgress, RunSnapshot,
    RunState, VerificationReason,
};
use rusqlite::{Connection, params};
use support::{TempDir, TestServer, site_input};
use uuid::Uuid;

#[derive(Default)]
struct RecordingOpener;

impl FolderOpener for RecordingOpener {
    fn reveal(&self, _path: &Path) -> Result<(), CmdError> {
        Ok(())
    }
}

fn http_site(name: &str, host: &str, port: u16) -> multicrawler_client_lib::db::SiteInput {
    let mut site = site_input(name, &format!("http://{host}:{port}/"));
    site.js_mode = JsMode::Never;
    site
}

async fn setup_db(temp: &TempDir) -> (AppDb, PathBuf, PathBuf) {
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
    (db, db_path, local_data_root)
}

fn manager_for(db: AppDb, local_data_root: PathBuf) -> RunManager {
    RunManager::new_with_local_data(
        db,
        RequestGate::new(8),
        Arc::new(RecordingOpener) as Arc<dyn FolderOpener>,
        local_data_root,
    )
}

async fn wait_for_terminal(manager: &RunManager, run_id: &str) -> RunSummary {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let summary = manager.get_run(run_id).await.expect("get_run");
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

async fn wait_for_run_artifacts(run_dir: &Path) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(missing) = ["run.json", "run.db", "links/internal.csv", "logs/run.log"]
            .into_iter()
            .find(|relative| !run_dir.join(relative).is_file())
        {
            assert!(tokio::time::Instant::now() < deadline, "missing {missing}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        } else {
            return;
        }
    }
}

fn update_app_row(
    db_path: &Path,
    run_id: &str,
    state: &str,
    pause_reason: Option<&str>,
    error_summary: Option<&str>,
    pending_json: Option<&str>,
) {
    let connection = Connection::open(db_path).expect("open app db raw");
    connection
        .execute(
            "UPDATE runs SET state = ?2, pause_reason = ?3, error_summary = ?4,
                 pending_verification_json = ?5,
                 finished_at = CASE WHEN ?2 IN ('cancelled', 'completed', 'completed_with_errors', 'failed')
                                    THEN finished_at ELSE NULL END
             WHERE run_id = ?1",
            params![run_id, state, pause_reason, error_summary, pending_json],
        )
        .expect("update app row");
}

fn update_run_store(
    output_dir: &Path,
    state: &str,
    pause_reason: Option<&str>,
    error_summary: Option<&str>,
    pending_json: Option<&str>,
) {
    let connection = Connection::open(output_dir.join("run.db")).expect("open run.db raw");
    connection
        .execute(
            "UPDATE run SET state = ?1, pause_reason = ?2, error_summary = ?3,
                 pending_verification_json = ?4,
                 finished_at = CASE WHEN ?1 IN ('cancelled', 'completed', 'completed_with_errors', 'failed')
                                    THEN finished_at ELSE NULL END
             WHERE id = 1",
            params![state, pause_reason, error_summary, pending_json],
        )
        .expect("update run store");
}

#[tokio::test]
async fn startup_reconciliation_adopts_terminal_paused_and_interrupts_stale_rows() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let hosts = [
        "terminal.reconone.test",
        "paused.recontwo.test",
        "running.reconthree.test",
        "closed.reconfour.test",
        "stale.reconfive.test",
    ];
    for host in hosts {
        register_test_host_override(host, server.addr());
        server.set_page(host, "/", "<html>reconcile</html>");
    }
    let temp = TempDir::new("recovery-adopt");
    let (db, db_path, local_data_root) = setup_db(&temp).await;
    let manager = manager_for(db, local_data_root.clone());
    let mut sites = Vec::new();
    for (index, host) in hosts.iter().enumerate() {
        sites.push(
            manager
                .db()
                .save_site(http_site(&format!("Recon {index}"), host, port))
                .await
                .expect("save site"),
        );
    }
    let mut runs = Vec::new();
    for site in &sites {
        let started = manager
            .start_run(StartRunRequest {
                site_id: site.site_id.clone(),
                ..StartRunRequest::default()
            })
            .await
            .expect("start run");
        let final_run = wait_for_terminal(&manager, &started.run.run_id).await;
        assert_eq!(final_run.state, RunState::Completed);
        runs.push(final_run);
    }
    // Let the per-run monitor tasks finish syncing their final snapshots
    // before mutating the fixture databases to simulate a crash.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let requests_before_restart = server.requests().len();
    drop(manager);

    // 0: run.db already terminal, app DB stale running -> adopt completed.
    update_app_row(&db_path, &runs[0].run_id, "running", None, None, None);
    // 1: run.db committed paused with pending verification -> adopt paused.
    let pending = PendingVerification {
        host: "paused.recontwo.test".to_owned(),
        origin: format!("http://paused.recontwo.test:{port}"),
        attempt: 1,
        reason: VerificationReason::Challenge,
    };
    let pending_json = serde_json::to_string(&pending).expect("pending JSON");
    update_run_store(
        Path::new(&runs[1].output_dir),
        "paused",
        Some("user"),
        None,
        Some(&pending_json),
    );
    update_app_row(&db_path, &runs[1].run_id, "running", None, None, None);
    // 2: run.db still running, app DB awaiting -> interrupted.
    update_run_store(Path::new(&runs[2].output_dir), "running", None, None, None);
    update_app_row(
        &db_path,
        &runs[2].run_id,
        "awaiting_verification",
        None,
        None,
        None,
    );
    // 3: app DB paused app_close, run.db paused user -> keep app_close.
    update_run_store(
        Path::new(&runs[3].output_dir),
        "paused",
        Some("user"),
        None,
        None,
    );
    update_app_row(
        &db_path,
        &runs[3].run_id,
        "paused",
        Some("app_close"),
        None,
        None,
    );
    // 4: app DB paused user with an uncommitted running run.db -> paused stays paused.
    update_run_store(Path::new(&runs[4].output_dir), "running", None, None, None);
    update_app_row(
        &db_path,
        &runs[4].run_id,
        "paused",
        Some("user"),
        None,
        None,
    );

    let db = AppDb::open(&db_path).expect("reopen app db");
    let reloaded = manager_for(db, local_data_root);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        server.requests().len(),
        requests_before_restart,
        "startup reconciliation must not start crawler tasks or network activity"
    );

    let adopted = reloaded.get_run(&runs[0].run_id).await.expect("run 0");
    assert_eq!(adopted.state, RunState::Completed);
    assert_eq!(adopted.progress.done, 1);
    assert!(adopted.finished_at.is_some());

    let paused = reloaded.get_run(&runs[1].run_id).await.expect("run 1");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    assert_eq!(paused.pending_verification, Some(pending));
    assert_eq!(paused.progress.done, 1);

    let interrupted = reloaded.get_run(&runs[2].run_id).await.expect("run 2");
    assert_eq!(interrupted.state, RunState::Interrupted);
    assert_eq!(interrupted.pause_reason, None);
    assert_eq!(interrupted.progress.done, 1);

    let app_close = reloaded.get_run(&runs[3].run_id).await.expect("run 3");
    assert_eq!(app_close.state, RunState::Paused);
    assert_eq!(app_close.pause_reason, Some(PauseReason::AppClose));

    let stale_paused = reloaded.get_run(&runs[4].run_id).await.expect("run 4");
    assert_eq!(stale_paused.state, RunState::Paused);
    assert_eq!(stale_paused.pause_reason, Some(PauseReason::User));

    // Reconciled rows are stable across another manager construction.
    drop(reloaded);
    let db = AppDb::open(&db_path).expect("reopen app db again");
    let reloaded_again = RunManager::bootstrap_with_local_data(
        db,
        Arc::new(RecordingOpener) as Arc<dyn FolderOpener>,
        temp.join("local-app-data"),
    )
    .expect("bootstrap");
    assert_eq!(
        reloaded_again
            .get_run(&runs[2].run_id)
            .await
            .expect("run 2 again")
            .state,
        RunState::Interrupted
    );
    assert_eq!(
        reloaded_again
            .get_run(&runs[1].run_id)
            .await
            .expect("run 1 again")
            .state,
        RunState::Paused
    );
    assert_eq!(server.requests().len(), requests_before_restart);
}

#[tokio::test]
async fn run_directory_without_run_db_reconciles_resumable_with_fresh_store() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "fresh.freshstore.test";
    register_test_host_override(host, server.addr());
    server.set_page(host, "/", "<html>fresh store</html>");
    let temp = TempDir::new("recovery-fresh");
    let (db, db_path, local_data_root) = setup_db(&temp).await;
    let site = db
        .save_site(http_site("Fresh Store", host, port))
        .await
        .expect("save site");
    let spec = CrawlRunSpec {
        root_url: format!("http://{host}:{port}/"),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    };
    let config = spec.snapshot().expect("config");
    let mut ids = Vec::new();
    let mut dirs = Vec::new();
    for (index, state) in ["running", "paused"].iter().enumerate() {
        let run_id = Uuid::now_v7().to_string();
        let batch_id = Uuid::now_v7().to_string();
        let dir = temp.join(&format!("fresh-run-{index}"));
        fs::create_dir_all(&dir).expect("create empty run dir");
        db.insert_run_with_batch(NewRunRecord {
            run_id: run_id.clone(),
            batch_id,
            site_id: site.site_id.clone(),
            site_name: site.name.clone(),
            root_url: config.root_url.clone(),
            registrable_domain: config.registrable_domain.clone(),
            output_dir: dir.to_string_lossy().into_owned(),
            config: config.clone(),
            created_at: format!("2026-12-17T00:00:0{index}.000Z"),
            batch_global_concurrency: 8,
            update_global_concurrency: None,
        })
        .await
        .expect("insert run row");
        if *state == "paused" {
            update_app_row(&db_path, &run_id, "paused", Some("user"), None, None);
        }
        ids.push(run_id);
        dirs.push(dir);
    }
    drop(db);

    let db = AppDb::open(&db_path).expect("reopen app db");
    let manager = manager_for(db, local_data_root);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        server.requests_for_host(host).is_empty(),
        "construction must not start fresh-store crawler tasks"
    );
    assert_eq!(
        manager.get_run(&ids[0]).await.expect("run 0").state,
        RunState::Interrupted
    );
    let paused = manager.get_run(&ids[1]).await.expect("run 1");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));

    // Fresh-store resume initializes run.db through CrawlRun::start and completes.
    let resumed = manager
        .resume_run(&ids[0])
        .await
        .expect("resume fresh store");
    assert!(matches!(
        resumed.state,
        RunState::Queued | RunState::Running
    ));
    let finished = wait_for_terminal(&manager, &ids[0]).await;
    assert_eq!(finished.state, RunState::Completed);
    assert_eq!(finished.progress.done, 1);
    wait_for_run_artifacts(&dirs[0]).await;
    assert!(!server.requests_for_host(host).is_empty());
    // Early resumed events pass the seq fence after the direct running mark.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let stored = manager
            .db()
            .get_run(&ids[0])
            .await
            .expect("stored resumed run")
            .expect("row");
        if stored.last_event_seq > 0 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "resumed crawler events must update last_event_seq"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let resumed_paused = manager
        .resume_run(&ids[1])
        .await
        .expect("resume paused fresh");
    assert!(matches!(
        resumed_paused.state,
        RunState::Queued | RunState::Running
    ));
    let finished_paused = wait_for_terminal(&manager, &ids[1]).await;
    assert_eq!(finished_paused.state, RunState::Completed);
    assert_eq!(finished_paused.progress.done, 1);
    assert!(dirs[1].join("run.db").is_file());
}

#[tokio::test]
async fn missing_or_moved_run_directory_and_corrupt_store_become_typed_errors() {
    let temp = TempDir::new("recovery-missing");
    let (db, db_path, local_data_root) = setup_db(&temp).await;
    let config = CrawlRunSpec {
        root_url: "https://missing.example.test/".to_owned(),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    }
    .snapshot()
    .expect("config");
    let site = db
        .save_site(site_input("Missing Site", "https://missing.example.test/"))
        .await
        .expect("save site");
    let missing_run_id = Uuid::now_v7().to_string();
    let missing_batch_id = Uuid::now_v7().to_string();
    let missing_dir = temp.join("moved-away-run");
    db.insert_run_with_batch(NewRunRecord {
        run_id: missing_run_id.clone(),
        batch_id: missing_batch_id,
        site_id: site.site_id.clone(),
        site_name: site.name.clone(),
        root_url: config.root_url.clone(),
        registrable_domain: config.registrable_domain.clone(),
        output_dir: missing_dir.to_string_lossy().into_owned(),
        config: config.clone(),
        created_at: "2026-12-17T00:00:00.000Z".to_owned(),
        batch_global_concurrency: 8,
        update_global_concurrency: None,
    })
    .await
    .expect("insert missing-row");
    update_app_row(&db_path, &missing_run_id, "running", None, None, None);

    let corrupt_run_id = Uuid::now_v7().to_string();
    let corrupt_batch_id = Uuid::now_v7().to_string();
    let corrupt_dir = temp.join("corrupt-store-run");
    fs::create_dir_all(&corrupt_dir).expect("corrupt dir");
    fs::write(corrupt_dir.join("run.db"), b"not a sqlite database").expect("write corrupt run.db");
    db.insert_run_with_batch(NewRunRecord {
        run_id: corrupt_run_id.clone(),
        batch_id: corrupt_batch_id,
        site_id: site.site_id.clone(),
        site_name: site.name.clone(),
        root_url: config.root_url.clone(),
        registrable_domain: config.registrable_domain.clone(),
        output_dir: corrupt_dir.to_string_lossy().into_owned(),
        config: config.clone(),
        created_at: "2026-12-17T00:00:01.000Z".to_owned(),
        batch_global_concurrency: 8,
        update_global_concurrency: None,
    })
    .await
    .expect("insert corrupt-row");
    update_app_row(&db_path, &corrupt_run_id, "running", None, None, None);
    drop(db);

    let db = AppDb::open(&db_path).expect("reopen app db");
    let manager = manager_for(db, local_data_root);
    let missing = manager.get_run(&missing_run_id).await.expect("missing row");
    assert_eq!(missing.state, RunState::Interrupted);
    assert_eq!(missing.pause_reason, None);
    let error_summary = missing.error_summary.expect("missing error summary");
    assert!(
        error_summary.contains("missing or was moved"),
        "unexpected error summary: {error_summary}"
    );
    assert_eq!(missing.output_dir, missing_dir.to_string_lossy());
    assert_eq!(missing.site_id, site.site_id);
    assert_eq!(missing.root_url, config.root_url);
    let resume_error = manager
        .resume_run(&missing_run_id)
        .await
        .expect_err("missing run directory resume");
    assert_eq!(resume_error.code, "not_found");
    assert_eq!(resume_error.field.as_deref(), Some("run_id"));
    assert!(resume_error.message.contains("missing or was moved"));

    let corrupt = manager.get_run(&corrupt_run_id).await.expect("corrupt row");
    assert_eq!(corrupt.state, RunState::Interrupted);
    let corrupt_summary = corrupt.error_summary.expect("corrupt error summary");
    assert!(
        corrupt_summary.contains("Run store could not be read"),
        "unexpected corrupt summary: {corrupt_summary}"
    );
    assert_eq!(corrupt.output_dir, corrupt_dir.to_string_lossy());
}

#[tokio::test]
async fn cancel_interrupted_run_without_active_handle_finalizes_cancelled() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.cancelinterrupted.test";
    register_test_host_override(host, server.addr());
    server.set_page(host, "/", "<html>interrupted cancel</html>");
    let temp = TempDir::new("recovery-cancel");
    let (db, db_path, local_data_root) = setup_db(&temp).await;
    let manager = manager_for(db, local_data_root.clone());
    let site = manager
        .db()
        .save_site(http_site("Interrupted Cancel", host, port))
        .await
        .expect("save site");
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let finished = wait_for_terminal(&manager, &started.run.run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    tokio::time::sleep(Duration::from_millis(150)).await;
    drop(manager);
    // Simulate crash: crawler store still says running while app DB row is stale.
    update_run_store(Path::new(&finished.output_dir), "running", None, None, None);
    update_app_row(&db_path, &finished.run_id, "running", None, None, None);
    let db = AppDb::open(&db_path).expect("reopen app db");
    let reloaded = manager_for(db, local_data_root);
    assert_eq!(
        reloaded
            .get_run(&finished.run_id)
            .await
            .expect("reconciled interrupted")
            .state,
        RunState::Interrupted
    );
    let cancelled = reloaded
        .cancel_run(&finished.run_id)
        .await
        .expect("cancel interrupted run without an active handle");
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert!(cancelled.finished_at.is_some());
    for relative in ["run.json", "run.db", "links/internal.csv", "logs/run.log"] {
        assert!(Path::new(&finished.output_dir).join(relative).is_file());
    }
    assert_eq!(
        reloaded
            .resume_run(&finished.run_id)
            .await
            .expect_err("cancelled cannot resume")
            .code,
        "invalid_state_transition"
    );
}

#[tokio::test]
async fn paused_rows_survive_missing_and_corrupt_stores_while_queued_rows_interrupt() {
    let temp = TempDir::new("recovery-paused-matrix");
    let (db, db_path, local_data_root) = setup_db(&temp).await;
    let site = db
        .save_site(site_input("Matrix Site", "https://matrix.example.test/"))
        .await
        .expect("save site");
    let config = CrawlRunSpec {
        root_url: "https://matrix.example.test/".to_owned(),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    }
    .snapshot()
    .expect("config");

    let insert = async |run_id: &str, dir: &Path| {
        db.insert_run_with_batch(NewRunRecord {
            run_id: run_id.to_owned(),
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
        .expect("insert matrix run");
    };

    let pending_missing = PendingVerification {
        host: "matrix.example.test".to_owned(),
        origin: "https://matrix.example.test".to_owned(),
        attempt: 1,
        reason: VerificationReason::Challenge,
    };
    let paused_missing_id = Uuid::now_v7().to_string();
    let missing_dir = temp.join("paused-missing-dir");
    insert(&paused_missing_id, &missing_dir).await;
    let paused_progress = RunProgress {
        queued: 1,
        in_flight: 0,
        done: 4,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: None,
        active_hosts: 1,
        in_flight_requests: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
    };
    db.sync_run_snapshot(
        &paused_missing_id,
        RunSnapshot {
            state: RunState::Paused,
            pause_reason: Some(PauseReason::StorageError),
            error_summary: Some("original storage error".to_owned()),
            progress: paused_progress.clone(),
            pending_verification: Some(pending_missing.clone()),
        },
        "2026-12-17T00:00:02.000Z",
    )
    .await
    .expect("seed paused missing snapshot");

    let pending_corrupt = PendingVerification {
        host: "matrix.example.test".to_owned(),
        origin: "https://matrix.example.test".to_owned(),
        attempt: 2,
        reason: VerificationReason::Login,
    };
    let paused_corrupt_id = Uuid::now_v7().to_string();
    let corrupt_dir = temp.join("paused-corrupt-dir");
    fs::create_dir_all(&corrupt_dir).expect("corrupt dir");
    fs::write(corrupt_dir.join("run.db"), b"not sqlite").expect("corrupt run store");
    insert(&paused_corrupt_id, &corrupt_dir).await;
    let corrupt_progress = RunProgress {
        queued: 0,
        in_flight: 0,
        done: 5,
        failed: 1,
        skipped: 0,
        excluded: 0,
        pages_per_second: Some(1.25),
        active_hosts: 1,
        in_flight_requests: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
    };
    db.sync_run_snapshot(
        &paused_corrupt_id,
        RunSnapshot {
            state: RunState::Paused,
            pause_reason: Some(PauseReason::User),
            error_summary: None,
            progress: corrupt_progress.clone(),
            pending_verification: Some(pending_corrupt.clone()),
        },
        "2026-12-17T00:00:02.000Z",
    )
    .await
    .expect("seed paused corrupt snapshot");

    let queued_missing_id = Uuid::now_v7().to_string();
    insert(&queued_missing_id, &temp.join("queued-missing-dir")).await;
    let queued_no_store_id = Uuid::now_v7().to_string();
    let queued_no_store_dir = temp.join("queued-no-store-dir");
    fs::create_dir_all(&queued_no_store_dir).expect("empty queued dir");
    insert(&queued_no_store_id, &queued_no_store_dir).await;
    drop(db);

    let db = AppDb::open(&db_path).expect("reopen app db");
    let manager = manager_for(db, local_data_root);
    let paused_missing = manager
        .get_run(&paused_missing_id)
        .await
        .expect("paused missing row");
    assert_eq!(paused_missing.state, RunState::Paused);
    assert_eq!(paused_missing.pause_reason, Some(PauseReason::StorageError));
    assert_eq!(paused_missing.pending_verification, Some(pending_missing));
    assert_eq!(paused_missing.progress, paused_progress);
    let diagnostic = paused_missing
        .error_summary
        .expect("paused missing diagnostic");
    assert!(
        diagnostic.contains("missing or was moved"),
        "unexpected diagnostic: {diagnostic}"
    );
    let resume_error = manager
        .resume_run(&paused_missing_id)
        .await
        .expect_err("missing dir resume still typed error");
    assert_eq!(resume_error.code, "not_found");
    assert_eq!(resume_error.field.as_deref(), Some("run_id"));

    let paused_corrupt = manager
        .get_run(&paused_corrupt_id)
        .await
        .expect("paused corrupt row");
    assert_eq!(paused_corrupt.state, RunState::Paused);
    assert_eq!(paused_corrupt.pause_reason, Some(PauseReason::User));
    assert_eq!(paused_corrupt.pending_verification, Some(pending_corrupt));
    assert_eq!(paused_corrupt.progress, corrupt_progress);
    let diagnostic = paused_corrupt
        .error_summary
        .expect("paused corrupt diagnostic");
    assert!(
        diagnostic.contains("Run store could not be read"),
        "unexpected diagnostic: {diagnostic}"
    );

    let queued_missing = manager
        .get_run(&queued_missing_id)
        .await
        .expect("queued missing row");
    assert_eq!(queued_missing.state, RunState::Interrupted);
    assert_eq!(queued_missing.pause_reason, None);
    assert!(
        queued_missing
            .error_summary
            .as_deref()
            .is_some_and(|summary| summary.contains("missing or was moved"))
    );

    let queued_no_store = manager
        .get_run(&queued_no_store_id)
        .await
        .expect("queued no store row");
    assert_eq!(queued_no_store.state, RunState::Interrupted);
    assert_eq!(queued_no_store.pause_reason, None);
}

#[tokio::test]
async fn cancel_unblocks_missing_directory_no_store_and_corrupt_secret_rows() {
    let temp = TempDir::new("recovery-cancel-direct");
    let fixture_temp = TempDir::new("recovery-cancel-direct-db");
    let (db, db_path, local_data_root) = setup_db(&fixture_temp).await;
    let site = db
        .save_site(site_input(
            "Direct Cancel Site",
            "https://cancel-direct.example.test/",
        ))
        .await
        .expect("save site");
    let config = CrawlRunSpec {
        root_url: "https://cancel-direct.example.test/".to_owned(),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    }
    .snapshot()
    .expect("config");
    let insert = async |run_id: &str, dir: &Path| {
        db.insert_run_with_batch(NewRunRecord {
            run_id: run_id.to_owned(),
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
        .expect("insert direct cancel row");
    };
    let pending = PendingVerification {
        host: "cancel-direct.example.test".to_owned(),
        origin: "https://cancel-direct.example.test".to_owned(),
        attempt: 1,
        reason: VerificationReason::Challenge,
    };
    let no_store_id = Uuid::now_v7().to_string();
    let no_store_dir = temp.join("no-store-dir");
    fs::create_dir_all(&no_store_dir).expect("no-store dir");
    insert(&no_store_id, &no_store_dir).await;
    db.sync_run_snapshot(
        &no_store_id,
        RunSnapshot {
            state: RunState::Paused,
            pause_reason: Some(PauseReason::User),
            error_summary: None,
            progress: RunProgress {
                done: 2,
                active_hosts: 1,
                ..RunProgress::default()
            },
            pending_verification: Some(pending.clone()),
        },
        "2026-12-17T00:00:02.000Z",
    )
    .await
    .expect("seed no-store paused");

    let missing_dir_id = Uuid::now_v7().to_string();
    let missing_dir = temp.join("missing-dir");
    insert(&missing_dir_id, &missing_dir).await;
    db.sync_run_snapshot(
        &missing_dir_id,
        RunSnapshot {
            state: RunState::Interrupted,
            pause_reason: None,
            error_summary: None,
            progress: RunProgress {
                done: 1,
                active_hosts: 1,
                ..RunProgress::default()
            },
            pending_verification: None,
        },
        "2026-12-17T00:00:02.000Z",
    )
    .await
    .expect("seed missing interrupted");

    drop(db);
    let db = AppDb::open(&db_path).expect("reopen app db");
    let manager = manager_for(db, local_data_root);
    manager
        .set_cookie_header(&site.site_id, "sid=CANARY-DIRECT-CANCEL")
        .await
        .expect("set cookie header");
    let blob_path = manager
        .secrets()
        .cookies_dir()
        .join(format!("{}.dpapi", site.site_id));
    fs::write(&blob_path, b"corrupt secret blob").expect("corrupt secret blob");
    assert_eq!(
        manager
            .get_session_status(&site.site_id)
            .await
            .expect_err("corrupt blob status")
            .code,
        "missing_secret"
    );

    let no_store_cancel = manager
        .cancel_run(&no_store_id)
        .await
        .expect("no-store cancel succeeds directly");
    assert_eq!(no_store_cancel.state, RunState::Cancelled);
    assert_eq!(no_store_cancel.pending_verification, None);
    assert_eq!(no_store_cancel.pause_reason, None);
    assert!(no_store_cancel.finished_at.is_some());
    assert!(
        no_store_cancel
            .error_summary
            .as_deref()
            .is_some_and(|summary| summary.contains("crawler store was created")),
        "{no_store_cancel:?}"
    );
    assert_eq!(
        no_store_cancel.progress.done, 2,
        "direct cancel keeps partial app-DB progress"
    );

    let missing_cancel = manager
        .cancel_run(&missing_dir_id)
        .await
        .expect("missing-dir cancel succeeds directly");
    assert_eq!(missing_cancel.state, RunState::Cancelled);
    assert_eq!(missing_cancel.pending_verification, None);
    assert!(missing_cancel.finished_at.is_some());
    assert!(
        missing_cancel
            .error_summary
            .as_deref()
            .is_some_and(|summary| summary.contains("missing or was moved")),
        "{missing_cancel:?}"
    );
    let stored_history = manager
        .db()
        .get_run(&missing_dir_id)
        .await
        .expect("history read")
        .expect("history row kept");
    assert_eq!(stored_history.state, RunState::Cancelled);
    assert_eq!(stored_history.output_dir, missing_dir.to_string_lossy());
    assert_eq!(
        manager
            .get_session_status(&site.site_id)
            .await
            .expect_err("corrupt blob remains typed")
            .code,
        "missing_secret",
        "cancel must not decrypt or rewrite the stored secret"
    );
    assert_eq!(
        manager
            .resume_run(&missing_dir_id)
            .await
            .expect_err("cancelled cannot resume")
            .code,
        "invalid_state_transition"
    );
    let _ = db_path;
}
