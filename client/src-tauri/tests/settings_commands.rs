mod support;

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use multicrawler_client_lib::db::{AppDb, AppSettings};
use multicrawler_client_lib::error::CmdError;
use multicrawler_client_lib::manager::settings::OutputRootChoice;
use multicrawler_client_lib::manager::{FolderOpener, OutputRootPicker, RunManager};
use rusqlite::Connection;
use serde_json::json;
use support::TempDir;

struct NoopOpener;

impl FolderOpener for NoopOpener {
    fn reveal(&self, _path: &Path) -> Result<(), CmdError> {
        Ok(())
    }
}

type PickerOutcome = Result<Option<PathBuf>, CmdError>;

struct FakePicker {
    outcomes: Mutex<VecDeque<PickerOutcome>>,
}

impl FakePicker {
    fn new(outcomes: impl IntoIterator<Item = PickerOutcome>) -> Self {
        Self {
            outcomes: Mutex::new(outcomes.into_iter().collect()),
        }
    }

    fn selected(path: &Path) -> Self {
        Self::new([Ok(Some(path.to_path_buf()))])
    }

    fn cancelled() -> Self {
        Self::new([Ok(None)])
    }
}

impl OutputRootPicker for FakePicker {
    fn pick_folder(&self) -> Result<Option<PathBuf>, CmdError> {
        self.outcomes
            .lock()
            .expect("picker lock")
            .pop_front()
            .expect("fake picker outcome configured")
    }
}

struct Fixture {
    manager: RunManager,
    db_path: PathBuf,
    local_data_root: PathBuf,
}

async fn setup(temp: &TempDir, saved_root: &Path, concurrency: u32) -> Fixture {
    let db_path = temp.join("app-data").join("app.db");
    let db = AppDb::open(&db_path).expect("open app db");
    db.set_app_settings(AppSettings {
        output_root: saved_root.to_string_lossy().into_owned(),
        global_concurrency: concurrency,
    })
    .await
    .expect("seed test settings");
    let local_data_root = temp.join("local-app-data");
    let manager = RunManager::bootstrap_with_local_data(
        db,
        Arc::new(NoopOpener) as Arc<dyn FolderOpener>,
        local_data_root.clone(),
    )
    .expect("bootstrap manager");
    Fixture {
        manager,
        db_path,
        local_data_root,
    }
}

fn canonical_string(path: &Path) -> String {
    fs::canonicalize(path)
        .expect("canonicalize existing path")
        .to_string_lossy()
        .into_owned()
}

fn settings(output_root: &Path, global_concurrency: u32) -> AppSettings {
    AppSettings {
        output_root: output_root.to_string_lossy().into_owned(),
        global_concurrency,
    }
}

#[tokio::test]
async fn save_app_settings_persists_and_updates_shared_gate_immediately() {
    let temp = TempDir::new("settings-save");
    let saved_root = temp.join("saved-root");
    fs::create_dir_all(&saved_root).expect("create saved root");
    let fixture = setup(&temp, &saved_root, 8).await;
    let manager = &fixture.manager;
    let canonical_saved = canonical_string(&saved_root);

    // Saved root canonical-equivalent spelling is accepted and stored canonically.
    let equivalent_spelling = saved_root.join(".");
    let saved = manager
        .save_app_settings(settings(&equivalent_spelling, 1))
        .await
        .expect("save saved root with concurrency 1");
    assert_eq!(saved.output_root, canonical_saved);
    assert_eq!(saved.global_concurrency, 1);
    assert_eq!(
        serde_json::to_value(&saved).expect("AppSettings JSON"),
        json!({
            "output_root": canonical_saved,
            "global_concurrency": 1,
        })
    );
    let roundtrip: AppSettings = serde_json::from_value(json!({
        "output_root": canonical_saved,
        "global_concurrency": 1,
    }))
    .expect("AppSettings deserialization");
    assert_eq!(roundtrip, saved);
    assert_eq!(
        manager.db().get_app_settings().await.expect("settings"),
        saved
    );

    // The shared gate immediately enforces the new limit for new acquisitions.
    let gate = manager.gate();
    let first_permit = tokio::time::timeout(Duration::from_secs(1), gate.acquire())
        .await
        .expect("first permit at limit 1");
    let waiter_gate = Arc::clone(&gate);
    let mut waiter = tokio::spawn(async move {
        let _permit = waiter_gate.acquire().await;
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(80), &mut waiter)
            .await
            .is_err(),
        "second acquisition must wait while gate limit is 1"
    );

    // Raising the limit admits waiting and new acquisitions without a restart.
    let raised = manager
        .save_app_settings(settings(&saved_root, 2))
        .await
        .expect("raise concurrency to 2");
    assert_eq!(raised.global_concurrency, 2);
    tokio::time::timeout(Duration::from_secs(2), &mut waiter)
        .await
        .expect("waiter resumed after raising limit")
        .expect("waiter task completed");
    drop(first_permit);

    // Upper boundary is accepted and persisted; reopening sees the same values.
    let upper = manager
        .save_app_settings(settings(&saved_root, 128))
        .await
        .expect("save concurrency 128");
    assert_eq!(upper.global_concurrency, 128);
    let reopened = AppDb::open(&fixture.db_path).expect("reopen app db");
    assert_eq!(
        reopened
            .get_app_settings()
            .await
            .expect("reopened settings"),
        upper
    );
}

#[tokio::test]
async fn pick_output_root_retains_canonical_choice_and_enables_later_save() {
    let temp = TempDir::new("settings-picker");
    let saved_root = temp.join("saved-root");
    let picked_root = temp.join("picked-root");
    fs::create_dir_all(&saved_root).expect("create saved root");
    fs::create_dir_all(&picked_root).expect("create picked root");
    let fixture = setup(&temp, &saved_root, 8).await;
    let manager = &fixture.manager;
    let canonical_picked = canonical_string(&picked_root);

    // The picker may return a non-canonical spelling; retention and response use canonical.
    let picker = FakePicker::selected(&picked_root.join("."));
    let choice = manager.pick_output_root(&picker).expect("pick output root");
    assert_eq!(
        choice,
        OutputRootChoice {
            path: Some(canonical_picked.clone())
        }
    );
    assert_eq!(
        serde_json::to_value(&choice).expect("choice JSON"),
        json!({ "path": canonical_picked })
    );

    // The retained directory was not written until save.
    assert_eq!(
        manager.db().get_app_settings().await.expect("settings"),
        settings(&saved_root, 8)
    );

    let saved = manager
        .save_app_settings(settings(&picked_root, 12))
        .await
        .expect("save picker-retained root");
    assert_eq!(saved.output_root, canonical_picked);
    assert_eq!(saved.global_concurrency, 12);
    assert_eq!(
        manager.db().get_app_settings().await.expect("settings"),
        saved
    );

    // Retained paths are in-memory only: a new manager accepts the root because
    // it is now the saved root, without relying on the previous retention set.
    drop(fixture.manager);
    let db = AppDb::open(&fixture.db_path).expect("reopen app db");
    let reloaded = RunManager::bootstrap_with_local_data(
        db,
        Arc::new(NoopOpener) as Arc<dyn FolderOpener>,
        fixture.local_data_root,
    )
    .expect("reload manager");
    let resaved = reloaded
        .save_app_settings(settings(&picked_root, 4))
        .await
        .expect("saved root accepted after restart");
    assert_eq!(resaved.output_root, canonical_picked);
    assert_eq!(resaved.global_concurrency, 4);
}

#[tokio::test]
async fn pick_output_root_cancel_and_invalid_selections_are_typed() {
    let temp = TempDir::new("settings-picker-invalid");
    let saved_root = temp.join("saved-root");
    let existing_unapproved = temp.join("existing-unapproved");
    fs::create_dir_all(&saved_root).expect("create saved root");
    fs::create_dir_all(&existing_unapproved).expect("create unapproved dir");
    let fixture = setup(&temp, &saved_root, 8).await;
    let manager = &fixture.manager;

    let cancelled = manager
        .pick_output_root(&FakePicker::cancelled())
        .expect("cancel returns choice");
    assert_eq!(cancelled, OutputRootChoice { path: None });
    assert_eq!(
        serde_json::to_value(&cancelled).expect("cancel JSON"),
        json!({ "path": null })
    );
    assert_eq!(
        manager.db().get_app_settings().await.expect("settings"),
        settings(&saved_root, 8)
    );

    for invalid in [
        PathBuf::from("relative/output"),
        temp.join("missing-output"),
        saved_root.join("not-a-directory.txt"),
    ] {
        if invalid.ends_with("not-a-directory.txt") {
            fs::write(&invalid, b"file").expect("create file selection");
        }
        let error = manager
            .pick_output_root(&FakePicker::selected(&invalid))
            .expect_err("invalid picker selection rejected");
        assert_eq!(error.code, "validation_error");
        assert_eq!(error.field.as_deref(), Some("output_root"));
    }

    // A cancelled picker retains nothing and does not approve arbitrary dirs.
    let error = manager
        .save_app_settings(settings(&existing_unapproved, 4))
        .await
        .expect_err("unapproved dir rejected");
    assert_eq!(error.code, "validation_error");
    assert_eq!(error.field.as_deref(), Some("output_root"));

    // Picker backend failures surface as typed command errors through the seam.
    let picker = FakePicker::new([Err(CmdError::new("dialog_failed", "picker unavailable"))]);
    let error = manager
        .pick_output_root(&picker)
        .expect_err("picker error propagated");
    assert_eq!(error.code, "dialog_failed");
    assert_eq!(error.field, None);
}

#[tokio::test]
async fn save_app_settings_rejects_invalid_roots_and_concurrency_without_writes() {
    let temp = TempDir::new("settings-reject");
    let saved_root = temp.join("saved-root");
    let unapproved = temp.join("unapproved");
    fs::create_dir_all(&saved_root).expect("create saved root");
    fs::create_dir_all(&unapproved).expect("create unapproved dir");
    let fixture = setup(&temp, &saved_root, 8).await;
    let manager = &fixture.manager;
    let initial = settings(&saved_root, 8);

    let invalid_roots = [
        ("relative/path".to_owned(), 1_u32),
        (String::new(), 1),
        (temp.join("missing-root").to_string_lossy().into_owned(), 1),
        (unapproved.to_string_lossy().into_owned(), 1),
    ];
    for (root, concurrency) in invalid_roots {
        let error = manager
            .save_app_settings(AppSettings {
                output_root: root,
                global_concurrency: concurrency,
            })
            .await
            .expect_err("invalid output root rejected");
        assert_eq!(error.code, "validation_error");
        assert_eq!(error.field.as_deref(), Some("output_root"));
        assert_eq!(
            manager.db().get_app_settings().await.expect("settings"),
            initial,
            "invalid save must not write settings"
        );
    }

    for concurrency in [0_u32, 129, u32::MAX] {
        let error = manager
            .save_app_settings(settings(&saved_root, concurrency))
            .await
            .expect_err("out-of-range concurrency rejected");
        assert_eq!(error.code, "validation_error");
        assert_eq!(error.field.as_deref(), Some("global_concurrency"));
        assert_eq!(
            manager.db().get_app_settings().await.expect("settings"),
            initial,
            "out-of-range concurrency must not write settings"
        );
    }

    // None of the rejected saves changed the shared gate limit (still 8),
    // including attempts that supplied a valid concurrency of 1.
    let gate = manager.gate();
    let p1 = tokio::time::timeout(Duration::from_secs(1), gate.acquire())
        .await
        .expect("permit 1");
    let p2 = tokio::time::timeout(Duration::from_secs(1), gate.acquire())
        .await
        .expect("permit 2");
    let p3 = tokio::time::timeout(Duration::from_millis(200), gate.acquire())
        .await
        .expect("gate must still admit acquisitions beyond a rejected concurrency 1 save");
    drop((p1, p2, p3));

    // A saved root that no longer exists is rejected even when it matches the stored path.
    let missing_saved = temp.join("missing-saved");
    let missing_temp = TempDir::new("settings-missing-saved");
    let missing_fixture = setup(&missing_temp, &missing_saved, 8).await;
    let error = missing_fixture
        .manager
        .save_app_settings(settings(&missing_saved, 4))
        .await
        .expect_err("missing saved root rejected");
    assert_eq!(error.code, "validation_error");
    assert_eq!(error.field.as_deref(), Some("output_root"));
    assert_eq!(
        missing_fixture
            .manager
            .db()
            .get_app_settings()
            .await
            .expect("settings"),
        settings(&missing_saved, 8)
    );
}

#[tokio::test]
async fn save_app_settings_rolls_back_failed_transaction_and_leaves_gate_unchanged() {
    let temp = TempDir::new("settings-transaction");
    let saved_root = temp.join("saved-root");
    let picked_root = temp.join("picked-root");
    fs::create_dir_all(&saved_root).expect("create saved root");
    fs::create_dir_all(&picked_root).expect("create picked root");
    let fixture = setup(&temp, &saved_root, 8).await;
    let manager = &fixture.manager;

    let baseline = manager
        .save_app_settings(settings(&saved_root, 3))
        .await
        .expect("save baseline concurrency 3");
    let retained = manager
        .pick_output_root(&FakePicker::selected(&picked_root))
        .expect("retain picked root");
    let canonical_picked = canonical_string(&picked_root);
    assert_eq!(retained.path.as_deref(), Some(canonical_picked.as_str()));

    // Force the second settings row write to fail after global_concurrency is written.
    {
        let raw = Connection::open(&fixture.db_path).expect("open raw app db");
        raw.busy_timeout(Duration::from_secs(2))
            .expect("busy timeout");
        raw.execute_batch(
            "CREATE TRIGGER fail_output_root_update
             BEFORE UPDATE OF value ON app_settings
             WHEN NEW.key = 'output_root'
             BEGIN
                 SELECT RAISE(ABORT, 'forced app settings write failure');
             END;",
        )
        .expect("create failing trigger");
    }

    let error = manager
        .save_app_settings(AppSettings {
            output_root: picked_root.to_string_lossy().into_owned(),
            global_concurrency: 5,
        })
        .await
        .expect_err("forced settings write failure surfaces");
    assert_eq!(error.code, "storage_error");
    assert_eq!(
        manager.db().get_app_settings().await.expect("settings"),
        baseline,
        "failed transaction must roll back both rows"
    );

    // The failed save must not have updated the gate from 3 to 5.
    let gate = manager.gate();
    let p1 = tokio::time::timeout(Duration::from_secs(1), gate.acquire())
        .await
        .expect("permit 1");
    let p2 = tokio::time::timeout(Duration::from_secs(1), gate.acquire())
        .await
        .expect("permit 2");
    let p3 = tokio::time::timeout(Duration::from_secs(1), gate.acquire())
        .await
        .expect("permit 3");
    assert!(
        tokio::time::timeout(Duration::from_millis(80), gate.acquire())
            .await
            .is_err(),
        "gate remains at the last committed limit of 3"
    );
    drop((p1, p2, p3));
}
