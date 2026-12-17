mod support;

use multicrawler_client_lib::db::{AppDb, AppSettings, NewRunRecord};
use multicrawler_crawler::{
    CrawlRunSpec, PauseReason, PendingVerification, RunProgress, RunSnapshot, RunState,
    VerificationOutcome, VerificationReason,
};
use support::{TempDir, site_input};

fn root_spec() -> CrawlRunSpec {
    CrawlRunSpec {
        root_url: "https://guards.example.test/".to_owned(),
        ..CrawlRunSpec::default()
    }
}

fn progress(done: u64) -> RunProgress {
    RunProgress {
        queued: 1,
        in_flight: 0,
        done,
        failed: 0,
        skipped: 0,
        excluded: 0,
        pages_per_second: None,
        active_hosts: 1,
        in_flight_requests: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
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
async fn stale_and_terminal_event_mirror_writes_are_ignored_by_seq_fence() {
    let temp = TempDir::new("db-guards");
    let (db, run_id) = seeded_run(&temp).await;
    let at = "2026-12-17T00:00:01.000Z";

    assert!(
        db.update_run_state_from_event(&run_id, 1, RunState::Running, None, None, at)
            .await
            .expect("running event")
    );
    assert!(
        db.update_run_state_from_event(
            &run_id,
            2,
            RunState::Paused,
            Some(PauseReason::User),
            Some("paused by user"),
            at,
        )
        .await
        .expect("paused event")
    );
    // Late stale events at or below the fence must not overwrite paused state.
    assert!(
        !db.update_run_state_from_event(&run_id, 2, RunState::Running, None, None, at)
            .await
            .expect("stale running event")
    );
    assert!(
        !db.update_run_state_from_event(
            &run_id,
            2,
            RunState::AwaitingVerification,
            None,
            None,
            at,
        )
        .await
        .expect("stale awaiting event")
    );
    // Progress while paused is not applied even with a newer seq.
    let stale_paused_progress = RunProgress {
        queued: 50,
        in_flight: 5,
        done: 500,
        failed: 9,
        skipped: 9,
        excluded: 9,
        pages_per_second: Some(99.0),
        active_hosts: 9,
        in_flight_requests: 7,
        downloaded_bytes: 700,
        uploaded_bytes: 70,
    };
    assert!(
        !db.update_run_progress(&run_id, 3, stale_paused_progress)
            .await
            .expect("stale progress while paused")
    );
    let paused = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    assert_eq!(paused.progress.done, 0);
    assert_eq!(paused.last_event_seq, 2);

    // A newer event applies and advances the fence.
    assert!(
        db.update_run_state_from_event(&run_id, 4, RunState::Running, None, None, at)
            .await
            .expect("resumed state event")
    );
    let resumed = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(resumed.state, RunState::Running);
    assert_eq!(resumed.pause_reason, None);
    assert_eq!(resumed.last_event_seq, 4);

    // Interrupted rows follow the same fencing.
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
    assert!(
        db.update_run_state_from_event(interrupted_id, 1, RunState::Interrupted, None, None, at)
            .await
            .expect("interrupted")
    );
    assert!(
        !db.update_run_state_from_event(interrupted_id, 1, RunState::Running, None, None, at)
            .await
            .expect("stale running after interrupted")
    );
    let interrupted = db.get_run(interrupted_id).await.expect("get").expect("row");
    assert_eq!(interrupted.state, RunState::Interrupted);
    assert_eq!(interrupted.last_event_seq, 1);

    let final_progress = progress(4);
    assert!(
        db.finish_run_from_event(&run_id, 5, RunState::Completed, final_progress.clone(), at)
            .await
            .expect("finish event")
    );
    let completed = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(completed.state, RunState::Completed);
    assert!(completed.finished_at.is_some());
    assert_eq!(completed.progress, final_progress);
    assert_eq!(completed.last_event_seq, 5);

    // Late queue/state/progress/finish/failed events must not overwrite terminal state.
    assert!(
        !db.update_run_state_from_event(&run_id, 5, RunState::Running, None, None, at)
            .await
            .expect("late running")
    );
    assert!(
        !db.update_run_state_from_event(
            &run_id,
            6,
            RunState::Paused,
            Some(PauseReason::User),
            None,
            at
        )
        .await
        .expect("late paused")
    );
    let stale_progress = RunProgress {
        queued: 99,
        in_flight: 99,
        done: 999,
        failed: 99,
        skipped: 99,
        excluded: 99,
        pages_per_second: Some(123.0),
        active_hosts: 99,
        in_flight_requests: 9,
        downloaded_bytes: 900,
        uploaded_bytes: 90,
    };
    assert!(
        !db.update_run_progress(&run_id, 6, stale_progress.clone())
            .await
            .expect("late progress")
    );
    assert!(
        !db.finish_run_from_event(&run_id, 6, RunState::Failed, stale_progress.clone(), at)
            .await
            .expect("late finish")
    );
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
    assert_eq!(final_run.progress, final_progress);
}

#[tokio::test]
async fn live_telemetry_fields_are_ignored_by_app_db_updates_and_history_reports_zero() {
    let temp = TempDir::new("db-telemetry-ignored");
    let (db, run_id) = seeded_run(&temp).await;
    let at = "2026-12-17T00:00:01.000Z";
    let live_progress = RunProgress {
        queued: 1,
        in_flight: 2,
        done: 3,
        failed: 1,
        skipped: 0,
        excluded: 1,
        pages_per_second: Some(4.5),
        active_hosts: 2,
        in_flight_requests: 7,
        downloaded_bytes: 4096,
        uploaded_bytes: 1024,
    };
    assert!(
        db.update_run_progress(&run_id, 1, live_progress.clone())
            .await
            .expect("live progress event applies durable counters")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.state, RunState::Queued);
    assert_eq!(stored.last_event_seq, 1);
    assert_eq!(stored.progress.queued, 1);
    assert_eq!(stored.progress.in_flight, 2);
    assert_eq!(stored.progress.done, 3);
    assert_eq!(stored.progress.failed, 1);
    assert_eq!(stored.progress.excluded, 1);
    assert_eq!(stored.progress.pages_per_second, Some(4.5));
    assert_eq!(stored.progress.active_hosts, 2);
    assert_eq!(
        (
            stored.progress.in_flight_requests,
            stored.progress.downloaded_bytes,
            stored.progress.uploaded_bytes
        ),
        (0, 0, 0),
        "app-DB rows never persist live-only telemetry fields"
    );

    // A stale progress event with different telemetry cannot overwrite the
    // durable counters or advance the fence.
    let stale = RunProgress {
        done: 99,
        in_flight_requests: 55,
        downloaded_bytes: 55_000,
        uploaded_bytes: 5_500,
        ..live_progress
    };
    assert!(
        !db.update_run_progress(&run_id, 1, stale)
            .await
            .expect("stale progress event")
    );
    let unchanged = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(unchanged.progress.done, 3);
    assert_eq!(unchanged.last_event_seq, 1);

    let finished_progress = RunProgress {
        queued: 0,
        in_flight: 0,
        done: 4,
        failed: 1,
        skipped: 0,
        excluded: 1,
        pages_per_second: Some(2.0),
        active_hosts: 1,
        in_flight_requests: 0,
        downloaded_bytes: 96_000,
        uploaded_bytes: 9_600,
    };
    assert!(
        db.finish_run_from_event(&run_id, 2, RunState::Completed, finished_progress, at)
            .await
            .expect("terminal finish applies durable counters")
    );
    let completed = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(completed.state, RunState::Completed);
    assert_eq!(completed.last_event_seq, 2);
    assert_eq!(completed.progress.done, 4);
    assert_eq!(completed.progress.failed, 1);
    assert_eq!(completed.progress.excluded, 1);
    assert_eq!(completed.progress.pages_per_second, Some(2.0));
    assert_eq!(
        (
            completed.progress.in_flight_requests,
            completed.progress.downloaded_bytes,
            completed.progress.uploaded_bytes
        ),
        (0, 0, 0),
        "completed history reports zero telemetry per contract"
    );
    assert!(
        !db.update_run_progress(&run_id, 2, live_progress)
            .await
            .expect("stale progress after finish")
    );
    assert!(
        !db.finish_run_from_event(&run_id, 3, RunState::Failed, RunProgress::default(), at)
            .await
            .expect("late finish after terminal")
    );
    let still_completed = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(still_completed.state, RunState::Completed);
    assert_eq!(still_completed.progress.done, 4);
    assert_eq!(still_completed.last_event_seq, 2);
}

#[tokio::test]
async fn pause_reason_authority_and_resume_fencing_follow_contract() {
    let temp = TempDir::new("db-fence-resume");
    let (db, run_id) = seeded_run(&temp).await;
    let at = "2026-12-17T00:00:01.000Z";

    // Direct client pause records app_close; a later crawler paused event
    // carrying NULL/User must not replace it.
    let snapshot = RunSnapshot {
        state: RunState::Paused,
        pause_reason: Some(PauseReason::AppClose),
        error_summary: None,
        progress: progress(1),
        pending_verification: None,
    };
    db.sync_run_snapshot(&run_id, snapshot, at)
        .await
        .expect("app_close direct pause");
    assert!(
        db.update_run_state_from_event(
            &run_id,
            1,
            RunState::Paused,
            Some(PauseReason::User),
            None,
            at,
        )
        .await
        .expect("late user paused event")
    );
    let still_closed = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(still_closed.state, RunState::Paused);
    assert_eq!(still_closed.pause_reason, Some(PauseReason::AppClose));
    assert_eq!(still_closed.last_event_seq, 1);
    assert!(
        db.update_run_state_from_event(&run_id, 2, RunState::Paused, None, None, at)
            .await
            .expect("late null paused event")
    );
    let still_closed = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(still_closed.pause_reason, Some(PauseReason::AppClose));

    // Storage errors overwrite a user pause reason with a newer seq.
    let user_pause = RunSnapshot {
        state: RunState::Paused,
        pause_reason: Some(PauseReason::User),
        error_summary: None,
        progress: progress(1),
        pending_verification: None,
    };
    db.sync_run_snapshot(&run_id, user_pause.clone(), at)
        .await
        .expect("user direct pause");
    assert!(
        db.update_run_state_from_event(
            &run_id,
            3,
            RunState::Paused,
            Some(PauseReason::StorageError),
            Some("disk full"),
            at,
        )
        .await
        .expect("storage error event")
    );
    let storage_paused = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(storage_paused.state, RunState::Paused);
    assert_eq!(storage_paused.pause_reason, Some(PauseReason::StorageError));
    assert_eq!(storage_paused.error_summary.as_deref(), Some("disk full"));
    assert_eq!(storage_paused.last_event_seq, 3);

    // User pause reason is preserved against a new NULL/User paused event.
    db.sync_run_snapshot(&run_id, user_pause, at)
        .await
        .expect("user pause again");
    assert!(
        db.update_run_state_from_event(&run_id, 4, RunState::Paused, None, None, at)
            .await
            .expect("null paused event")
    );
    let user_paused = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(user_paused.pause_reason, Some(PauseReason::User));

    // Direct resume marks the row running without touching last_event_seq; a
    // stale pre-resume paused event below the fence and a reason-less/user
    // paused event above it are both ignored.
    assert!(
        db.mark_run_resumed(&run_id, at)
            .await
            .expect("direct resume")
    );
    let running = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(running.state, RunState::Running);
    assert_eq!(running.pause_reason, None);
    assert_eq!(running.last_event_seq, 4);
    assert!(
        !db.update_run_state_from_event(
            &run_id,
            4,
            RunState::Paused,
            Some(PauseReason::User),
            None,
            at,
        )
        .await
        .expect("lower-seq paused event")
    );
    assert!(
        !db.update_run_state_from_event(
            &run_id,
            3,
            RunState::Paused,
            Some(PauseReason::User),
            None,
            at,
        )
        .await
        .expect("older paused event after resume")
    );
    assert!(
        !db.update_run_state_from_event(&run_id, 4, RunState::Paused, None, None, at)
            .await
            .expect("equal-seq null paused event after resume")
    );
    let still_running = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(still_running.state, RunState::Running);
    assert_eq!(still_running.last_event_seq, 4);

    // Newer resumed state/progress events apply and advance the fence.
    assert!(
        db.update_run_state_from_event(&run_id, 5, RunState::Running, None, None, at)
            .await
            .expect("newer running event")
    );
    assert!(
        db.update_run_progress(&run_id, 6, progress(5))
            .await
            .expect("newer progress event")
    );
    let resumed = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(resumed.state, RunState::Running);
    assert_eq!(resumed.progress.done, 5);
    assert_eq!(resumed.last_event_seq, 6);

    // A storage-error paused event still pauses a running row.
    assert!(
        db.update_run_state_from_event(
            &run_id,
            7,
            RunState::Paused,
            Some(PauseReason::StorageError),
            Some("disk full"),
            at,
        )
        .await
        .expect("storage pause while running")
    );
    let paused = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::StorageError));

    // Progress and finish fencing.
    assert!(
        !db.update_run_progress(&run_id, 7, progress(99))
            .await
            .expect("stale progress")
    );
    assert!(
        !db.finish_run_from_event(&run_id, 7, RunState::Completed, progress(99), at)
            .await
            .expect("stale terminal finish")
    );
    assert!(
        db.finish_run_from_event(&run_id, 8, RunState::Completed, progress(5), at)
            .await
            .expect("newer finish")
    );
    let finished = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(finished.state, RunState::Completed);
    assert_eq!(finished.progress.done, 5);
    assert_eq!(finished.last_event_seq, 8);
}

#[tokio::test]
async fn verification_required_sets_awaiting_and_resolved_matches_pending_host() {
    let temp = TempDir::new("db-verification-mirror");
    let (db, run_id) = seeded_run(&temp).await;
    let at = "2026-12-17T00:00:01.000Z";
    assert!(
        db.update_run_state_from_event(&run_id, 1, RunState::Running, None, None, at)
            .await
            .expect("running event")
    );
    let pending = PendingVerification {
        host: "Mirror.Example.Test.".to_owned(),
        origin: "https://mirror.example.test".to_owned(),
        attempt: 1,
        reason: VerificationReason::Challenge,
    };
    assert!(
        db.update_run_verification_required(&run_id, 2, pending.clone())
            .await
            .expect("required event")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.state, RunState::AwaitingVerification);
    assert_eq!(stored.pause_reason, None);
    assert_eq!(stored.pending_verification, Some(pending.clone()));
    assert_eq!(stored.last_event_seq, 2);

    // A paused row that receives a newer VerificationRequired returns to
    // awaiting_verification with no pause reason.
    db.sync_run_snapshot(
        &run_id,
        RunSnapshot {
            state: RunState::Paused,
            pause_reason: Some(PauseReason::User),
            error_summary: None,
            progress: progress(0),
            pending_verification: Some(pending.clone()),
        },
        at,
    )
    .await
    .expect("paused snapshot");
    assert!(
        db.update_run_verification_required(&run_id, 3, pending.clone())
            .await
            .expect("required after pause")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.state, RunState::AwaitingVerification);
    assert_eq!(stored.pause_reason, None);
    assert_eq!(stored.pending_verification, Some(pending.clone()));
    assert_eq!(stored.last_event_seq, 3);

    // Stale and duplicate required events are ignored by the fence.
    assert!(
        !db.update_run_verification_required(&run_id, 3, pending.clone())
            .await
            .expect("stale required")
    );
    assert!(
        !db.update_run_verification_required(&run_id, 2, pending.clone())
            .await
            .expect("older required")
    );

    // A non-failed resolution for another host advances the fence but does
    // not clear the single pending record belonging to Mirror.Example.Test.
    assert!(
        db.update_run_verification_resolved(
            &run_id,
            4,
            "other.example.test",
            VerificationOutcome::Resumed,
        )
        .await
        .expect("mismatched resolved")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.pending_verification, Some(pending.clone()));
    assert_eq!(stored.state, RunState::AwaitingVerification);
    assert_eq!(stored.last_event_seq, 4);

    // Matching host normalization (case/trailing dot) clears pending.
    assert!(
        db.update_run_verification_resolved(
            &run_id,
            5,
            "mirror.example.test",
            VerificationOutcome::Skipped,
        )
        .await
        .expect("matching resolved")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.pending_verification, None);
    assert_eq!(stored.last_event_seq, 5);

    // Failed keeps pending/attempt and advances the fence.
    assert!(
        db.update_run_verification_required(&run_id, 6, pending.clone())
            .await
            .expect("required before failure")
    );
    assert!(
        db.update_run_verification_resolved(
            &run_id,
            7,
            "mirror.example.test",
            VerificationOutcome::Failed,
        )
        .await
        .expect("failed resolution")
    );
    let stored = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(stored.pending_verification, Some(pending.clone()));
    assert_eq!(stored.state, RunState::AwaitingVerification);
    assert_eq!(stored.last_event_seq, 7);

    // Terminal state ignores a newer VerificationRequired and clears pending.
    assert!(
        db.update_run_state_from_event(&run_id, 8, RunState::CompletedWithErrors, None, None, at,)
            .await
            .expect("terminal event")
    );
    let terminal = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(terminal.state, RunState::CompletedWithErrors);
    assert_eq!(terminal.pending_verification, None);
    assert_eq!(terminal.last_event_seq, 8);
    assert!(
        !db.update_run_verification_required(&run_id, 9, pending)
            .await
            .expect("terminal required ignored")
    );
    let unchanged = db.get_run(&run_id).await.expect("get").expect("row");
    assert_eq!(unchanged.state, RunState::CompletedWithErrors);
    assert_eq!(unchanged.pending_verification, None);
    assert_eq!(unchanged.last_event_seq, 8);
}
