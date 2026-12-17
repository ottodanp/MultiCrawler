#![cfg(windows)]

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use multicrawler_client_lib::db::{AppDb, AppSettings, NewRunRecord};
use multicrawler_client_lib::error::CmdError;
use multicrawler_client_lib::manager::run_handle::{RunSummary, StartRunRequest};
use multicrawler_client_lib::manager::{FolderOpener, RunManager};
use multicrawler_client_lib::secrets::{
    MAX_COOKIE_HEADER_BYTES, MISSING_SECRET_CODE, SecretStore, site_profile_key,
};
use multicrawler_crawler::http::register_test_host_override;
use multicrawler_crawler::{CrawlRunSpec, JsMode, RequestGate, RunState};
use rusqlite::{Connection, params};
use support::{EventCapture, TempDir, TestServer, read_file_retrying_transient_locks, site_input};
use uuid::Uuid;

#[derive(Default)]
struct RecordingOpener;

impl FolderOpener for RecordingOpener {
    fn reveal(&self, _path: &Path) -> Result<(), CmdError> {
        Ok(())
    }
}

struct SecretFixture {
    manager: RunManager,
    db_path: PathBuf,
    local_data_root: PathBuf,
    output_root: PathBuf,
}

async fn setup_secret_manager(temp: &TempDir) -> SecretFixture {
    let db_path = temp.join("app-data").join("app.db");
    let output_root = temp.join("outputs");
    let local_data_root = temp.join("local-app-data");
    let db = AppDb::open(&db_path).expect("open app db");
    db.set_app_settings(AppSettings {
        output_root: output_root.to_string_lossy().into_owned(),
        global_concurrency: 8,
    })
    .await
    .expect("settings");
    let manager = RunManager::new_with_local_data(
        db,
        RequestGate::new(8),
        Arc::new(RecordingOpener) as Arc<dyn FolderOpener>,
        local_data_root.clone(),
    );
    SecretFixture {
        manager,
        db_path,
        local_data_root,
        output_root,
    }
}

fn http_site(name: &str, host: &str, port: u16) -> multicrawler_client_lib::db::SiteInput {
    let mut site = site_input(name, &format!("http://{host}:{port}/"));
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

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn assert_tree_lacks(path: &Path, needle: &[u8], label: &str) {
    if !path.exists() {
        return;
    }
    let metadata = fs::symlink_metadata(path).expect("metadata");
    if metadata.is_file() {
        let bytes = read_file_retrying_transient_locks(path, "read file for canary scan");
        assert!(
            !contains_bytes(&bytes, needle),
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

fn assert_app_db_lacks(db_path: &Path, needle: &[u8]) {
    let parent = db_path.parent().expect("app db parent");
    for entry in fs::read_dir(parent).expect("read app data dir") {
        let path = entry.expect("entry").path();
        if path.is_file() {
            let bytes =
                read_file_retrying_transient_locks(&path, "read app data file for canary scan");
            assert!(
                !contains_bytes(&bytes, needle),
                "canary leaked into app data file {}",
                path.display()
            );
        }
    }
}

#[test]
fn raw_canary_reader_retries_windows_share_lock_and_releases_handles() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::Barrier;
    use std::thread;

    let temp = TempDir::new("retry-lock-read");
    let path = temp.join("locked.sqlite-wal");
    fs::write(&path, b"CANARY-RETRY-PAYLOAD").expect("write lock fixture");
    let locked = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&path)
        .expect("open exclusive-share lock fixture");
    let direct_error = fs::read(&path).expect_err("exclusive share lock must block direct reads");
    assert!(
        direct_error.kind() == std::io::ErrorKind::PermissionDenied
            || matches!(direct_error.raw_os_error(), Some(32) | Some(33)),
        "expected transient Windows lock error, got {direct_error:?}"
    );
    let barrier = Arc::new(Barrier::new(2));
    let reader_path = path.clone();
    let reader_barrier = Arc::clone(&barrier);
    let reader = thread::spawn(move || {
        reader_barrier.wait();
        support::read_file_retrying_transient_locks(&reader_path, "read locked canary fixture")
    });
    barrier.wait();
    thread::sleep(Duration::from_millis(60));
    drop(locked);
    let bytes = reader
        .join()
        .expect("locked reader must succeed after lock release");
    assert_eq!(bytes, b"CANARY-RETRY-PAYLOAD");
    fs::remove_file(&path).expect("helper must not retain file handles");
}

#[tokio::test]
async fn dpapi_roundtrip_is_exact_atomic_and_never_stores_plaintext() {
    let temp = TempDir::new("dpapi-roundtrip");
    let fixture = setup_secret_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Roundtrip Site",
            "https://roundtrip.example.test/",
        ))
        .await
        .expect("save site");
    let initial = manager
        .get_session_status(&site.site_id)
        .await
        .expect("initial status");
    assert_eq!(
        serde_json::to_value(&initial).expect("SessionStatus JSON"),
        serde_json::json!({
            "cookie_header_present": false,
            "cookie_header_length": 0,
            "profile_exists": false,
        })
    );

    let canary = format!(
        "sid=alpha; csrf=CANARY-DPAPI-{}; theme=dark",
        Uuid::now_v7()
    );
    let stored = manager
        .set_cookie_header(&site.site_id, &format!("  {canary}  "))
        .await
        .expect("set cookie header");
    assert!(stored.cookie_header_present);
    assert_eq!(stored.cookie_header_length as usize, canary.len());
    assert!(!stored.profile_exists);
    let status = manager
        .get_session_status(&site.site_id)
        .await
        .expect("status after set");
    assert_eq!(status, stored);
    assert_eq!(
        manager
            .secrets()
            .read_cookie_header(&site.site_id)
            .expect("decrypt"),
        Some(canary.clone())
    );
    let serialized_status = serde_json::to_string(&status).expect("serialize status");
    assert!(!serialized_status.contains("CANARY"));
    assert!(!serialized_status.contains("sid="));

    let cookies_dir = manager.secrets().cookies_dir();
    let blob_path = cookies_dir.join(format!("{}.dpapi", site.site_id));
    assert!(blob_path.is_file());
    let blob = fs::read(&blob_path).expect("read blob");
    assert!(!contains_bytes(&blob, canary.as_bytes()));
    assert!(!contains_bytes(&blob, b"sid=alpha"));
    assert!(!contains_bytes(&blob, b"CSRF"));
    let files: Vec<String> = fs::read_dir(&cookies_dir)
        .expect("read cookies dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(files, vec![format!("{}.dpapi", site.site_id)]);

    // Overwrite replaces the single blob atomically without temp leftovers.
    let second = format!("sid=beta; csrf=CANARY-SECOND-{}", Uuid::now_v7());
    let overwritten = manager
        .set_cookie_header(&site.site_id, &second)
        .await
        .expect("overwrite header");
    assert_eq!(overwritten.cookie_header_length as usize, second.len());
    assert_eq!(
        manager
            .secrets()
            .read_cookie_header(&site.site_id)
            .expect("decrypt second"),
        Some(second.clone())
    );
    let overwritten_blob = fs::read(&blob_path).expect("read overwritten blob");
    assert!(!contains_bytes(&overwritten_blob, second.as_bytes()));
    assert!(!overwritten_blob.is_empty());
    let files_after: Vec<String> = fs::read_dir(&cookies_dir)
        .expect("read cookies dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(files_after.len(), 1);

    // Corrupt blobs report a typed missing-secret error, never crash startup,
    // and allow Replace or Clear recovery.
    fs::write(&blob_path, b"corrupt-not-dpapi").expect("corrupt blob");
    let error = manager
        .get_session_status(&site.site_id)
        .await
        .expect_err("corrupt blob status error");
    assert_eq!(error.code, MISSING_SECRET_CODE);
    assert_eq!(error.field.as_deref(), Some("cookie_header"));
    assert!(!error.message.contains(&second));
    assert!(!error.message.contains("CANARY"));
    let read_error = manager
        .secrets()
        .read_cookie_header(&site.site_id)
        .expect_err("corrupt blob read error");
    assert_eq!(read_error.code, MISSING_SECRET_CODE);

    let third = format!("sid=gamma; token=CANARY-THIRD-{}", Uuid::now_v7());
    let replaced = manager
        .set_cookie_header(&site.site_id, &third)
        .await
        .expect("replace corrupt blob");
    assert!(replaced.cookie_header_present);
    assert_eq!(
        manager
            .secrets()
            .read_cookie_header(&site.site_id)
            .expect("decrypt replaced"),
        Some(third)
    );
    fs::write(&blob_path, b"corrupt-again").expect("corrupt blob again");
    let cleared = manager
        .clear_cookie_header(&site.site_id)
        .await
        .expect("clear corrupt blob");
    assert_eq!(
        cleared,
        manager
            .get_session_status(&site.site_id)
            .await
            .expect("status after clear")
    );
    assert!(!cleared.cookie_header_present);
    assert_eq!(cleared.cookie_header_length, 0);
    assert!(!blob_path.exists());
    let cleared_again = manager
        .clear_cookie_header(&site.site_id)
        .await
        .expect("idempotent clear");
    assert_eq!(cleared_again, cleared);
}

#[tokio::test]
async fn session_validation_rejects_bad_ids_and_headers_before_composing_paths() {
    let temp = TempDir::new("dpapi-validation");
    let fixture = setup_secret_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Validation Site",
            "https://validate.example.test/",
        ))
        .await
        .expect("save site");
    let uppercase_id = site.site_id.to_uppercase();
    let uuid_v4 = Uuid::now_v7().to_string();
    // Force a non-v7 version nibble in a valid UUID shape.
    let uuid_v4 = format!("{}4{}", &uuid_v4[..14], &uuid_v4[15..]);
    let simple_uuid = site.site_id.replace('-', "");
    for bad_id in [
        "",
        "   ",
        "../escape",
        "not-a-uuid",
        uuid_v4.as_str(),
        uppercase_id.as_str(),
        simple_uuid.as_str(),
    ] {
        for result in [
            manager
                .set_cookie_header(bad_id, "sid=CANARY-BAD-ID")
                .await
                .map(|_| ()),
            manager.clear_cookie_header(bad_id).await.map(|_| ()),
            manager.get_session_status(bad_id).await.map(|_| ()),
        ] {
            let error = result.expect_err("malformed site_id rejected");
            assert_eq!(error.code, "validation_error");
            assert_eq!(error.field.as_deref(), Some("site_id"));
            assert!(!error.message.contains("CANARY"));
        }
    }
    assert!(
        !fixture.local_data_root.join("secrets").exists(),
        "malformed IDs must be rejected before composing secret paths"
    );
    let unknown_id = Uuid::now_v7().to_string();
    for result in [
        manager
            .set_cookie_header(&unknown_id, "sid=valid")
            .await
            .map(|_| ()),
        manager.clear_cookie_header(&unknown_id).await.map(|_| ()),
        manager.get_session_status(&unknown_id).await.map(|_| ()),
    ] {
        let error = result.expect_err("unknown site_id rejected");
        assert_eq!(error.code, "not_found");
        assert_eq!(error.field.as_deref(), Some("site_id"));
    }
    assert!(!fixture.local_data_root.join("secrets").exists());

    let overlong = format!("sid={}", "a".repeat(MAX_COOKIE_HEADER_BYTES));
    for bad_header in [
        "".to_owned(),
        "   ".to_owned(),
        "sid=one\r\nX-Injected: yes".to_owned(),
        "sid=one\nX-Injected: yes".to_owned(),
        "sid=one\0two".to_owned(),
        "sid=one\ttwo".to_owned(),
        "sid=one\u{7f}two".to_owned(),
        "sid=CANARY-CONTROL\r\n".to_owned(),
        overlong,
    ] {
        let error = manager
            .set_cookie_header(&site.site_id, &bad_header)
            .await
            .expect_err("invalid cookie header rejected");
        assert_eq!(error.code, "validation_error");
        assert_eq!(error.field.as_deref(), Some("cookie_header"));
        assert!(!error.message.contains("CANARY"));
        assert!(!error.message.contains("a".repeat(100).as_str()));
    }
    let cookies_dir = manager.secrets().cookies_dir();
    assert!(
        !cookies_dir.exists()
            || fs::read_dir(&cookies_dir)
                .expect("cookies dir")
                .next()
                .is_none(),
        "rejected headers must not create any blob"
    );

    // Exact byte bound is accepted and length reports bytes.
    let boundary = "b".repeat(MAX_COOKIE_HEADER_BYTES);
    let status = manager
        .set_cookie_header(&site.site_id, &boundary)
        .await
        .expect("boundary header accepted");
    assert_eq!(
        status.cookie_header_length as usize,
        MAX_COOKIE_HEADER_BYTES
    );
    assert_eq!(
        manager
            .secrets()
            .read_cookie_header(&site.site_id)
            .expect("decrypt boundary"),
        Some(boundary)
    );
}

#[tokio::test]
async fn imported_header_reaches_server_in_memory_and_canary_never_leaks() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.canaryheader.test";
    override_hosts(&server, &[host]);
    server.set_page(host, "/", "<html>canary page</html>");
    let temp = TempDir::new("dpapi-canary");
    let fixture = setup_secret_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(http_site("Canary Site", host, port))
        .await
        .expect("save site");
    let canary = format!(
        "session=CANARY_START_{}; theme=dark",
        Uuid::now_v7().simple()
    );
    manager
        .set_cookie_header(&site.site_id, &canary)
        .await
        .expect("set cookie header");
    let profile_dir = manager
        .secrets()
        .profile_dir_for_domain(&site.registrable_domain);
    fs::create_dir_all(&profile_dir).expect("profile dir");
    let profile_placeholder = profile_dir.join("Cookies");
    fs::write(&profile_placeholder, b"placeholder-profile-content").expect("profile placeholder");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let finished = wait_for_terminal(manager, &started.run.run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    let cookies = server.header_values(host, "cookie");
    assert!(
        cookies.iter().any(|value| value == &canary),
        "crawler must receive decrypted header in memory: {cookies:?}"
    );
    let events = collect_until(
        &capture,
        |events| events.iter().any(|event| event["type"] == "run_finished"),
        "run_finished event",
    )
    .await;
    let event_text = serde_json::to_string(&events).expect("events JSON");
    assert!(!event_text.contains("CANARY_START"));
    assert!(!event_text.contains("session="));
    assert_app_db_lacks(&fixture.db_path, canary.as_bytes());
    assert_app_db_lacks(&fixture.db_path, b"CANARY_START");
    assert_tree_lacks(
        Path::new(&finished.output_dir),
        canary.as_bytes(),
        "run output",
    );
    assert_tree_lacks(
        Path::new(&finished.output_dir),
        b"CANARY_START",
        "run output",
    );
    assert_tree_lacks(
        &fixture.local_data_root,
        b"CANARY_START",
        "local data root and browser profile",
    );
    assert_eq!(
        fs::read(&profile_placeholder).expect("profile placeholder readable"),
        b"placeholder-profile-content",
        "imported Cookie header must never be written to the browser profile"
    );

    let status_text = serde_json::to_string(
        &manager
            .get_session_status(&site.site_id)
            .await
            .expect("status"),
    )
    .expect("status JSON");
    assert!(!status_text.contains("CANARY_START"));
    let terminal_error = manager
        .resume_run(&started.run.run_id)
        .await
        .expect_err("terminal run cannot resume");
    assert!(!terminal_error.message.contains("CANARY_START"));
    let validation_error = manager
        .set_cookie_header(&site.site_id, "bad=CANARY_START\r\n")
        .await
        .expect_err("invalid header");
    assert!(!validation_error.message.contains("CANARY_START"));
    let _ = &fixture.output_root;
}

#[tokio::test]
async fn resume_after_crash_decrypts_stored_secret_for_fresh_store_run() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.resumesecret.test";
    override_hosts(&server, &[host]);
    server.set_page(host, "/", "<html>resume secret</html>");
    let temp = TempDir::new("dpapi-resume");
    let fixture = setup_secret_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(http_site("Resume Secret Site", host, port))
        .await
        .expect("save site");
    let canary = format!("resume=CANARY_RESUME_{}", Uuid::now_v7().simple());
    manager
        .set_cookie_header(&site.site_id, &canary)
        .await
        .expect("set cookie header");
    let spec = CrawlRunSpec {
        root_url: format!("http://{host}:{port}/"),
        js_mode: JsMode::Never,
        ..CrawlRunSpec::default()
    };
    let config = spec.snapshot().expect("config");
    let run_id = Uuid::now_v7().to_string();
    let batch_id = Uuid::now_v7().to_string();
    let run_dir = temp.join("resume-run");
    fs::create_dir_all(&run_dir).expect("run dir");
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
        .expect("insert run row");
    let connection = Connection::open(&fixture.db_path).expect("open app db raw");
    connection
        .execute(
            "UPDATE runs SET state = 'running', started_at = '2026-12-17T00:00:01.000Z' WHERE run_id = ?1",
            params![run_id],
        )
        .expect("simulate stale running row");
    drop(connection);
    let db = AppDb::open(&fixture.db_path).expect("reopen app db");
    let reloaded = RunManager::bootstrap_with_local_data(
        db,
        Arc::new(RecordingOpener) as Arc<dyn FolderOpener>,
        fixture.local_data_root.clone(),
    )
    .expect("reload manager");
    assert_eq!(
        reloaded.get_run(&run_id).await.expect("reconciled").state,
        RunState::Interrupted
    );
    let (capture, channel) = EventCapture::new();
    reloaded.subscribe_events(channel);
    let resumed = reloaded.resume_run(&run_id).await.expect("resume");
    assert!(matches!(
        resumed.state,
        RunState::Queued | RunState::Running
    ));
    let finished = wait_for_terminal(&reloaded, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    let cookies = server.header_values(host, "cookie");
    assert!(
        cookies.iter().any(|value| value == &canary),
        "resume must pass decrypted secret in memory: {cookies:?}"
    );
    let events = collect_until(
        &capture,
        |events| {
            events
                .iter()
                .any(|event| event["type"] == "run_finished" && event["run_id"] == run_id)
        },
        "resume run_finished",
    )
    .await;
    assert!(
        !serde_json::to_string(&events)
            .expect("events")
            .contains("CANARY_RESUME")
    );
    assert_app_db_lacks(&fixture.db_path, b"CANARY_RESUME");
    assert_tree_lacks(&run_dir, b"CANARY_RESUME", "resumed run output");
}

#[tokio::test]
async fn profile_path_key_matches_crawler_and_site_delete_cleans_secret_and_profile_only_when_safe()
{
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "one.profiledelete.test";
    override_hosts(&server, &[host]);
    server.set_page_with_delay(host, "/", "<html>slow</html>", Duration::from_millis(1200));
    let temp = TempDir::new("dpapi-profile");
    let fixture = setup_secret_manager(&temp).await;
    let manager = &fixture.manager;

    let site = manager
        .db()
        .save_site(http_site("Profile Site", host, port))
        .await
        .expect("save site");
    let localhost_site = manager
        .db()
        .save_site(site_input("Localhost Site", "http://localhost/"))
        .await
        .expect("save localhost site");
    let ip_site = manager
        .db()
        .save_site(site_input("IP Site", "http://127.0.0.1/"))
        .await
        .expect("save ip site");
    for saved in [&site, &localhost_site, &ip_site] {
        let expected_key =
            multicrawler_crawler::browser::browser_site_key(&saved.registrable_domain);
        assert_eq!(
            site_profile_key(&saved.registrable_domain),
            expected_key,
            "client site key must align with crawler profile key for {}",
            saved.registrable_domain
        );
        let expected_path = fixture
            .local_data_root
            .join("browser-profiles")
            .join(&expected_key);
        let store = SecretStore::new(fixture.local_data_root.clone());
        assert_eq!(
            store.profile_dir_for_domain(&saved.registrable_domain),
            expected_path
        );
    }

    // profile_exists reflects the crawler-identical profile directory.
    let profile_dir = manager
        .secrets()
        .profile_dir_for_domain(&site.registrable_domain);
    fs::create_dir_all(&profile_dir).expect("create profile dir");
    fs::write(profile_dir.join("Cookies"), b"placeholder").expect("write profile file");
    manager
        .set_cookie_header(&site.site_id, "sid=CANARY-PROFILE")
        .await
        .expect("set header");
    let status = manager
        .get_session_status(&site.site_id)
        .await
        .expect("status");
    assert!(status.profile_exists);
    assert!(status.cookie_header_present);
    let cleared = manager
        .clear_cookie_header(&site.site_id)
        .await
        .expect("clear");
    assert!(!cleared.cookie_header_present);
    assert!(cleared.profile_exists, "clear header must keep profile");
    assert!(profile_dir.is_dir());

    // Active run blocks site deletion and keeps both secret and profile.
    manager
        .set_cookie_header(&site.site_id, "sid=CANARY-ACTIVE")
        .await
        .expect("set header again");
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start active run");
    let rejected = manager
        .delete_site(&site.site_id)
        .await
        .expect_err("active site delete rejected");
    assert_eq!(rejected.code, "site_in_use");
    assert!(
        manager
            .secrets()
            .cookies_dir()
            .join(format!("{}.dpapi", site.site_id))
            .is_file()
    );
    assert!(profile_dir.is_dir());
    let _ = server.requests_for_host(host);
    let _ = wait_or_cancel(manager, &started.run.run_id).await;
    let db = AppDb::open(&fixture.db_path).expect("reopen app db");
    let manager = RunManager::bootstrap_with_local_data(
        db,
        Arc::new(RecordingOpener) as Arc<dyn FolderOpener>,
        fixture.local_data_root.clone(),
    )
    .expect("reload manager");
    // After terminal, delete clears blob and contained profile directory.
    manager
        .delete_site(&site.site_id)
        .await
        .expect("delete terminal site");
    assert!(
        !manager
            .secrets()
            .cookies_dir()
            .join(format!("{}.dpapi", site.site_id))
            .exists()
    );
    assert!(!profile_dir.exists());
    assert_eq!(
        manager
            .get_session_status(&site.site_id)
            .await
            .expect_err("deleted site")
            .code,
        "not_found"
    );
    assert!(
        manager
            .db()
            .get_site(&site.site_id)
            .await
            .expect("get")
            .is_none()
    );
    assert!(fixture.output_root.exists());
}

async fn wait_or_cancel(manager: &RunManager, run_id: &str) -> RunSummary {
    let summary = manager.get_run(run_id).await.expect("get_run");
    if summary.state.is_terminal() {
        return summary;
    }
    manager.cancel_run(run_id).await.expect("cancel cleanup")
}

#[tokio::test]
async fn profile_cleanup_does_not_follow_junction_outside_local_data() {
    let temp = TempDir::new("dpapi-junction");
    let fixture = setup_secret_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Junction Site",
            "https://junction.example.test/",
        ))
        .await
        .expect("save site");
    let profile_dir = manager
        .secrets()
        .profile_dir_for_domain(&site.registrable_domain);
    let profile_root = manager.secrets().profiles_root();
    fs::create_dir_all(&profile_root).expect("profile root");
    let outside = temp.join("outside-profile-target");
    fs::create_dir_all(&outside).expect("outside dir");
    fs::write(outside.join("outside.txt"), b"must survive").expect("outside file");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&profile_dir)
        .arg(&outside)
        .status()
        .expect("run mklink");
    if !status.success() {
        return;
    }
    manager
        .set_cookie_header(&site.site_id, "sid=CANARY-JUNCTION")
        .await
        .expect("set header");
    let result = manager.delete_site(&site.site_id).await;
    assert!(
        result.is_ok()
            || result
                .as_ref()
                .is_err_and(|error| error.code == "storage_error"),
        "unexpected delete result: {result:?}"
    );
    assert!(
        outside.join("outside.txt").is_file(),
        "cleanup must never delete through a reparse point"
    );
    assert!(
        !manager
            .secrets()
            .cookies_dir()
            .join(format!("{}.dpapi", site.site_id))
            .exists()
    );
}

#[tokio::test]
async fn secret_storage_rejects_junctioned_cookies_directory_for_read_write_and_clear() {
    let temp = TempDir::new("dpapi-secret-junction");
    let fixture = setup_secret_manager(&temp).await;
    let manager = &fixture.manager;
    let site = manager
        .db()
        .save_site(site_input(
            "Secret Junction Site",
            "https://secretjunction.example.test/",
        ))
        .await
        .expect("save site");
    manager
        .set_cookie_header(&site.site_id, "sid=CANARY-JUNCTION-STORAGE")
        .await
        .expect("seed valid blob");
    let cookies_dir = manager.secrets().cookies_dir();
    let blob_name = format!("{}.dpapi", site.site_id);
    let valid_blob = fs::read(cookies_dir.join(&blob_name)).expect("read valid blob");
    fs::remove_dir_all(&cookies_dir).expect("remove cookies dir");
    let outside = temp.join("outside-cookies");
    fs::create_dir_all(&outside).expect("outside cookies dir");
    fs::write(outside.join(&blob_name), &valid_blob).expect("copy blob outside");
    let secrets_dir = fixture.local_data_root.join("secrets");
    fs::create_dir_all(&secrets_dir).expect("secrets dir");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&cookies_dir)
        .arg(&outside)
        .status()
        .expect("run mklink");
    if !status.success() {
        return;
    }
    let status_error = manager
        .get_session_status(&site.site_id)
        .await
        .expect_err("read must reject junctioned cookies dir");
    assert_eq!(status_error.code, "storage_error", "{status_error:?}");
    let read_error = manager
        .secrets()
        .read_cookie_header(&site.site_id)
        .expect_err("decrypt must reject junctioned cookies dir");
    assert_eq!(read_error.code, "storage_error", "{read_error:?}");
    let clear_error = manager
        .clear_cookie_header(&site.site_id)
        .await
        .expect_err("clear must reject junctioned cookies dir");
    assert_eq!(clear_error.code, "storage_error", "{clear_error:?}");
    assert_eq!(
        fs::read(outside.join(&blob_name)).expect("outside blob still present"),
        valid_blob
    );
    let write_error = manager
        .set_cookie_header(&site.site_id, "sid=REPLACEMENT")
        .await
        .expect_err("write must reject junctioned cookies dir");
    assert_eq!(write_error.code, "storage_error", "{write_error:?}");
    assert_eq!(
        fs::read(outside.join(&blob_name)).expect("outside blob unchanged"),
        valid_blob
    );
}

#[tokio::test]
async fn secret_storage_rejects_junctioned_local_data_root() {
    let temp = TempDir::new("dpapi-root-junction");
    let outside = temp.join("outside-root");
    fs::create_dir_all(&outside).expect("outside root");
    fs::write(outside.join("marker.txt"), b"outside marker").expect("outside marker");
    let junction_root = temp.join("junction-root");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction_root)
        .arg(&outside)
        .status()
        .expect("run mklink");
    if !status.success() {
        return;
    }
    let db_path = temp.join("app-data").join("app.db");
    let db = AppDb::open(&db_path).expect("open app db");
    db.set_app_settings(AppSettings {
        output_root: temp.join("outputs").to_string_lossy().into_owned(),
        global_concurrency: 8,
    })
    .await
    .expect("settings");
    let manager = RunManager::new_with_local_data(
        db,
        RequestGate::new(8),
        Arc::new(RecordingOpener) as Arc<dyn FolderOpener>,
        junction_root,
    );
    let site = manager
        .db()
        .save_site(site_input(
            "Root Junction Site",
            "https://rootjunction.example.test/",
        ))
        .await
        .expect("save site");
    let write_error = manager
        .set_cookie_header(&site.site_id, "sid=CANARY-ROOT-JUNCTION")
        .await
        .expect_err("junctioned local data root rejects writes");
    assert_eq!(write_error.code, "storage_error", "{write_error:?}");
    let status_error = manager
        .get_session_status(&site.site_id)
        .await
        .expect_err("junctioned local data root rejects reads");
    assert_eq!(status_error.code, "storage_error", "{status_error:?}");
    let read_error = manager
        .secrets()
        .read_cookie_header(&site.site_id)
        .expect_err("junctioned local data root rejects decrypt reads");
    assert_eq!(read_error.code, "storage_error", "{read_error:?}");
    let clear_error = manager
        .clear_cookie_header(&site.site_id)
        .await
        .expect_err("junctioned local data root rejects clears");
    assert_eq!(clear_error.code, "storage_error", "{clear_error:?}");
    assert!(!outside.join("secrets").exists());
    assert!(!outside.join("browser-profiles").exists());
    assert_eq!(
        fs::read(outside.join("marker.txt")).expect("outside marker intact"),
        b"outside marker"
    );
}

#[tokio::test]
async fn secret_storage_rejects_junctioned_secrets_root_for_read_write_and_clear() {
    let temp = TempDir::new("dpapi-secrets-root-junction");
    let fixture = setup_secret_manager(&temp).await;
    let manager = &fixture.manager;
    let outside = temp.join("outside-secrets-root");
    fs::create_dir_all(&outside).expect("outside secrets root");
    fs::write(outside.join("marker.txt"), b"outside secrets marker").expect("outside marker");
    fs::create_dir_all(&fixture.local_data_root).expect("local data root");
    let secrets_dir = fixture.local_data_root.join("secrets");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&secrets_dir)
        .arg(&outside)
        .status()
        .expect("run mklink");
    if !status.success() {
        return;
    }
    let site = manager
        .db()
        .save_site(site_input(
            "Secrets Root Junction Site",
            "https://secretsrootjunction.example.test/",
        ))
        .await
        .expect("save site");
    let write_error = manager
        .set_cookie_header(&site.site_id, "sid=CANARY-SECRETS-ROOT-JUNCTION")
        .await
        .expect_err("junctioned secrets root rejects writes");
    assert_eq!(write_error.code, "storage_error", "{write_error:?}");
    let status_error = manager
        .get_session_status(&site.site_id)
        .await
        .expect_err("junctioned secrets root rejects reads");
    assert_eq!(status_error.code, "storage_error", "{status_error:?}");
    let read_error = manager
        .secrets()
        .read_cookie_header(&site.site_id)
        .expect_err("junctioned secrets root rejects decrypt reads");
    assert_eq!(read_error.code, "storage_error", "{read_error:?}");
    let clear_error = manager
        .clear_cookie_header(&site.site_id)
        .await
        .expect_err("junctioned secrets root rejects clears");
    assert_eq!(clear_error.code, "storage_error", "{clear_error:?}");
    assert!(!outside.join("cookies").exists());
    assert!(!outside.join(format!("{}.dpapi", site.site_id)).exists());
    assert_eq!(
        fs::read(outside.join("marker.txt")).expect("outside marker intact"),
        b"outside secrets marker"
    );
}
