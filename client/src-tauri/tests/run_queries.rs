mod support;

use std::collections::BTreeSet;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use multicrawler_client_lib::db::{AppDb, AppSettings, Pattern, PatternKind, PatternSetInput};
use multicrawler_client_lib::manager::run_handle::{RunSummary, StartRunRequest};
use multicrawler_client_lib::manager::{FolderOpener, RunManager, SystemFolderOpener};
use multicrawler_crawler::http::register_test_host_override;
use multicrawler_crawler::{FileKind, JsMode, RequestGate, RunState};
use support::{TempDir, TestServer, site_input};

fn literal(pattern: &str, case_sensitive: bool) -> Pattern {
    Pattern {
        kind: PatternKind::Literal,
        pattern: pattern.to_owned(),
        case_sensitive,
    }
}

fn regex(pattern: &str) -> Pattern {
    Pattern {
        kind: PatternKind::Regex,
        pattern: pattern.to_owned(),
        case_sensitive: false,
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

async fn setup_manager(temp: &TempDir) -> RunManager {
    let db = AppDb::open(&temp.join("app-data").join("app.db")).expect("open app db");
    let output_root = temp.join("outputs");
    db.set_app_settings(AppSettings {
        output_root: output_root.to_string_lossy().into_owned(),
        global_concurrency: 8,
    })
    .await
    .expect("set settings");
    RunManager::new_with_local_data(
        db,
        RequestGate::new(8),
        Arc::new(SystemFolderOpener) as Arc<dyn FolderOpener>,
        temp.join("local-app-data"),
    )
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

#[tokio::test]
async fn match_and_file_queries_return_typed_not_found_for_unknown_and_missing_runs() {
    let temp = TempDir::new("run-queries-missing");
    let manager = setup_manager(&temp).await;
    let unknown_run = "01900000-0000-7000-8000-000000009998";
    let matches_error = manager
        .list_run_matches(unknown_run, None, None, None, None)
        .await
        .expect_err("unknown run matches rejected");
    assert_eq!(matches_error.code, "not_found");
    assert_eq!(matches_error.field.as_deref(), Some("run_id"));
    let files_error = manager
        .list_run_files(unknown_run, None)
        .await
        .expect_err("unknown run files rejected");
    assert_eq!(files_error.code, "not_found");
    assert_eq!(files_error.field.as_deref(), Some("run_id"));

    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "missing-query.test";
    register_test_host_override(host, server.addr());
    let root = format!("http://{host}:{port}/");
    server.set_page(host, "/", "<html>home</html>");
    let site = manager
        .db()
        .save_site(site_input("Missing query fixture", &root))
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
    let matches_error = loop {
        match manager
            .list_run_matches(&run_id, None, None, None, None)
            .await
        {
            Ok(_) if tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            other => break other,
        }
    };
    let matches_error = matches_error.expect_err("missing run directory matches rejected");
    assert_eq!(matches_error.code, "not_found");
    assert_eq!(matches_error.field.as_deref(), Some("run_id"));
    let files_error = manager
        .list_run_files(&run_id, None)
        .await
        .expect_err("missing run directory files rejected");
    assert_eq!(files_error.code, "not_found");
    assert_eq!(files_error.field.as_deref(), Some("run_id"));
    let history = manager
        .db()
        .get_run(&run_id)
        .await
        .expect("history query")
        .expect("history row kept");
    assert_eq!(history.state, RunState::Completed);
}

#[tokio::test]
async fn matches_query_filters_paginates_and_reports_coverage() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let www = "findings.test";
    let blog = "blog.findings.test";
    register_test_host_override(www, server.addr());
    register_test_host_override(blog, server.addr());
    let root = format!("http://{www}:{port}/");
    let blog_url = format!("http://{blog}:{port}/b");
    server.set_page(
        www,
        "/",
        &format!(
            r#"<html><body>
                <p>token-ALPHA and FLAG{{abc_123}} appear here</p>
                <a href="{blog_url}">Blog</a>
            </body></html>"#
        ),
    );
    server.set_page_with_delay(
        blog,
        "/b",
        "<html><body><p>blog-only-secret token-BLOG FLAG{blog_99}</p></body></html>",
        Duration::from_millis(1200),
    );

    let temp = TempDir::new("run-queries-matches");
    let manager = setup_manager(&temp).await;
    let set = manager
        .db()
        .save_pattern_set(PatternSetInput {
            pattern_set_id: None,
            name: "Sensitive".to_owned(),
            patterns: vec![literal("token-", false), regex(r"(?i)flag\{[a-z0-9_]+\}")],
        })
        .await
        .expect("save pattern set");
    let mut site_form = site_input("Findings fixture", &root);
    site_form.pattern_set_ids = vec![set.pattern_set_id.clone()];
    site_form.js_mode = JsMode::Never;
    let site = manager.db().save_site(site_form).await.expect("save site");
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
        .list_run_matches(
            &run_id,
            Some("Sensitive"),
            Some("FLAG{abc_123}"),
            None,
            Some(10),
        )
        .await
        .expect("active matches query");
    assert!(!active.items.is_empty(), "root match must be visible live");
    assert!(
        active
            .items
            .iter()
            .all(|row| row.host == www && row.url == root)
    );

    manager
        .exclude_subdomain(&run_id, blog)
        .await
        .expect("exclude blog host");
    let finished = wait_for_terminal(&manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);

    let all = manager
        .list_run_matches(&run_id, Some("Sensitive"), None, None, None)
        .await
        .expect("all matches");
    assert!(
        all.items.len() >= 2,
        "expected literal and regex matches: {all:?}"
    );
    assert!(
        all.items
            .iter()
            .all(|row| row.host == www && !row.url.contains(blog)),
        "excluded host matches must be withheld from active results"
    );
    assert!(
        all.items
            .iter()
            .any(|row| row.pattern == "token-" && row.kind == PatternKind::Literal),
        "literal match row missing: {all:?}"
    );
    assert!(
        all.items.iter().any(|row| row.kind == PatternKind::Regex
            && row.r#match.eq_ignore_ascii_case("FLAG{abc_123}")),
        "regex match row missing: {all:?}"
    );
    assert!(all.items.iter().all(|row| row.pattern_set == "Sensitive"));
    assert!(all.items.iter().all(|row| !row.context.trim().is_empty()));
    assert!(all.coverage.pages_scanned >= 1);

    let page_json = serde_json::to_value(&all).expect("serialize MatchPage");
    assert_eq!(
        key_set(&page_json),
        strs(&["items", "next_cursor", "coverage"])
    );
    assert_eq!(
        key_set(&page_json["coverage"]),
        strs(&[
            "pages_scanned",
            "pages_partial",
            "non_text_skipped",
            "scan_failed",
            "matches_truncated"
        ])
    );
    assert_eq!(
        key_set(&page_json["items"][0]),
        strs(&[
            "pattern_set",
            "pattern",
            "kind",
            "url",
            "host",
            "match",
            "context"
        ])
    );

    let filtered = manager
        .list_run_matches(&run_id, Some("Other"), None, None, None)
        .await
        .expect("non-matching pattern set filter");
    assert!(filtered.items.is_empty());
    assert_eq!(filtered.next_cursor, None);
    assert_eq!(filtered.coverage.pages_scanned, all.coverage.pages_scanned);

    let searched = manager
        .list_run_matches(&run_id, Some("Sensitive"), Some("abc_123"), None, None)
        .await
        .expect("search matches");
    assert!(!searched.items.is_empty());
    assert!(
        searched
            .items
            .iter()
            .all(|row| row.r#match.contains("abc_123") || row.context.contains("abc_123"))
    );
    let absent = manager
        .list_run_matches(
            &run_id,
            Some("Sensitive"),
            Some("blog-only-secret"),
            None,
            None,
        )
        .await
        .expect("search excluded content");
    assert!(
        absent.items.is_empty(),
        "excluded host content must not appear in searches"
    );

    let mut paged = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0_usize;
    loop {
        let page = manager
            .list_run_matches(&run_id, Some("Sensitive"), None, cursor.as_deref(), Some(1))
            .await
            .expect("paged matches");
        assert!(page.items.len() <= 1);
        pages += 1;
        paged.extend(page.items);
        match page.next_cursor {
            Some(next) => {
                assert_ne!(Some(next.clone()), cursor, "cursor must advance");
                cursor = Some(next);
            }
            None => break,
        }
        assert!(pages <= 20, "pagination did not terminate");
    }
    assert_eq!(paged.len(), all.items.len());
    assert_eq!(paged, all.items);

    let bad_cursor = manager
        .list_run_matches(&run_id, None, None, Some("not-a-cursor"), None)
        .await
        .expect_err("invalid match cursor rejected");
    assert_eq!(bad_cursor.code, "invalid_config");
    assert_eq!(bad_cursor.field.as_deref(), Some("cursor"));
}

#[tokio::test]
async fn files_query_lists_outputs_validates_subpaths_and_handles_disabled_outputs() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "files.test";
    register_test_host_override(host, server.addr());
    let root = format!("http://{host}:{port}/");
    server.set_page_with_delay(
        host,
        "/",
        r#"<html><body>
            <p>files fixture</p>
            <a href="/next">Next</a>
            <a href="/about/">About</a>
        </body></html>"#,
        Duration::from_millis(300),
    );
    server.set_page(host, "/next", "<html><body>next page</body></html>");
    server.set_page(host, "/about/", "<html><body>about page</body></html>");

    let temp = TempDir::new("run-queries-files");
    let manager = setup_manager(&temp).await;
    let mut site_form = site_input("Files fixture", &root);
    site_form.save_raw_responses = true;
    site_form.mirror_site = true;
    site_form.js_mode = JsMode::Never;
    let site = manager.db().save_site(site_form).await.expect("save site");
    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id,
            ..StartRunRequest::default()
        })
        .await
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_request(&server, host, "/", Duration::from_secs(5)).await;
    let active_root = manager
        .list_run_files(&run_id, None)
        .await
        .expect("active files listing");
    assert!(!active_root.missing);
    let active_bad_directory = manager
        .list_run_files(&run_id, Some("../outside"))
        .await
        .expect_err("active handle rejects unsafe directory");
    assert_eq!(active_bad_directory.code, "invalid_config");
    assert_eq!(active_bad_directory.field.as_deref(), Some("directory"));

    let finished = wait_for_terminal(&manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);

    let root_listing = manager
        .list_run_files(&run_id, None)
        .await
        .expect("root files listing");
    assert!(!root_listing.missing);
    assert!(root_listing.entries.iter().any(|entry| {
        entry.name == "saved" && entry.kind == FileKind::Directory && entry.size_bytes.is_none()
    }));
    assert!(root_listing.entries.iter().any(|entry| {
        entry.name == "mirror" && entry.kind == FileKind::Directory && entry.size_bytes.is_none()
    }));
    assert!(root_listing.total_files >= 2);
    assert!(root_listing.total_bytes > 0);

    let saved = manager
        .list_run_files(&run_id, Some("saved"))
        .await
        .expect("saved listing");
    assert_eq!(saved.directory, "saved");
    assert!(!saved.missing);
    assert!(!saved.entries.is_empty());
    assert!(saved.total_files >= 1);
    assert!(saved.total_bytes > 0);
    assert!(saved.entries.iter().any(|entry| {
        entry.kind == FileKind::File
            && entry.size_bytes.is_some_and(|size| size > 0)
            && !entry.excluded
    }));

    let host_dir = format!("{host}~p{port}");
    let mirror = manager
        .list_run_files(&run_id, Some("mirror"))
        .await
        .expect("mirror listing");
    assert_eq!(mirror.directory, "mirror");
    assert!(!mirror.missing);
    assert!(mirror.total_files >= 2);
    // The crawler maps mirrored pages under a host-and-port directory so
    // multiple hosts in one run cannot collide.
    assert!(mirror.entries.iter().any(|entry| {
        entry.name == host_dir
            && entry.kind == FileKind::Directory
            && entry.size_bytes.is_none()
            && !entry.excluded
    }));
    assert!(mirror.entries.iter().all(|entry| !entry.excluded));

    let listing_json = serde_json::to_value(&mirror).expect("serialize FileListing");
    assert_eq!(
        key_set(&listing_json),
        strs(&[
            "directory",
            "entries",
            "total_files",
            "total_bytes",
            "missing"
        ])
    );
    assert_eq!(
        key_set(&listing_json["entries"][0]),
        strs(&["name", "kind", "size_bytes", "excluded"])
    );

    let host_mirror_path = format!("mirror/{host_dir}");
    let host_mirror = manager
        .list_run_files(&run_id, Some(&host_mirror_path))
        .await
        .expect("host mirror listing");
    assert_eq!(host_mirror.directory, host_mirror_path);
    assert!(!host_mirror.missing);
    assert!(host_mirror.total_files >= 2);
    assert!(host_mirror.total_bytes > 0);
    assert!(host_mirror.entries.iter().any(|entry| {
        entry.name == "about"
            && entry.kind == FileKind::Directory
            && entry.size_bytes.is_none()
            && !entry.excluded
    }));
    for expected_file in ["index.html", "next.html"] {
        assert!(
            host_mirror.entries.iter().any(|entry| {
                entry.name == expected_file
                    && entry.kind == FileKind::File
                    && entry.size_bytes.is_some_and(|size| size > 0)
                    && !entry.excluded
            }),
            "missing mirrored file {expected_file}: {:?}",
            host_mirror.entries
        );
    }

    let mirror_about_path = format!("{host_mirror_path}/about");
    let mirror_about = manager
        .list_run_files(&run_id, Some(&mirror_about_path))
        .await
        .expect("mirror subdirectory listing");
    assert_eq!(mirror_about.directory, mirror_about_path);
    assert!(!mirror_about.missing);
    assert!(mirror_about.entries.iter().any(|entry| {
        entry.name == "index.html"
            && entry.kind == FileKind::File
            && entry.size_bytes.is_some_and(|size| size > 0)
            && !entry.excluded
    }));

    let missing = manager
        .list_run_files(&run_id, Some("saved/does-not-exist"))
        .await
        .expect("missing directory returns listing");
    assert!(missing.missing);
    assert!(missing.entries.is_empty());
    assert_eq!(missing.total_files, 0);
    assert_eq!(missing.total_bytes, 0);

    for bad_directory in [
        "..",
        "../outside",
        "saved/../../outside",
        "saved/../mirror",
        "C:\\Windows",
        "/absolute",
    ] {
        let error = manager
            .list_run_files(&run_id, Some(bad_directory))
            .await
            .expect_err("unsafe directory must be rejected");
        assert_eq!(error.code, "invalid_config", "{bad_directory}: {error:?}");
        assert_eq!(error.field.as_deref(), Some("directory"), "{error:?}");
    }

    let mut plain_site = site_input("Files fixture off", &root);
    plain_site.js_mode = JsMode::Never;
    let plain_site = manager
        .db()
        .save_site(plain_site)
        .await
        .expect("save plain site");
    let plain_started = manager
        .start_run(StartRunRequest {
            site_id: plain_site.site_id,
            ..StartRunRequest::default()
        })
        .await
        .expect("start run without outputs");
    let plain_run = plain_started.run.run_id.clone();
    let plain_finished = wait_for_terminal(&manager, &plain_run).await;
    assert_eq!(plain_finished.state, RunState::Completed);
    let empty_root = manager
        .list_run_files(&plain_run, None)
        .await
        .expect("empty root listing");
    assert!(empty_root.entries.is_empty());
    assert_eq!(empty_root.total_files, 0);
    assert_eq!(empty_root.total_bytes, 0);
    assert!(!empty_root.missing);
    let empty_saved = manager
        .list_run_files(&plain_run, Some("saved"))
        .await
        .expect("missing saved listing");
    assert!(empty_saved.missing);
    assert!(empty_saved.entries.is_empty());
    assert_eq!(empty_saved.total_files, 0);
    assert_eq!(empty_saved.total_bytes, 0);
}
