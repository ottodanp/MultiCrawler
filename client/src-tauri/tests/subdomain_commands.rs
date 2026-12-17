mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use multicrawler_client_lib::db::{AppDb, AppSettings, NewRunRecord};
use multicrawler_client_lib::error::CmdError;
use multicrawler_client_lib::manager::run_handle::{RunSummary, StartRunRequest};
use multicrawler_client_lib::manager::{FolderOpener, RunManager};
use multicrawler_crawler::http::register_test_host_override;
use multicrawler_crawler::{CrawlRunSpec, PauseReason, RequestGate, RunState};
use support::{EventCapture, TempDir, TestServer, site_input};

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

async fn setup_manager(temp: &TempDir) -> (RunManager, PathBuf) {
    let db_path = temp.join("app-data").join("app.db");
    let output_root = temp.join("outputs");
    let db = AppDb::open(&db_path).expect("open app db");
    db.set_app_settings(AppSettings {
        output_root: output_root.to_string_lossy().into_owned(),
        global_concurrency: 8,
    })
    .await
    .expect("set settings");
    let opener = Arc::new(RecordingOpener::default());
    let manager = RunManager::new_with_local_data(
        db,
        RequestGate::new(8),
        opener as Arc<dyn FolderOpener>,
        temp.join("local-app-data"),
    );
    (manager, db_path)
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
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

async fn wait_for_request(server: &TestServer, host: &str, path: &str, timeout: Duration) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if server
            .requests_for_host(host)
            .iter()
            .any(|recorded| recorded == path)
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {host}{path}; requests: {:?}",
            server.requests_for_host(host)
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn override_hosts(server: &TestServer, hosts: &[&str]) {
    for host in hosts {
        register_test_host_override(host, server.addr());
    }
}

#[tokio::test]
async fn subdomain_exclusion_and_link_queries_follow_contract() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let www = "www.subcmd.test";
    let blog = "blog.subcmd.test";
    let shop = "shop.subcmd.test";
    let outside = "https://outside.invalid/resource";
    override_hosts(&server, &[www, blog, shop]);
    let root = format!("http://{www}:{port}/");
    let blog_url = format!("http://{blog}:{port}/b");
    let shop_url = format!("http://{shop}:{port}/s");
    server.set_page(
        www,
        "/",
        &format!(
            r#"<html><body>
                <a href="{blog_url}">Blog</a>
                <a href="{shop_url}">Shop</a>
                <a href="{outside}">Outside</a>
            </body></html>"#
        ),
    );
    server.set_page_with_delay(
        blog,
        "/b",
        "<html>blog page</html>",
        Duration::from_millis(1200),
    );
    server.set_page(shop, "/s", "<html><a href=\"/more\">More</a></html>");
    server.set_page(shop, "/more", "<html>more</html>");

    let temp = TempDir::new("subcmd");
    let (manager, _db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input("Subdomain fixture", &root))
        .await
        .expect("save site");
    let (capture, channel) = EventCapture::new();
    manager.subscribe_events(channel);
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id,
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_request(&server, blog, "/b", Duration::from_secs(5)).await;

    let active = manager
        .list_run_subdomains(&run_id)
        .await
        .expect("live subdomains");
    let root_record = active
        .active
        .iter()
        .find(|record| record.host == www)
        .expect("root record");
    assert!(root_record.is_root);
    assert_eq!(root_record.discovered_urls, 1);
    assert_eq!(root_record.crawled_urls, 1);

    let root_error = manager
        .exclude_subdomain(&run_id, www)
        .await
        .expect_err("root host cannot be excluded");
    assert_eq!(root_error.field.as_deref(), Some("host"));

    let excluded_started = tokio::time::Instant::now();
    let excluded = manager
        .exclude_subdomain(&run_id, blog)
        .await
        .expect("exclude blog");
    assert!(
        excluded_started.elapsed() < Duration::from_millis(700),
        "exclusion must abort the in-flight blog request promptly"
    );
    assert_eq!(excluded.host, blog);
    assert!(!excluded.is_root);
    assert!(excluded.excluded_at.is_some());

    let final_run = wait_for_terminal(&manager, &run_id).await;
    assert_eq!(final_run.state, RunState::Completed);
    assert_eq!(final_run.progress.excluded, 1);
    assert!(server.requests_for_host(shop).contains(&"/more".to_owned()));

    let subdomains = manager
        .list_run_subdomains(&run_id)
        .await
        .expect("completed subdomains");
    assert!(subdomains.active.iter().any(|record| record.host == www));
    assert!(!subdomains.active.iter().any(|record| record.host == blog));
    let excluded_record = subdomains
        .excluded
        .iter()
        .find(|record| record.host == blog)
        .expect("blog in excluded list");
    assert!(excluded_record.excluded_at.is_some());

    let internal = manager
        .list_run_links(&run_id, "internal", None, None, Some(1))
        .await
        .expect("internal first page");
    assert_eq!(internal.items.len(), 1);
    assert!(internal.next_cursor.is_some());
    let next_cursor = internal.next_cursor.clone().expect("cursor");
    let internal_second = manager
        .list_run_links(&run_id, "internal", None, Some(&next_cursor), Some(10))
        .await
        .expect("internal second page");
    assert_eq!(internal_second.items.len(), 1);
    assert_eq!(internal_second.next_cursor, None);
    let all_internal: Vec<_> = internal
        .items
        .iter()
        .chain(internal_second.items.iter())
        .collect();
    assert!(all_internal.iter().any(|row| {
        row.source_url == root
            && row.target_url == shop_url
            && row.kind == multicrawler_crawler::LinkKind::Link
    }));
    assert!(
        all_internal
            .iter()
            .any(|row| row.target_url.ends_with("/more"))
    );

    let searched = manager
        .list_run_links(&run_id, "internal", Some("More"), None, Some(10))
        .await
        .expect("search links");
    assert_eq!(searched.items.len(), 1);
    assert!(searched.items[0].target_url.ends_with("/more"));

    let external = manager
        .list_run_links(&run_id, "external", None, None, None)
        .await
        .expect("external links");
    assert_eq!(external.items.len(), 1);
    assert_eq!(external.items[0].target_url, outside);
    assert_eq!(external.items[0].source_url, root);

    let excluded_links = manager
        .list_run_links(&run_id, "excluded", None, None, None)
        .await
        .expect("excluded links");
    assert!(excluded_links.items.iter().any(|row| {
        row.source_url == root
            && row.target_url == blog_url
            && row.exclusion_reason
                == Some(multicrawler_crawler::ExclusionReason::TargetHostExcluded)
    }));

    let bad_classification = manager
        .list_run_links(&run_id, "bogus", None, None, None)
        .await
        .expect_err("invalid classification rejected");
    assert_eq!(bad_classification.code, "validation_error");
    assert_eq!(bad_classification.field.as_deref(), Some("classification"));

    let output_dir = PathBuf::from(&final_run.output_dir);
    let internal_csv =
        fs::read_to_string(output_dir.join("links/internal.csv")).expect("internal csv");
    assert!(internal_csv.contains(&shop_url));
    let excluded_csv =
        fs::read_to_string(output_dir.join("links/excluded.csv")).expect("excluded csv");
    assert!(excluded_csv.contains("target_host_excluded"));
    assert!(excluded_csv.contains(&blog_url));
    let external_csv =
        fs::read_to_string(output_dir.join("links/external.csv")).expect("external csv");
    assert!(external_csv.contains(outside));

    let events = collect_until(
        &capture,
        |events| {
            events.iter().any(|event| {
                event["type"] == "run_data_changed"
                    && event["run_id"] == run_id
                    && event["kinds"]
                        .as_array()
                        .is_some_and(|kinds| kinds.iter().any(|kind| kind == "subdomains"))
            }) && events.iter().any(|event| {
                event["type"] == "run_finished"
                    && event["run_id"] == run_id
                    && event["state"] == "completed"
            })
        },
        "run_data_changed subdomains and completed run_finished events",
    )
    .await;
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "run_data_changed"
                && event["run_id"] == run_id
                && event["kinds"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|kind| kind == "subdomains"))),
        "exclusion/commit must emit run_data_changed subdomains"
    );
    assert!(events.iter().any(|event| event["type"] == "run_finished"
        && event["run_id"] == run_id
        && event["state"] == "completed"));
}

#[tokio::test]
async fn cancel_run_command_updates_app_db_and_rejects_repeat() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "cancel-cmd.test";
    override_hosts(&server, &[host]);
    let root = format!("http://{host}:{port}/");
    server.set_page(host, "/", r#"<a href="/slow">Slow</a>"#);
    server.set_page_with_delay(
        host,
        "/slow",
        "<html>slow</html>",
        Duration::from_millis(1500),
    );

    let temp = TempDir::new("cancel-cmd");
    let (manager, _db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input("Cancel fixture", &root))
        .await
        .expect("save site");
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id,
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_request(&server, host, "/slow", Duration::from_secs(5)).await;

    let cancelled = manager.cancel_run(&run_id).await.expect("cancel run");
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert!(cancelled.finished_at.is_some());
    assert!(cancelled.progress.done >= 1);
    let stored = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("stored run")
        .expect("run row");
    assert_eq!(stored.state, RunState::Cancelled);
    let output_dir = PathBuf::from(&cancelled.output_dir);
    assert!(output_dir.join("run.json").is_file());
    assert!(output_dir.join("links/internal.csv").is_file());
    assert!(output_dir.join("links/excluded.csv").is_file());

    let repeat = manager
        .cancel_run(&run_id)
        .await
        .expect_err("repeat cancel rejected");
    assert_eq!(repeat.code, "invalid_state_transition");
    let unknown = manager
        .cancel_run("01900000-0000-7000-8000-000000009999")
        .await
        .expect_err("unknown run rejected");
    assert_eq!(unknown.code, "not_found");
}

#[tokio::test]
async fn queries_on_missing_run_directory_return_typed_not_found_without_deleting_history() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "missing-dir.test";
    override_hosts(&server, &[host]);
    let root = format!("http://{host}:{port}/");
    server.set_page(host, "/", "<html>home</html>");
    let temp = TempDir::new("missing-dir");
    let (manager, _db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input("Missing dir fixture", &root))
        .await
        .expect("save site");
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id,
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    let finished = wait_for_terminal(&manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    // Windows keeps run.db locked until the monitor task drops its handle.
    let dir_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match fs::remove_dir_all(&finished.output_dir) {
            Ok(()) => break,
            Err(_) if tokio::time::Instant::now() < dir_deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("remove run dir: {error}"),
        }
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let subdomains_error = loop {
        match manager.list_run_subdomains(&run_id).await {
            Ok(_) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok(_) => panic!("missing run directory still queried through active handle"),
            Err(error) => break error,
        }
    };
    assert_eq!(subdomains_error.code, "not_found");
    assert_eq!(subdomains_error.field.as_deref(), Some("run_id"));
    let links_error = manager
        .list_run_links(&run_id, "internal", None, None, None)
        .await
        .expect_err("missing run dir links");
    assert_eq!(links_error.code, "not_found");
    let history = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("history query")
        .expect("history row kept");
    assert_eq!(history.state, RunState::Completed);

    let unknown = manager
        .list_run_subdomains("01900000-0000-7000-8000-000000009998")
        .await
        .expect_err("unknown run");
    assert_eq!(unknown.code, "not_found");
}

#[tokio::test]
async fn inactive_paused_and_interrupted_runs_cancel_and_reject_exclusion() {
    let temp = TempDir::new("inactive-states");
    let (manager, _db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input("Paused site", "https://paused.example.test/"))
        .await
        .expect("save site");
    let spec = CrawlRunSpec {
        root_url: "https://paused.example.test/".to_owned(),
        ..CrawlRunSpec::default()
    };
    let config = spec.snapshot().expect("snapshot");
    for (index, state) in [(1_u32, RunState::Paused), (2, RunState::Interrupted)] {
        let run_id = format!("01900000-0000-7000-8000-00000000090{index}");
        let batch_id = format!("01900000-0000-7000-8000-00000000091{index}");
        let run_dir = temp.join(&format!("paused-{index}"));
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
                config: config.clone(),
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
                state,
                if state == RunState::Paused {
                    Some(PauseReason::StorageError)
                } else {
                    None
                },
                Some("not active"),
                "2026-12-17T00:00:01.000Z",
            )
            .await
            .expect("set inactive state");
        let exclude_error = manager
            .exclude_subdomain(&run_id, "blog.paused.example.test")
            .await
            .expect_err("inactive exclusion rejected without an active handle");
        assert_eq!(exclude_error.code, "invalid_state_transition");

        // A paused/interrupted row with no run.db can be cancelled directly in
        // the app DB so it stops blocking its site/domain.
        let cancelled = manager
            .cancel_run(&run_id)
            .await
            .expect("inactive run cancelled without crawler store");
        assert_eq!(cancelled.state, RunState::Cancelled);
        assert!(cancelled.finished_at.is_some());
        assert_eq!(cancelled.pending_verification, None);
        let summary = cancelled.error_summary.expect("cancel diagnostic");
        assert!(
            summary.contains("crawler store was created"),
            "unexpected cancel diagnostic: {summary}"
        );
        assert_eq!(
            manager
                .cancel_run(&run_id)
                .await
                .expect_err("terminal cancel rejected")
                .code,
            "invalid_state_transition"
        );
    }
}

#[tokio::test]
async fn delete_site_rejects_active_run_and_succeeds_after_terminal() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "delete-active.test";
    override_hosts(&server, &[host]);
    let root = format!("http://{host}:{port}/");
    server.set_page_with_delay(host, "/", "<html>slow</html>", Duration::from_millis(500));
    let temp = TempDir::new("delete-active");
    let (manager, _db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input("Active delete fixture", &root))
        .await
        .expect("save site");
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let rejected = manager
        .delete_site(&site.site_id)
        .await
        .expect_err("active site cannot be deleted");
    assert_eq!(rejected.code, "site_in_use");
    let finished = wait_for_terminal(&manager, &started.run.run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match manager.delete_site(&site.site_id).await {
            Ok(()) => break,
            Err(error) if error.code == "site_in_use" && tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(other) => panic!("delete after terminal failed: {other:?}"),
        }
    }
    assert!(
        manager
            .db()
            .get_run(&started.run.run_id)
            .await
            .expect("history")
            .is_some(),
        "deleting a site preserves run history"
    );
}

#[tokio::test]
async fn delete_site_is_serialized_against_start_run() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "delete-race.test";
    override_hosts(&server, &[host]);
    let root = format!("http://{host}:{port}/");
    server.set_page_with_delay(
        host,
        "/",
        "<html>slow start</html>",
        Duration::from_millis(300),
    );
    let temp = TempDir::new("delete-race");
    let (manager, _db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input("Race fixture", &root))
        .await
        .expect("save site");
    let manager = Arc::new(manager);
    let start_manager = Arc::clone(&manager);
    let site_id = site.site_id.clone();
    let start_task = tokio::spawn(async move {
        start_manager
            .start_run(StartRunRequest {
                site_id,
                ..StartRunRequest::default()
            })
            .await
    });
    let delete_task = {
        let delete_manager = Arc::clone(&manager);
        let site_id = site.site_id.clone();
        tokio::spawn(async move { delete_manager.delete_site(&site_id).await })
    };
    let start_result = start_task.await.expect("start task");
    let delete_result = delete_task.await.expect("delete task");

    match (start_result, delete_result) {
        (Ok(started), Err(error)) => {
            assert_eq!(error.code, "site_in_use");
            let finished = wait_for_terminal(&manager, &started.run.run_id).await;
            assert_eq!(finished.state, RunState::Completed);
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                match manager.delete_site(&site.site_id).await {
                    Ok(()) => break,
                    Err(retry)
                        if retry.code == "site_in_use"
                            && tokio::time::Instant::now() < deadline =>
                    {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Err(other) => panic!("delete after run finishes failed: {other:?}"),
                }
            }
        }
        (Err(error), Ok(())) => {
            assert_eq!(error.code, "not_found");
            assert!(
                manager
                    .db()
                    .get_site(&site.site_id)
                    .await
                    .expect("site query")
                    .is_none()
            );
        }
        (Ok(_), Ok(())) => panic!("start_run and delete_site must not both succeed"),
        (Err(start_error), Err(delete_error)) => {
            panic!("neither side should fail: start={start_error:?} delete={delete_error:?}")
        }
    }
}

#[tokio::test]
async fn inactive_exclusion_is_rejected_with_typed_state_error() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "inactive-excl.test";
    override_hosts(&server, &[host]);
    let root = format!("http://{host}:{port}/");
    server.set_page(host, "/", "<html>home</html>");
    let temp = TempDir::new("inactive-excl");
    let (manager, _db_path) = setup_manager(&temp).await;
    let site = manager
        .db()
        .save_site(site_input("Inactive fixture", &root))
        .await
        .expect("save site");
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id,
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    let finished = wait_for_terminal(&manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    let error = manager
        .exclude_subdomain(&run_id, "blog.inactive-excl.test")
        .await
        .expect_err("inactive exclusion rejected");
    assert_eq!(error.code, "invalid_state_transition");
    let links = manager
        .list_run_links(&run_id, "internal", None, None, None)
        .await
        .expect("terminal links via reader");
    assert!(links.items.is_empty());
    assert_eq!(
        manager
            .list_run_links(&run_id, "external", None, None, None)
            .await
            .expect("external links")
            .items
            .len(),
        0
    );
}
