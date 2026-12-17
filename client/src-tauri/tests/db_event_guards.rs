mod support;

use multicrawler_client_lib::db::{AppDb, AppSettings, NewRunRecord};
use multicrawler_crawler::{CrawlRunSpec, PauseReason, RunProgress, RunSnapshot, RunState};
use support::{TempDir, site_input};

fn root_spec() -> CrawlRunSpec {
    CrawlRunSpec {
        root_url: "https://guards.example.test/".to_owned(),
        ..CrawlRunSpec::default()
    }
}

async fn seeded_run(temp: &TempDir) -> (AppDb, String) {
    let db_path = temp.join("app-data").join("app.db");
    let db = AppDb::open(&db_path).expect("open app db");
    let output_root = temp.join("outputs");
    db.set_app_settings(AppSettings {
        output_root: output_root.to_string_lossy().into_owned(),
        global_concurrency: 8,
    })
    .await
    .expect("settings");
    let site = db
        .save_site(site_input("Guards", "https://guards.example.test/"))
        .await
        .expect("save site");
    let spec = root_spec();
    let config = spec.snapshot().expect("config snapshot");
    let run_id = "01900000-0000-7000-8000-000000000777".to_owned();
    let batch_id = "01900000-0000-7000-8000-000000000778".to_owned();
    let run_dir = output_root.join("guards_run");
    std::fs::create_dir_all(&run_dir).expect("run dir");
    db.insert_run_with_batch(NewRunRecord {
        run_id: run_id.clone(),
        batch_id,
        site_id: site.site_id,
        site_name: site.name,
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
    (db, run_id)
}

#[tokio::test]
async fn stale_and_terminal_event_mirror_writes_are_ignored() {
    let temp = TempDir::new("db-guards");
    let (db, run_id) = seeded_run(&temp).await;
    let at = "2026-12-17T00:00:01.000Z";

    db.update_run_state_from_event(&run_id, RunState::Running, None, None, at)
        .await
        .expect("running event");
    db.update_run_state_from_event(
        &run_id,
        RunState::Paused,
        Some(PauseReason::User),
        Some("paused by user"),
        at,
    )
    .await
    .expect("paused event");
    // A late stale running event must not overwrite paused state.
    db.update_run_state_from_event(&run_id, RunState::Running, None, None, at)
        .await
        .expect("stale running event");
    // Stale verification and progress writes must not overwrite the paused snapshot.
    db.update_run_state_from_event(&run_id, RunState::AwaitingVerification, None, None, at)
        .await
        .expect("stale awaiting event");
    let stale_paused_progress = RunProgress {
        queued: 50,
        in_flight: 5,
        done: 500,
        failed: 9,
        skipped: 9,
        excluded: 9,
        pages_per_second: Some(99.0),
        active_hosts: 9,
    };
    db.update_run_progress(&run_id, stale_paused_progress)
        .await
        .expect("stale progress while paused");
    let paused = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    assert_eq!(paused.progress.done, 0);

    // Same paused guard applies to interrupted rows.
    db.insert_run_with_batch(NewRunRecord {
        run_id: "01900000-0000-7000-8000-000000000779".to_owned(),
        batch_id: "01900000-0000-7000-8000-000000000780".to_owned(),
        site_id: paused.site_id.clone(),
        site_name: paused.site_name.clone(),
        root_url: paused.root_url.clone(),
        registrable_domain: paused.registrable_domain.clone(),
        output_dir: paused.output_dir.clone(),
        config: root_spec().snapshot().expect("config"),
        created_at: "2026-12-17T00:00:00.000Z".to_owned(),
        batch_global_concurrency: 8,
        update_global_concurrency: None,
    })
    .await
    .expect("insert second run");
    let interrupted_id = "01900000-0000-7000-8000-000000000779";
    db.update_run_state_from_event(interrupted_id, RunState::Interrupted, None, None, at)
        .await
        .expect("interrupted");
    db.update_run_state_from_event(interrupted_id, RunState::Running, None, None, at)
        .await
        .expect("stale running after interrupted");
    let interrupted = db.get_run(interrupted_id).await.expect("get").expect("row");
    assert_eq!(interrupted.state, RunState::Interrupted);

    let progress = RunProgress {
        queued: 1,
        in_flight: 0,
        done: 4,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: None,
        active_hosts: 1,
    };
    db.finish_run_from_event(&run_id, RunState::Completed, progress.clone(), at)
        .await
        .expect("finish event");
    let completed = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(completed.state, RunState::Completed);
    assert!(completed.finished_at.is_some());

    // Late queue/state/progress/finish/failed events must not overwrite terminal state.
    db.update_run_state_from_event(&run_id, RunState::Running, None, None, at)
        .await
        .expect("late running");
    db.update_run_state_from_event(&run_id, RunState::Paused, Some(PauseReason::User), None, at)
        .await
        .expect("late paused");
    let stale_progress = RunProgress {
        queued: 99,
        in_flight: 99,
        done: 999,
        failed: 99,
        skipped: 99,
        excluded: 99,
        pages_per_second: Some(123.0),
        active_hosts: 99,
    };
    db.update_run_progress(&run_id, stale_progress.clone())
        .await
        .expect("late progress");
    db.finish_run_from_event(&run_id, RunState::Failed, stale_progress.clone(), at)
        .await
        .expect("late finish");
    db.mark_run_failed(&run_id, "late failure", at)
        .await
        .expect("late mark failed");
    let snapshot = RunSnapshot {
        state: RunState::Running,
        pause_reason: None,
        error_summary: None,
        progress: stale_progress,
        pending_verification: None,
    };
    db.sync_run_snapshot(&run_id, snapshot, at)
        .await
        .expect("stale sync snapshot");

    let final_run = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(final_run.state, RunState::Completed);
    assert_eq!(final_run.progress, progress);
}
