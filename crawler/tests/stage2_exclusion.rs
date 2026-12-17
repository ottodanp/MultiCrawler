mod fixture_server;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::{
    CrawlHandle, CrawlRun, CrawlRunSpec, LinkClassification, LinkQuery, PendingVerification,
    RequestGate, RunEvent, RunReader, RunSecrets, RunSnapshot, RunState, VerificationReason,
};
use rusqlite::{OpenFlags, params};
use tokio::sync::mpsc;
use uuid::Uuid;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("mc-{prefix}-{}", Uuid::now_v7()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn run_dir(&self, name: &str) -> PathBuf {
        let dir = self.path.join(name);
        fs::create_dir_all(&dir).expect("create run dir");
        dir
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn base_url(fixture: &FixtureServer, host: &str, path: &str) -> String {
    format!("http://{host}:{}{path}", fixture.addr.port())
}

fn spec_for(root_url: &str) -> CrawlRunSpec {
    CrawlRunSpec {
        run_id: Some("01900000-0000-7000-8000-000000000501".to_owned()),
        site_id: Some("01900000-0000-7000-8000-000000000502".to_owned()),
        batch_id: Some("01900000-0000-7000-8000-000000000503".to_owned()),
        root_url: root_url.to_owned(),
        ..CrawlRunSpec::default()
    }
}

async fn start_run(run_dir: &Path, root_url: &str) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    start_run_with_spec(run_dir, spec_for(root_url)).await
}

async fn start_run_with_spec(
    run_dir: &Path,
    spec: CrawlRunSpec,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(512);
    let handle = CrawlRun::start(
        run_dir,
        spec,
        RunSecrets::default(),
        RequestGate::new(4),
        events_tx,
    )
    .await
    .expect("start run");
    (handle, events_rx)
}

async fn wait_run(handle: &CrawlHandle, timeout: Duration) -> RunSnapshot {
    tokio::time::timeout(timeout, handle.wait())
        .await
        .expect("run wait timed out")
        .expect("run result")
}

fn read_manifest(run_dir: &Path) -> RunManifest {
    serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read run.json"))
        .expect("parse manifest")
}

fn read_csv_rows(path: &Path) -> (String, Vec<csv::StringRecord>) {
    let bytes = fs::read(path).expect("read csv");
    assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
    let mut reader = csv::ReaderBuilder::new().from_reader(&bytes[3..]);
    let header = reader
        .headers()
        .expect("csv header")
        .iter()
        .collect::<Vec<_>>()
        .join(",");
    let rows = reader
        .records()
        .collect::<Result<Vec<_>, _>>()
        .expect("csv rows");
    (header, rows)
}

async fn wait_for_request(fixture: &FixtureServer, path: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while fixture.request_count(path) == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        fixture.request_count(path),
        1,
        "expected one request to {path}"
    );
}

#[tokio::test]
async fn subdomain_accounting_reports_hosts_and_rejects_root_exclusion() {
    let fixture = FixtureServer::start().await;
    let domain = "excl-account.test";
    let hosts = [
        format!("www.{domain}"),
        format!("blog.{domain}"),
        format!("shop.{domain}"),
        format!("shop.blog.{domain}"),
    ];
    let root = base_url(&fixture, domain, "/");
    let mut html = String::from("<html><body>");
    for (index, host) in hosts.iter().enumerate() {
        let target = base_url(&fixture, host, "/page");
        fixture.set_page(host, "/page", &format!(r#"<a href="{root}">Home</a>"#));
        html.push_str(&format!(r#"<a href="{target}">Host {index}</a>"#));
    }
    html.push_str("</body></html>");
    fixture.set_page(domain, "/", &html);

    let temp = TempDir::new("stage2-account");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, &root).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 5);
    assert_eq!(snapshot.progress.active_hosts, 5);

    let subdomains = handle.subdomains().await.expect("subdomains");
    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(subdomains, reader.subdomains().expect("reader subdomains"));
    assert!(subdomains.excluded.is_empty());
    assert_eq!(subdomains.active.len(), 5);
    let root_record = subdomains
        .active
        .iter()
        .find(|record| record.host == domain)
        .expect("root record");
    assert!(root_record.is_root);
    assert_eq!(root_record.discovered_urls, 1);
    assert_eq!(root_record.crawled_urls, 1);
    for host in &hosts {
        let record = subdomains
            .active
            .iter()
            .find(|record| &record.host == host)
            .unwrap_or_else(|| panic!("missing host {host}"));
        assert!(!record.is_root);
        assert_eq!(record.discovered_urls, 1);
        assert_eq!(record.crawled_urls, 1);
        assert!(record.excluded_at.is_none());
    }

    for root_variant in [domain, &format!("{domain}."), &domain.to_uppercase()] {
        let error = handle
            .exclude_subdomain(root_variant)
            .await
            .expect_err("root exclusion rejected");
        assert_eq!(error.code(), "invalid_config");
        assert_eq!(error.field(), Some("host"));
    }
    let error = handle
        .exclude_subdomain("outside-scope.test")
        .await
        .expect_err("out-of-scope host rejected");
    assert_eq!(error.code(), "invalid_config");
    assert_eq!(error.field(), Some("host"));
    assert!(
        handle
            .subdomains()
            .await
            .expect("subdomains after rejections")
            .excluded
            .is_empty()
    );
}

#[tokio::test]
async fn excluding_blog_cancels_in_flight_parks_queued_and_leaves_shop_blog_running() {
    let fixture = FixtureServer::start().await;
    let domain = "excl-inflight.test";
    let blog = format!("blog.{domain}");
    let shop_blog = format!("shop.blog.{domain}");
    let shop = format!("shop.{domain}");
    let root = base_url(&fixture, domain, "/");
    let slow_blog = base_url(&fixture, &blog, "/slow-blog");
    let queued_blog = base_url(&fixture, &blog, "/queued-blog");
    let sub_shop_blog = base_url(&fixture, &shop_blog, "/page");
    let shop_page = base_url(&fixture, &shop, "/page");
    fixture.set_page(
        domain,
        "/",
        &format!(
            r#"<html><body>
                <a href="{slow_blog}">Slow Blog</a>
                <a href="{queued_blog}">Queued Blog</a>
                <a href="{sub_shop_blog}">Shop Blog</a>
                <a href="{shop_page}">Shop</a>
            </body></html>"#
        ),
    );
    fixture.set_route(
        &blog,
        "/slow-blog",
        RouteSpec::html("<html>slow blog</html>").delay_ms(1500),
    );
    fixture.set_page(&blog, "/queued-blog", "<html>queued blog</html>");
    fixture.set_page(&shop_blog, "/page", "<html>shop.blog</html>");
    fixture.set_page(&shop, "/page", "<html>shop</html>");

    let temp = TempDir::new("stage2-excl-inflight");
    let run_dir = temp.run_dir("run");
    // Keep a single in-flight slot so the queued same-host URL is still
    // queued when the exclusion races the slow request.
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    let (handle, _events) = start_run_with_spec(&run_dir, spec).await;
    wait_for_request(&fixture, "/slow-blog", Duration::from_secs(5)).await;

    let started = Instant::now();
    let record = tokio::time::timeout(Duration::from_secs(2), handle.exclude_subdomain(&blog))
        .await
        .expect("exclude timeout")
        .expect("exclude result");
    assert!(started.elapsed() < Duration::from_millis(700));
    assert_eq!(record.host, blog);
    assert!(!record.is_root);
    assert!(record.excluded_at.is_some());
    assert_eq!(record.discovered_urls, 2);
    assert_eq!(record.crawled_urls, 0);

    // CSV export triggered by exclusion is consistent immediately when the call returns.
    let (_, excluded_rows) = read_csv_rows(&run_dir.join("links/excluded.csv"));
    assert_eq!(excluded_rows.len(), 2);
    assert!(
        excluded_rows
            .iter()
            .all(|row| row.get(7) == Some("target_host_excluded"))
    );
    let (_, internal_rows) = read_csv_rows(&run_dir.join("links/internal.csv"));
    assert!(
        internal_rows
            .iter()
            .all(|row| row.get(5) != Some(blog.as_str()))
    );

    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 3);
    assert_eq!(snapshot.progress.excluded, 2);
    assert_eq!(fixture.request_count("/slow-blog"), 1);
    assert_eq!(fixture.request_count("/queued-blog"), 0);
    assert_eq!(fixture.requests_for_host(&shop_blog).len(), 1);
    assert_eq!(fixture.requests_for_host(&shop).len(), 1);

    let excluded_links = handle
        .links(LinkQuery::new(LinkClassification::Excluded))
        .await
        .expect("excluded links query");
    assert_eq!(excluded_links.items.len(), 2);
    let internal_links = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await
        .expect("internal links query");
    assert_eq!(internal_links.items.len(), 2);
    assert!(
        internal_links
            .items
            .iter()
            .all(|link| link.target_host != blog && link.source_host != blog)
    );

    let subdomains = handle.subdomains().await.expect("subdomains");
    assert_eq!(subdomains.excluded.len(), 1);
    let excluded_blog = &subdomains.excluded[0];
    assert_eq!(excluded_blog.host, blog);
    assert!(excluded_blog.excluded_at.is_some());
    assert_eq!(excluded_blog.discovered_urls, 2);
    assert_eq!(excluded_blog.crawled_urls, 0);
    let active_hosts: Vec<&str> = subdomains
        .active
        .iter()
        .map(|record| record.host.as_str())
        .collect();
    assert!(active_hosts.contains(&shop_blog.as_str()));
    assert!(active_hosts.contains(&shop.as_str()));
    assert!(!active_hosts.contains(&blog.as_str()));

    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let blog_rows: Vec<(String, String)> = {
        let mut statement = connection
            .prepare("SELECT state, COALESCE(skip_reason, '') FROM urls WHERE host = ?1 ORDER BY canonical_url")
            .expect("prepare");
        statement
            .query_map([&blog], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("collect")
    };
    assert_eq!(blog_rows.len(), 2);
    assert!(blog_rows.iter().all(|(state, _)| state == "excluded"));
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.state, RunState::Completed);
    assert_eq!(manifest.counts.links_excluded, 2);
    assert_eq!(manifest.counts.links_internal, 2);
    assert_eq!(manifest.counts.excluded, 2);
    assert!(manifest.export_generation >= 2);
}

#[tokio::test]
async fn excluding_completed_host_moves_links_and_labels_or_removes_artifacts() {
    let fixture = FixtureServer::start().await;
    let domain = "excl-complete.test";
    let blog = format!("blog.{domain}");
    let shop = format!("shop.{domain}");
    let root = base_url(&fixture, domain, "/");
    let blog_url = base_url(&fixture, &blog, "/b");
    let shop_url = base_url(&fixture, &shop, "/s");
    fixture.set_page(
        domain,
        "/",
        &format!(r#"<a href="{blog_url}">Blog</a><a href="{shop_url}">Shop</a>"#),
    );
    fixture.set_page(
        &blog,
        "/b",
        &format!(r#"<a href="{root}">Home</a><a href="{shop_url}">Shop</a>"#),
    );
    fixture.set_route(
        &shop,
        "/s",
        RouteSpec::html("<html>shop</html>").delay_ms(2000),
    );

    let temp = TempDir::new("stage2-excl-complete");
    let run_dir = temp.run_dir("run");
    // One worker pins claim order: `/b` (first link on the root) commits before
    // the slow `/s` starts, so excluding the completed blog host is deterministic
    // while the shop request is still in flight.
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    let (handle, _events) = start_run_with_spec(&run_dir, spec).await;
    wait_for_request(&fixture, "/s", Duration::from_secs(5)).await;
    // Blog has committed while shop is still delayed in flight.
    let blog_row = {
        let connection = rusqlite::Connection::open_with_flags(
            run_dir.join("run.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("db");
        connection
            .query_row(
                "SELECT state FROM urls WHERE canonical_url = ?1",
                [&blog_url],
                |row| row.get::<_, String>(0),
            )
            .expect("blog row")
    };
    assert_eq!(blog_row, "done");

    let saved_dir = run_dir.join("saved");
    fs::create_dir_all(&saved_dir).expect("saved dir");
    let committed_path = saved_dir.join("blog-committed.bin");
    let pending_path = saved_dir.join("blog-pending.bin");
    let temp_pending_path = saved_dir.join(".tmp-pending");
    fs::write(&committed_path, b"committed").expect("committed file");
    fs::write(&pending_path, b"pending").expect("pending file");
    fs::write(&temp_pending_path, b"temp").expect("temp file");

    let blog_key = multicrawler_crawler::store::queries::url_key_for(&blog_url);
    let blog_host_for_insert = blog.clone();
    let side_store =
        multicrawler_crawler::store::Store::open_in_run_dir(&run_dir).expect("side store");
    side_store
        .write(move |connection| {
            connection
                .execute(
                    "INSERT INTO artifacts (
                        artifact_id, url_key, kind, relative_path, temp_path, sha256,
                        size_bytes, state, host, excluded, created_at, committed_at
                     ) VALUES ('blog-committed', ?1, 'raw', 'saved/blog-committed.bin',
                               NULL, 'hash1', 9, 'committed', ?2, 0, 't0', 't0')",
                    params![blog_key, blog_host_for_insert],
                )
                .map_err(|error| multicrawler_crawler::CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            connection
                .execute(
                    "INSERT INTO artifacts (
                        artifact_id, url_key, kind, relative_path, temp_path, sha256,
                        size_bytes, state, host, excluded, created_at, committed_at
                     ) VALUES ('blog-pending', ?1, 'raw', 'saved/blog-pending.bin',
                               'saved/.tmp-pending', 'hash2', 7, 'pending', ?2, 0, 't0', NULL)",
                    params![blog_key, blog_host_for_insert],
                )
                .map_err(|error| multicrawler_crawler::CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            Ok(())
        })
        .await
        .expect("insert artifacts");
    drop(side_store);

    let record = handle
        .exclude_subdomain(&blog)
        .await
        .expect("exclude completed host");
    assert_eq!(record.host, blog);
    assert_eq!(record.discovered_urls, 1);
    assert_eq!(record.crawled_urls, 1);
    assert!(record.excluded_at.is_some());

    assert!(committed_path.is_file(), "committed artifact stays on disk");
    assert!(
        !pending_path.exists(),
        "pending artifact final path removed"
    );
    assert!(
        !temp_pending_path.exists(),
        "pending artifact temp path removed"
    );

    let manifest_after_exclusion = read_manifest(&run_dir);
    let committed_entry = manifest_after_exclusion
        .files
        .iter()
        .find(|file| file.path == "saved/blog-committed.bin")
        .expect("committed file in manifest");
    assert!(committed_entry.excluded);
    assert_eq!(committed_entry.kind, "raw");
    assert!(
        manifest_after_exclusion
            .files
            .iter()
            .all(|file| file.path != "saved/blog-pending.bin")
    );

    let excluded = handle
        .links(LinkQuery::new(LinkClassification::Excluded))
        .await
        .expect("excluded links");
    let reasons: Vec<(
        String,
        String,
        Option<multicrawler_crawler::ExclusionReason>,
    )> = excluded
        .items
        .iter()
        .map(|link| {
            (
                link.source_url.clone(),
                link.target_url.clone(),
                link.exclusion_reason,
            )
        })
        .collect();
    assert!(reasons.contains(&(
        root.clone(),
        blog_url.clone(),
        Some(multicrawler_crawler::ExclusionReason::TargetHostExcluded)
    )));
    assert!(reasons.contains(&(
        blog_url.clone(),
        root.clone(),
        Some(multicrawler_crawler::ExclusionReason::SourceHostExcluded)
    )));
    assert!(reasons.contains(&(
        blog_url.clone(),
        shop_url.clone(),
        Some(multicrawler_crawler::ExclusionReason::SourceHostExcluded)
    )));

    let internal = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await
        .expect("internal links");
    assert!(
        internal
            .items
            .iter()
            .all(|link| link.source_host != blog && link.target_host != blog)
    );
    assert!(
        internal
            .items
            .iter()
            .any(|link| link.source_url == root && link.target_url == shop_url)
    );

    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let blog_db: (String, Option<String>) = connection
        .query_row(
            "SELECT state, excluded_at FROM urls WHERE canonical_url = ?1",
            [&blog_url],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("blog row after exclusion");
    assert_eq!(blog_db.0, "done");
    assert!(blog_db.1.is_some());
    let artifacts: Vec<(String, String, i64)> = {
        let mut statement = connection
            .prepare("SELECT artifact_id, state, excluded FROM artifacts ORDER BY artifact_id")
            .expect("prepare artifacts");
        statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .expect("query artifacts")
            .collect::<Result<_, _>>()
            .expect("collect artifacts")
    };
    assert_eq!(
        artifacts,
        vec![
            ("blog-committed".to_owned(), "committed".to_owned(), 1),
            ("blog-pending".to_owned(), "removed".to_owned(), 1),
        ]
    );
    let final_manifest = read_manifest(&run_dir);
    assert_eq!(final_manifest.state, RunState::Completed);
    assert!(
        final_manifest
            .files
            .iter()
            .any(|file| file.path == "saved/blog-committed.bin" && file.excluded)
    );
    assert!(
        final_manifest
            .files
            .iter()
            .all(|file| file.path != "saved/blog-pending.bin")
    );
}

#[tokio::test]
async fn exclusion_cleanup_failure_is_logged_and_does_not_block_export() {
    let fixture = FixtureServer::start().await;
    let domain = "excl-cleanup.test";
    let blog = format!("blog.{domain}");
    let root = base_url(&fixture, domain, "/");
    let blog_url = base_url(&fixture, &blog, "/b");
    fixture.set_page(domain, "/", &format!(r#"<a href="{blog_url}">Blog</a>"#));
    fixture.set_route(
        &blog,
        "/b",
        RouteSpec::html("<html>blog</html>").delay_ms(1000),
    );
    let temp = TempDir::new("stage2-excl-cleanup");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, &root).await;
    wait_for_request(&fixture, "/b", Duration::from_secs(5)).await;

    let saved_dir = run_dir.join("saved");
    fs::create_dir_all(&saved_dir).expect("saved dir");
    let pending_path = saved_dir.join("blog-pending.bin");
    fs::write(&pending_path, b"pending").expect("pending file");
    let blog_key = multicrawler_crawler::store::queries::url_key_for(&blog_url);
    let blog_host = blog.clone();
    let side_store =
        multicrawler_crawler::store::Store::open_in_run_dir(&run_dir).expect("side store");
    side_store
        .write(move |connection| {
            connection
                .execute(
                    "INSERT INTO artifacts (
                        artifact_id, url_key, kind, relative_path, temp_path, sha256,
                        size_bytes, state, host, excluded, created_at, committed_at
                     ) VALUES ('blog-pending', ?1, 'raw', 'saved/blog-pending.bin',
                               'C:\\outside-unsafe-temp.tmp', 'hash2', 7, 'pending', ?2, 0, 't0', NULL)",
                    params![blog_key, blog_host],
                )
                .map_err(|error| multicrawler_crawler::CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            Ok(())
        })
        .await
        .expect("insert artifact");
    drop(side_store);

    let record = handle
        .exclude_subdomain(&blog)
        .await
        .expect("exclusion succeeds despite unsafe temp path");
    assert!(record.excluded_at.is_some());
    assert!(!pending_path.exists(), "safe relative pending path removed");

    let manifest = read_manifest(&run_dir);
    assert!(
        manifest
            .files
            .iter()
            .all(|file| file.path != "saved/blog-pending.bin")
    );
    let logs = handle.logs(None, 100).await.expect("logs");
    assert!(
        logs.items
            .iter()
            .any(|entry| entry.message.contains("Failed to remove pending artifact")),
        "cleanup failure must be visible in the run log"
    );

    let repeated = handle
        .exclude_subdomain(&blog)
        .await
        .expect("repeat exclusion retries cleanup and export");
    assert_eq!(repeated, record);
    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
}

#[tokio::test]
async fn excluding_second_host_produces_both_hosts_excluded_and_is_idempotent() {
    let fixture = FixtureServer::start().await;
    let domain = "excl-both.test";
    let blog = format!("blog.{domain}");
    let shop = format!("shop.{domain}");
    let root = base_url(&fixture, domain, "/");
    let blog_url = base_url(&fixture, &blog, "/b");
    let shop_url = base_url(&fixture, &shop, "/s");
    fixture.set_page(
        domain,
        "/",
        &format!(r#"<a href="{blog_url}">Blog</a><a href="{shop_url}">Shop</a>"#),
    );
    fixture.set_page(&blog, "/b", &format!(r#"<a href="{shop_url}">Shop</a>"#));
    fixture.set_route(
        &shop,
        "/s",
        RouteSpec::html("<html>shop</html>").delay_ms(2000),
    );

    let temp = TempDir::new("stage2-excl-both");
    let run_dir = temp.run_dir("run");
    // One worker pins ordering: the root's first link `/b` commits and
    // discovers the blog->shop edge before slow `/s` is claimed, so blog is
    // completed while both exclusion commands execute during shop's delay.
    let mut spec = spec_for(&root);
    spec.per_site_concurrency = 1;
    let (handle, _events) = start_run_with_spec(&run_dir, spec).await;
    wait_for_request(&fixture, "/s", Duration::from_secs(5)).await;
    let blog_record = handle.exclude_subdomain(&blog).await.expect("exclude blog");
    let blog_record_repeat = handle
        .exclude_subdomain(&blog)
        .await
        .expect("idempotent exclude blog");
    assert_eq!(blog_record, blog_record_repeat);

    let shop_record = handle.exclude_subdomain(&shop).await.expect("exclude shop");
    assert!(shop_record.excluded_at.is_some());
    assert_eq!(shop_record.discovered_urls, 1);
    assert_eq!(shop_record.crawled_urls, 0);

    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 2);
    assert_eq!(snapshot.progress.excluded, 1);
    let excluded = handle
        .links(LinkQuery::new(LinkClassification::Excluded))
        .await
        .expect("excluded links");
    let both = excluded
        .items
        .iter()
        .find(|link| link.source_url == blog_url && link.target_url == shop_url)
        .expect("blog->shop edge");
    assert_eq!(
        both.exclusion_reason,
        Some(multicrawler_crawler::ExclusionReason::BothHostsExcluded)
    );
    assert!(excluded.items.iter().any(|link| link.source_url == root
        && link.target_url == blog_url
        && link.exclusion_reason
            == Some(multicrawler_crawler::ExclusionReason::TargetHostExcluded)));
    assert!(excluded.items.iter().any(|link| link.source_url == root
        && link.target_url == shop_url
        && link.exclusion_reason
            == Some(multicrawler_crawler::ExclusionReason::TargetHostExcluded)));
    let (_, excluded_rows) = read_csv_rows(&run_dir.join("links/excluded.csv"));
    assert_eq!(excluded_rows.len(), excluded.items.len());
    assert!(
        excluded_rows
            .iter()
            .any(|row| row.get(7) == Some("both_hosts_excluded"))
    );
    let (_, internal_rows) = read_csv_rows(&run_dir.join("links/internal.csv"));
    assert!(internal_rows.is_empty());
}

#[tokio::test]
async fn stale_lease_cannot_resurrect_excluded_url_and_exclusion_clears_pending_verification() {
    use multicrawler_crawler::store::Store;
    use multicrawler_crawler::store::queries::{NewRun, UrlCompletion};

    let temp = TempDir::new("stage2-excl-store");
    let run_dir = temp.run_dir("run");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    let spec = spec_for("https://excl-store.test/");
    let config = spec.snapshot().expect("snapshot");
    store
        .initialize_run(NewRun {
            run_id: spec.run_id.clone().expect("run id"),
            site_id: spec.site_id.clone(),
            batch_id: spec.batch_id.clone(),
            original_root_url: spec.root_url.clone(),
            config,
            created_at: "2026-12-16T00:00:00.000Z".to_owned(),
        })
        .await
        .expect("initialize");
    let root_claim = store
        .claim_next_url(
            "root-token",
            "2026-12-16T00:00:01.000Z",
            "2026-12-16T00:05:01.000Z",
        )
        .await
        .expect("claim root")
        .expect("root queued");
    assert!(
        store
            .complete_url_claim(
                &root_claim.url_key,
                "root-token",
                UrlCompletion {
                    http_status: Some(200),
                    content_type: Some("text/html".to_owned()),
                    body_size: Some(10),
                    final_url: Some("https://excl-store.test/".to_owned()),
                },
                "2026-12-16T00:00:02.000Z",
            )
            .await
            .expect("complete root")
    );
    let blog_url = "https://blog.excl-store.test/slow";
    store
        .insert_url(blog_url, blog_url, "blog.excl-store.test", 1)
        .await
        .expect("insert blog url");
    let queued_blog = "https://blog.excl-store.test/queued";
    store
        .insert_url(queued_blog, queued_blog, "blog.excl-store.test", 1)
        .await
        .expect("insert queued blog url");
    let blog_claim = store
        .claim_next_url(
            "old-token",
            "2026-12-16T00:00:03.000Z",
            "2026-12-16T00:05:03.000Z",
        )
        .await
        .expect("claim blog")
        .expect("blog queued");
    assert_eq!(blog_claim.canonical_url, blog_url);

    let pending_verification = PendingVerification {
        host: "blog.excl-store.test".to_owned(),
        origin: "https://blog.excl-store.test".to_owned(),
        attempt: 1,
        reason: VerificationReason::Challenge,
    };
    let pending_json = serde_json::to_string(&pending_verification).expect("json");
    store
        .write(move |connection| {
            connection
                .execute(
                    "UPDATE run SET pending_verification_json = ?1 WHERE id = 1",
                    params![pending_json],
                )
                .map_err(|error| multicrawler_crawler::CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })?;
            Ok(())
        })
        .await
        .expect("set pending verification");
    assert_eq!(
        store.load_run().expect("run").pending_verification,
        Some(pending_verification)
    );

    let outcome = store
        .exclude_host(
            "blog.excl-store.test",
            "excl-store.test",
            "2026-12-16T00:00:04.000Z",
        )
        .await
        .expect("exclude host");
    assert!(!outcome.already_excluded);
    assert_eq!(outcome.record.discovered_urls, 2);
    assert_eq!(outcome.record.crawled_urls, 0);
    assert!(
        store
            .load_run()
            .expect("run")
            .pending_verification
            .is_none()
    );

    let stale = store
        .complete_url_claim(
            &blog_claim.url_key,
            "old-token",
            UrlCompletion {
                http_status: Some(200),
                content_type: Some("text/html".to_owned()),
                body_size: Some(100),
                final_url: Some(blog_url.to_owned()),
            },
            "2026-12-16T00:00:05.000Z",
        )
        .await
        .expect("stale completion");
    assert!(!stale, "stale lease must not resurrect excluded URL");
    let row: (String, Option<String>, Option<String>) = store
        .read(|connection| {
            connection
                .query_row(
                    "SELECT state, lease_token, excluded_at FROM urls WHERE canonical_url = ?1",
                    [blog_url],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .map_err(|error| multicrawler_crawler::CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })
        })
        .expect("row");
    assert_eq!(row.0, "excluded");
    assert_eq!(row.1, None);
    assert!(row.2.is_some());
    let queued_state: String = store
        .read(|connection| {
            connection
                .query_row(
                    "SELECT state FROM urls WHERE canonical_url = ?1",
                    [queued_blog],
                    |row| row.get(0),
                )
                .map_err(|error| multicrawler_crawler::CrawlError::Storage {
                    path: None,
                    message: error.to_string(),
                })
        })
        .expect("queued row");
    assert_eq!(queued_state, "excluded");

    let idempotent = store
        .exclude_host(
            "BLOG.excl-store.test.",
            "excl-store.test",
            "2026-12-16T00:00:06.000Z",
        )
        .await
        .expect("idempotent exclusion");
    assert!(idempotent.already_excluded);
    assert_eq!(
        idempotent.record.excluded_at.as_deref(),
        Some("2026-12-16T00:00:04.000Z")
    );
    assert_eq!(idempotent.record, outcome.record);
    assert_eq!(store.subdomains().expect("subdomains").excluded.len(), 1);
}
