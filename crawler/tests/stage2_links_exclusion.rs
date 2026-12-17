mod fixture_server;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::{
    CrawlHandle, CrawlRun, CrawlRunSpec, LinkClassification, LinkQuery, LinkRow, RequestGate,
    RunEvent, RunReader, RunSecrets, RunSnapshot, RunState,
};
use rusqlite::OpenFlags;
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
        run_id: Some("01900000-0000-7000-8000-000000000401".to_owned()),
        site_id: Some("01900000-0000-7000-8000-000000000402".to_owned()),
        batch_id: Some("01900000-0000-7000-8000-000000000403".to_owned()),
        root_url: root_url.to_owned(),
        ..CrawlRunSpec::default()
    }
}

async fn start_run(
    run_dir: &Path,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(512);
    let handle = CrawlRun::start(run_dir, spec, secrets, RequestGate::new(4), events_tx)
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

fn query_links_db(run_dir: &Path) -> Vec<(String, String, String, String, String, i64)> {
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open db");
    let mut statement = connection
        .prepare(
            "SELECT source_url, target_url, anchor_text, kind, target_host, source_depth
             FROM links ORDER BY id ASC",
        )
        .expect("prepare links");
    statement
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .expect("query links")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect links")
}

fn url_row_state(
    run_dir: &Path,
    canonical_url: &str,
) -> (String, Option<i64>, Option<String>, Option<String>) {
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open db");
    connection
        .query_row(
            "SELECT state, http_status, skip_reason, error FROM urls WHERE canonical_url = ?1",
            [canonical_url],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("url row")
}

#[tokio::test]
async fn multi_subdomain_crawl_classifies_links_and_accounts_for_subdomains() {
    let fixture = FixtureServer::start().await;
    let external = FixtureServer::start().await;
    let domain = "links-site.test";
    let www = format!("www.{domain}");
    let blog = format!("blog.{domain}");
    let shop = format!("shop.{domain}");
    let outside = "outside-site.test";
    external.set_page(outside, "/ext", "<html>external</html>");

    let root = base_url(&fixture, domain, "/");
    let www_a = base_url(&fixture, &www, "/a");
    let blog_b = base_url(&fixture, &blog, "/b");
    let shop_c = base_url(&fixture, &shop, "/c");
    let outside_url = base_url(&external, outside, "/ext");
    fixture.set_page(
        domain,
        "/",
        &format!(
            r#"<html><body>
                <a href="{www_a}">  Hello
                    World  </a>
                <a href="{www_a}">Duplicate</a>
                <a href="{blog_b}">Blog</a>
                <a href="{shop_c}">Shop</a>
                <a href="{outside_url}">Outside</a>
            </body></html>"#
        ),
    );
    fixture.set_page(
        &www,
        "/a",
        &format!(r#"<html><body><a href="{root}"> Home </a></body></html>"#),
    );
    fixture.set_page(
        &blog,
        "/b",
        &format!(r#"<html><body><a href="{root}">Home</a></body></html>"#),
    );
    fixture.set_page(
        &shop,
        "/c",
        &format!(r#"<html><body><a href="{root}">Home</a></body></html>"#),
    );

    let temp = TempDir::new("stage2-multi");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 4);
    assert_eq!(snapshot.progress.failed, 0);
    assert_eq!(snapshot.progress.skipped, 0);

    assert_eq!(
        external.requests().len(),
        0,
        "external host must not be requested"
    );
    assert_eq!(fixture.requests_for_host(outside).len(), 0);
    for host in [domain, www.as_str(), blog.as_str(), shop.as_str()] {
        assert_eq!(fixture.requests_for_host(host).len(), 1, "{host}");
    }

    let subdomains = handle.subdomains().await.expect("subdomains");
    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(subdomains, reader.subdomains().expect("reader subdomains"));
    assert!(subdomains.excluded.is_empty());
    assert_eq!(subdomains.active.len(), 4);
    let root_record = subdomains
        .active
        .iter()
        .find(|record| record.host == domain)
        .expect("root record");
    assert!(root_record.is_root);
    assert_eq!(root_record.discovered_urls, 1);
    assert_eq!(root_record.crawled_urls, 1);
    for host in [&www, &blog, &shop] {
        let record = subdomains
            .active
            .iter()
            .find(|record| &record.host == host)
            .unwrap_or_else(|| panic!("missing subdomain {host}"));
        assert!(!record.is_root);
        assert_eq!(record.discovered_urls, 1);
        assert_eq!(record.crawled_urls, 1);
    }

    let internal = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await
        .expect("internal links");
    let external_links = handle
        .links(LinkQuery::new(LinkClassification::External))
        .await
        .expect("external links");
    let excluded = handle
        .links(LinkQuery::new(LinkClassification::Excluded))
        .await
        .expect("excluded links");
    assert!(excluded.items.is_empty());
    assert_eq!(external_links.items.len(), 1);
    assert_eq!(external_links.items[0].target_url, outside_url);
    assert_eq!(external_links.items[0].anchor_text, "Outside");
    assert_eq!(
        reader
            .links(LinkQuery::new(LinkClassification::Internal))
            .expect("reader links")
            .items,
        internal.items
    );

    let expected_internal = 6_u64;
    assert_eq!(internal.items.len() as u64, expected_internal);
    let mut pairs = HashSet::new();
    for link in &internal.items {
        assert!(
            pairs.insert((link.source_url.clone(), link.target_url.clone())),
            "duplicate edge {} -> {}",
            link.source_url,
            link.target_url
        );
        assert!(link.exclusion_reason.is_none());
    }
    let root_to_www = internal
        .items
        .iter()
        .find(|link| link.source_url == root && link.target_url == www_a)
        .expect("root->www edge");
    assert_eq!(root_to_www.anchor_text, "Hello World");
    assert_eq!(root_to_www.kind, multicrawler_crawler::LinkKind::Link);
    assert_eq!(root_to_www.source_depth, 0);

    let raw_links = query_links_db(&run_dir);
    assert_eq!(raw_links.len() as u64, internal.items.len() as u64 + 1);

    let (internal_header, internal_rows) = read_csv_rows(&run_dir.join("links/internal.csv"));
    assert_eq!(
        internal_header,
        "source_url,target_url,anchor_text,kind,source_host,target_host,source_depth"
    );
    assert_eq!(internal_rows.len() as u64, expected_internal);
    let (_, external_rows) = read_csv_rows(&run_dir.join("links/external.csv"));
    assert_eq!(external_rows.len(), 1);
    assert_eq!(external_rows[0].get(1), Some(outside_url.as_str()));
    let (_, excluded_rows) = read_csv_rows(&run_dir.join("links/excluded.csv"));
    assert!(excluded_rows.is_empty());

    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.state, RunState::Completed);
    assert_eq!(manifest.counts.done, 4);
    assert_eq!(manifest.counts.links_internal, expected_internal);
    assert_eq!(manifest.counts.links_external, 1);
    assert_eq!(manifest.counts.links_excluded, 0);
}

#[tokio::test]
async fn schemes_fragments_base_href_and_area_links_are_handled() {
    let fixture = FixtureServer::start().await;
    let host = "links-html.test";
    let root = base_url(&fixture, host, "/");
    let base_page = base_url(&fixture, host, "/base-page");
    let area_target = base_url(&fixture, host, "/area-target");
    fixture.set_page(
        host,
        "/",
        &format!(
            r##"<html><body>
                <a href="mailto:test@example.com">Mail</a>
                <a href="tel:12345">Tel</a>
                <a href="javascript:alert(1)">JS</a>
                <a href="data:text/plain,hello">Data</a>
                <a href="#section">Top</a>
                <a href="/">Home Duplicate</a>
                <a href="{base_page}">Base</a>
                <map name="m"><area href="{area_target}" alt="Area"></map>
            </body></html>"##
        ),
    );
    fixture.set_page(
        host,
        "/base-page",
        r#"<html><head><base href="/assets/"></head><body>
            <a href="child.html">Child</a>
            <a href="../up.html">Up</a>
        </body></html>"#,
    );
    fixture.set_page(host, "/assets/child.html", "<html>child</html>");
    fixture.set_page(host, "/up.html", "<html>up</html>");
    fixture.set_page(host, "/area-target", "<html>area</html>");

    let temp = TempDir::new("stage2-html");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 5);

    let links = handle
        .links(LinkQuery {
            classification: LinkClassification::Internal,
            search: None,
            cursor: None,
            limit: 100,
        })
        .await
        .expect("links");
    let targets: Vec<&str> = links
        .items
        .iter()
        .filter(|link| link.source_url == root)
        .map(|link| link.target_url.as_str())
        .collect();
    assert!(
        targets.contains(&root.as_str()),
        "fragment-only link deduped with home link: {targets:?}"
    );
    assert_eq!(
        targets
            .iter()
            .filter(|target| **target == root.as_str())
            .count(),
        1
    );
    assert!(targets.contains(&base_page.as_str()));
    assert!(targets.contains(&area_target.as_str()));
    for ignored in ["mailto:", "tel:", "javascript:", "data:"] {
        assert!(
            links
                .items
                .iter()
                .all(|link| !link.target_url.starts_with(ignored)),
            "ignored scheme leaked: {ignored}"
        );
    }
    let area_row = links
        .items
        .iter()
        .find(|link| link.target_url == area_target)
        .expect("area link");
    assert_eq!(area_row.anchor_text, "");

    let base_links: Vec<&LinkRow> = links
        .items
        .iter()
        .filter(|link| link.source_url == base_page)
        .collect();
    let base_targets: Vec<&str> = base_links
        .iter()
        .map(|link| link.target_url.as_str())
        .collect();
    assert!(base_targets.contains(&base_url(&fixture, host, "/assets/child.html").as_str()));
    assert!(base_targets.contains(&base_url(&fixture, host, "/up.html").as_str()));
    assert!(
        base_targets
            .iter()
            .all(|target| !target.contains("/base-page/child"))
    );
}

#[tokio::test]
async fn external_redirect_from_in_scope_page_is_external_csv_redirect() {
    let fixture = FixtureServer::start().await;
    let external = FixtureServer::start().await;
    let host = "links-redirect.test";
    let outside = "redirect-outside.test";
    let root = base_url(&fixture, host, "/");
    let go = base_url(&fixture, host, "/go");
    let outside_url = base_url(&external, outside, "/landing");
    external.set_page(outside, "/landing", "<html>external</html>");
    fixture.set_page(
        host,
        "/",
        &format!(r#"<html><body><a href="{go}">Go</a></body></html>"#),
    );
    fixture.set_redirect(host, "/go", &outside_url);

    let temp = TempDir::new("stage2-redirect");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 2);
    assert_eq!(
        external.requests().len(),
        0,
        "external redirect target must not be fetched"
    );
    assert_eq!(fixture.request_count("/go"), 1);
    assert_eq!(fixture.request_count("/"), 1);

    let row = url_row_state(&run_dir, &go);
    assert_eq!(row.0, "done");
    assert_eq!(row.1, Some(302));
    assert_eq!(row.2, None);

    let (_, external_rows) = read_csv_rows(&run_dir.join("links/external.csv"));
    assert_eq!(external_rows.len(), 1);
    assert_eq!(external_rows[0].get(0), Some(go.as_str()));
    assert_eq!(external_rows[0].get(1), Some(outside_url.as_str()));
    assert_eq!(external_rows[0].get(2), Some(""));
    assert_eq!(external_rows[0].get(3), Some("redirect"));
    assert_eq!(external_rows[0].get(4), Some(host));
    assert_eq!(external_rows[0].get(5), Some(outside));
    assert_eq!(external_rows[0].get(6), Some("1"));

    let internal = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await
        .expect("internal");
    assert!(internal.items.iter().any(|link| link.source_url == root
        && link.target_url == go
        && link.kind == multicrawler_crawler::LinkKind::Link));
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.links_external, 1);
}

#[tokio::test]
async fn wait_returns_result_when_run_completed_before_wait_is_called() {
    let fixture = FixtureServer::start().await;
    let host = "links-wait-race.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html><body>done</body></html>");

    let temp = TempDir::new("stage2-wait-race");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;

    // Wait until the supervisor has persisted its terminal state without
    // calling `CrawlHandle::wait()` yet, reproducing a fast run completing
    // before any completion receiver exists.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let snapshot = handle.snapshot().await.expect("snapshot");
        if snapshot.state.is_terminal() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "run did not reach a terminal state in time"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Give the supervisor a moment to drop/finish its task after persisting
    // the terminal state so the completion send happens before wait().
    tokio::time::sleep(Duration::from_millis(100)).await;

    let snapshot = tokio::time::timeout(Duration::from_secs(2), handle.wait())
        .await
        .expect("wait must not hang after an early completion")
        .expect("wait result");
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
}

#[tokio::test]
async fn multi_hop_external_redirect_records_emitting_hop_as_source() {
    let fixture = FixtureServer::start().await;
    let external = FixtureServer::start().await;
    let host = "links-multihop.test";
    let outside = "redirect-outside-hop.test";
    let root = base_url(&fixture, host, "/");
    let hop1 = base_url(&fixture, host, "/hop1");
    let hop2 = base_url(&fixture, host, "/hop2");
    let outside_url = base_url(&external, outside, "/landing");
    external.set_page(outside, "/landing", "<html>external</html>");
    fixture.set_page(
        host,
        "/",
        &format!(r#"<html><body><a href="{hop1}">Hop</a></body></html>"#),
    );
    fixture.set_redirect(host, "/hop1", &hop2);
    fixture.set_redirect(host, "/hop2", &outside_url);

    let temp = TempDir::new("stage2-multihop-redirect");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 2);
    assert_eq!(
        external.requests().len(),
        0,
        "external redirect target must not be fetched"
    );
    assert_eq!(fixture.request_count("/"), 1);
    assert_eq!(fixture.request_count("/hop1"), 1);
    assert_eq!(fixture.request_count("/hop2"), 1);

    let (_, external_rows) = read_csv_rows(&run_dir.join("links/external.csv"));
    assert_eq!(external_rows.len(), 1);
    assert_eq!(external_rows[0].get(0), Some(hop2.as_str()));
    assert_eq!(external_rows[0].get(1), Some(outside_url.as_str()));
    assert_eq!(external_rows[0].get(2), Some(""));
    assert_eq!(external_rows[0].get(3), Some("redirect"));
    assert_eq!(external_rows[0].get(4), Some(host));
    assert_eq!(external_rows[0].get(5), Some(outside));
    assert_eq!(external_rows[0].get(6), Some("1"));
}

#[tokio::test]
async fn depth_and_page_caps_filter_urls_while_preserving_edges() {
    let fixture = FixtureServer::start().await;
    let host = "links-limits.test";
    let root = base_url(&fixture, host, "/");
    let d1 = base_url(&fixture, host, "/d1");
    let d2 = base_url(&fixture, host, "/d2");
    let d3 = base_url(&fixture, host, "/d3");
    fixture.set_page(host, "/", &format!(r#"<a href="{d1}">D1</a>"#));
    fixture.set_page(host, "/d1", &format!(r#"<a href="{d2}">D2</a>"#));
    fixture.set_page(host, "/d2", &format!(r#"<a href="{d3}">D3</a>"#));
    fixture.set_page(host, "/d3", "<html>d3</html>");

    let temp = TempDir::new("stage2-depth");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root);
    spec.max_depth = 1;
    let (handle, _events) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 2);
    assert_eq!(snapshot.progress.skipped, 1);
    assert_eq!(fixture.request_count("/"), 1);
    assert_eq!(fixture.request_count("/d1"), 1);
    assert_eq!(fixture.request_count("/d2"), 0);
    assert_eq!(fixture.request_count("/d3"), 0);
    assert_eq!(url_row_state(&run_dir, &d2).0, "skipped");
    assert_eq!(url_row_state(&run_dir, &d2).2.as_deref(), Some("max_depth"));
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let d3_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM urls WHERE canonical_url = ?1",
            [&d3],
            |row| row.get(0),
        )
        .expect("d3 count");
    assert_eq!(d3_count, 0);
    assert!(
        query_links_db(&run_dir)
            .iter()
            .any(|row| row.0 == d1 && row.1 == d2)
    );

    // max_pages=2 keeps root and the first discovered page; remaining candidates are skipped.
    let page_fixture = FixtureServer::start().await;
    let page_host = "links-pages.test";
    let page_root = base_url(&page_fixture, page_host, "/");
    let p1 = base_url(&page_fixture, page_host, "/p1");
    let p2 = base_url(&page_fixture, page_host, "/p2");
    let p3 = base_url(&page_fixture, page_host, "/p3");
    page_fixture.set_page(
        page_host,
        "/",
        &format!(r#"<a href="{p1}">P1</a><a href="{p2}">P2</a><a href="{p3}">P3</a>"#),
    );
    page_fixture.set_page(page_host, "/p1", "<html>p1</html>");
    page_fixture.set_page(page_host, "/p2", "<html>p2</html>");
    page_fixture.set_page(page_host, "/p3", "<html>p3</html>");
    let page_temp = TempDir::new("stage2-pages");
    let page_run_dir = page_temp.run_dir("run");
    let mut page_spec = spec_for(&page_root);
    page_spec.max_pages = 2;
    let (page_handle, _page_events) =
        start_run(&page_run_dir, page_spec, RunSecrets::default()).await;
    let page_snapshot = wait_run(&page_handle, Duration::from_secs(10)).await;
    assert_eq!(page_snapshot.state, RunState::Completed);
    assert_eq!(page_snapshot.progress.done, 2);
    assert_eq!(page_snapshot.progress.skipped, 2);
    assert_eq!(page_fixture.request_count("/"), 1);
    assert_eq!(page_fixture.request_count("/p1"), 1);
    assert_eq!(page_fixture.request_count("/p2"), 0);
    assert_eq!(page_fixture.request_count("/p3"), 0);
    for url in [&p2, &p3] {
        let state = url_row_state(&page_run_dir, url);
        assert_eq!(state.0, "skipped");
        assert_eq!(state.2.as_deref(), Some("max_pages"));
    }
    let page_links = query_links_db(&page_run_dir);
    assert!(page_links.iter().any(|row| row.1 == p2));
    assert!(page_links.iter().any(|row| row.1 == p3));
}

#[tokio::test]
async fn include_pattern_rejecting_seed_blocks_start_and_exclude_wins_over_include() {
    let fixture = FixtureServer::start().await;
    let host = "links-patterns.test";
    let root = base_url(&fixture, host, "/docs/");
    fixture.set_page(
        host,
        "/docs/",
        &format!(
            r#"<a href="{}">Keep</a><a href="{}">Skip</a><a href="{}">Other</a>"#,
            base_url(&fixture, host, "/docs/keep"),
            base_url(&fixture, host, "/docs/skip"),
            base_url(&fixture, host, "/other"),
        ),
    );
    fixture.set_page(host, "/docs/keep", "<html>keep</html>");
    fixture.set_page(host, "/docs/skip", "<html>skip</html>");
    fixture.set_page(host, "/other", "<html>other</html>");

    let temp = TempDir::new("stage2-patterns");
    let blocked_dir = temp.run_dir("blocked");
    let mut rejected = spec_for(&base_url(&fixture, host, "/"));
    rejected.url_include_patterns = vec![r"/docs/".to_owned()];
    let error = CrawlRun::start(
        &blocked_dir,
        rejected,
        RunSecrets::default(),
        RequestGate::new(2),
        mpsc::channel(8).0,
    )
    .await
    .expect_err("seed rejected by include pattern");
    assert_eq!(error.field(), Some("url_include_patterns"));

    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root);
    spec.url_include_patterns = vec![r"/docs/".to_owned()];
    spec.url_exclude_patterns = vec![r"/docs/skip$".to_owned()];
    let (handle, _events) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 2);
    assert_eq!(snapshot.progress.skipped, 2);
    assert_eq!(fixture.request_count("/docs/"), 1);
    assert_eq!(fixture.request_count("/docs/keep"), 1);
    assert_eq!(fixture.request_count("/docs/skip"), 0);
    assert_eq!(fixture.request_count("/other"), 0);
    let skip_row = url_row_state(&run_dir, &base_url(&fixture, host, "/docs/skip"));
    assert_eq!(skip_row.0, "skipped");
    assert_eq!(skip_row.2.as_deref(), Some("url_exclude_pattern"));
    let other_row = url_row_state(&run_dir, &base_url(&fixture, host, "/other"));
    assert_eq!(other_row.0, "skipped");
    assert_eq!(other_row.2.as_deref(), Some("url_include_pattern"));
    let links = query_links_db(&run_dir);
    assert!(
        links
            .iter()
            .any(|row| row.1 == base_url(&fixture, host, "/docs/skip"))
    );
    assert!(
        links
            .iter()
            .any(|row| row.1 == base_url(&fixture, host, "/other"))
    );
}

#[tokio::test]
async fn http_404_page_is_fetched_once_and_its_links_are_extracted() {
    let fixture = FixtureServer::start().await;
    let host = "links-404.test";
    let root = base_url(&fixture, host, "/");
    let missing = base_url(&fixture, host, "/missing");
    let from_404 = base_url(&fixture, host, "/from-404");
    fixture.set_page(host, "/", &format!(r#"<a href="{missing}">Missing</a>"#));
    fixture.set_route(
        host,
        "/missing",
        RouteSpec::html(&format!(r#"<a href="{from_404}">From 404</a>"#)).status(404),
    );
    fixture.set_page(host, "/from-404", "<html>found</html>");

    let temp = TempDir::new("stage2-404");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 3);
    assert_eq!(fixture.request_count("/missing"), 1);
    assert_eq!(fixture.request_count("/from-404"), 1);
    let missing_row = url_row_state(&run_dir, &missing);
    assert_eq!(missing_row.0, "done");
    assert_eq!(missing_row.1, Some(404));
    let links = query_links_db(&run_dir);
    assert!(
        links
            .iter()
            .any(|row| row.0 == missing && row.1 == from_404)
    );
    assert!(url_row_state(&run_dir, &from_404).0 == "done");
}

#[tokio::test]
async fn link_queries_paginate_stably_and_search_source_target_and_anchor() {
    let fixture = FixtureServer::start().await;
    let host = "links-pager.test";
    let root = base_url(&fixture, host, "/");
    let mut anchors = String::new();
    for index in 0..8 {
        let target = base_url(&fixture, host, &format!("/p/{index}"));
        fixture.set_page(host, &format!("/p/{index}"), "<html>page</html>");
        anchors.push_str(&format!(r#"<a href="{target}">Link {index}</a>"#));
    }
    fixture.set_page(host, "/", &format!("<html><body>{anchors}</body></html>"));
    let temp = TempDir::new("stage2-pager");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 9);

    let mut all = Vec::new();
    let mut cursor = None;
    loop {
        let page = handle
            .links(LinkQuery {
                classification: LinkClassification::Internal,
                search: None,
                cursor: cursor.clone(),
                limit: 3,
            })
            .await
            .expect("page");
        assert!(page.items.len() <= 3);
        all.extend(page.items);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(all.len(), 8);
    let unique: HashSet<String> = all.iter().map(|row| row.target_url.clone()).collect();
    assert_eq!(unique.len(), 8);

    let first_page = handle
        .links(LinkQuery {
            classification: LinkClassification::Internal,
            search: None,
            cursor: None,
            limit: 3,
        })
        .await
        .expect("first page");
    let cursor_one = first_page.next_cursor.clone().expect("next cursor");
    let second_a = handle
        .links(LinkQuery {
            classification: LinkClassification::Internal,
            search: None,
            cursor: Some(cursor_one.clone()),
            limit: 3,
        })
        .await
        .expect("second page");
    let second_b = handle
        .links(LinkQuery {
            classification: LinkClassification::Internal,
            search: None,
            cursor: Some(cursor_one),
            limit: 3,
        })
        .await
        .expect("second page repeat");
    assert_eq!(second_a, second_b);
    assert!(first_page.items.iter().all(|left| {
        second_a
            .items
            .iter()
            .all(|right| left.target_url != right.target_url)
    }));

    let by_target = handle
        .links(LinkQuery {
            classification: LinkClassification::Internal,
            search: Some("p/5".to_owned()),
            cursor: None,
            limit: 10,
        })
        .await
        .expect("search target");
    assert_eq!(by_target.items.len(), 1);
    assert_eq!(
        by_target.items[0].target_url,
        base_url(&fixture, host, "/p/5")
    );

    let by_anchor = handle
        .links(LinkQuery {
            classification: LinkClassification::Internal,
            search: Some("LINK 7".to_owned()),
            cursor: None,
            limit: 10,
        })
        .await
        .expect("search anchor");
    assert_eq!(by_anchor.items.len(), 1);
    assert_eq!(by_anchor.items[0].anchor_text, "Link 7");

    let by_source = handle
        .links(LinkQuery {
            classification: LinkClassification::Internal,
            search: Some(host.to_owned()),
            cursor: None,
            limit: 10,
        })
        .await
        .expect("search source");
    assert_eq!(by_source.items.len(), 8);

    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(
        reader
            .links(LinkQuery {
                classification: LinkClassification::Internal,
                search: Some("LINK 7".to_owned()),
                cursor: None,
                limit: 10,
            })
            .expect("reader search"),
        by_anchor
    );
}

#[tokio::test]
async fn cancel_stops_a_running_crawl_finalizes_cancelled_outputs_and_cannot_repeat() {
    let fixture = FixtureServer::start().await;
    let host = "links-cancel.test";
    let root = base_url(&fixture, host, "/");
    let slow = base_url(&fixture, host, "/slow");
    fixture.set_page(host, "/", &format!(r#"<a href="{slow}">Slow</a>"#));
    fixture.set_route(
        host,
        "/slow",
        RouteSpec::html("<html>slow</html>").delay_ms(1200),
    );
    let temp = TempDir::new("stage2-cancel");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while fixture.request_count("/slow") == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fixture.request_count("/slow"), 1);

    let started = Instant::now();
    let snapshot = tokio::time::timeout(Duration::from_secs(2), handle.cancel())
        .await
        .expect("cancel timeout")
        .expect("cancel result");
    assert!(
        started.elapsed() < Duration::from_millis(700),
        "cancel must abort the in-flight request promptly"
    );
    assert_eq!(snapshot.state, RunState::Cancelled);
    assert_eq!(snapshot.pause_reason, None);
    let wait_snapshot = wait_run(&handle, Duration::from_secs(2)).await;
    assert_eq!(wait_snapshot.state, RunState::Cancelled);

    let second = handle.cancel().await.expect_err("second cancel rejected");
    assert_eq!(second.code(), "invalid_state_transition");
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.state, RunState::Cancelled);
    assert_eq!(manifest.counts.done, 1);
    assert!(run_dir.join("links/internal.csv").is_file());
    assert!(run_dir.join("logs/run.log").is_file());
    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(
        reader.snapshot().expect("reader snapshot").state,
        RunState::Cancelled
    );

    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let (state, in_flight): (String, i64) = connection
        .query_row(
            "SELECT state, (SELECT COUNT(*) FROM urls WHERE state = 'in_flight')
             FROM run WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("run state");
    assert_eq!(state, "cancelled");
    assert_eq!(in_flight, 0);
}

#[tokio::test]
async fn cross_host_in_scope_redirect_queues_target_and_attributes_links_to_final_host() {
    let fixture = FixtureServer::start().await;
    let host_a = "www.cross-host.test";
    let host_b = "blog.cross-host.test";
    let root = base_url(&fixture, host_a, "/start");
    let target = base_url(&fixture, host_b, "/page");
    let final_a = base_url(&fixture, host_a, "/final");
    let outside = "https://outside.invalid/resource";
    fixture.set_redirect(host_a, "/start", &target);
    fixture.set_page(
        host_b,
        "/page",
        &format!(
            r#"<html><body><a href="{final_a}">Final</a><a href="{outside}">Out</a></body></html>"#
        ),
    );
    fixture.set_page(host_a, "/final", "<html>final</html>");

    let temp = TempDir::new("stage2-cross-host-redirect");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 3);
    assert_eq!(fixture.request_count("/start"), 1);
    assert_eq!(fixture.request_count("/page"), 1);
    assert_eq!(fixture.request_count("/final"), 1);

    let subdomains = handle.subdomains().await.expect("subdomains");
    let www = subdomains
        .active
        .iter()
        .find(|record| record.host == host_a)
        .expect("www record");
    assert!(www.is_root);
    assert_eq!((www.discovered_urls, www.crawled_urls), (2, 2));
    let blog = subdomains
        .active
        .iter()
        .find(|record| record.host == host_b)
        .expect("blog record");
    assert!(!blog.is_root);
    assert_eq!((blog.discovered_urls, blog.crawled_urls), (1, 1));

    let internal = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await
        .expect("internal links");
    assert!(internal.items.iter().any(|link| {
        link.source_url == root
            && link.target_url == target
            && link.kind == multicrawler_crawler::LinkKind::Redirect
    }));
    let attributed = internal
        .items
        .iter()
        .find(|link| {
            link.source_url == target
                && link.target_url == final_a
                && link.kind == multicrawler_crawler::LinkKind::Link
        })
        .expect("link from redirected host attributed to final URL");
    assert_eq!(attributed.source_host, host_b);
    assert_eq!(attributed.target_host, host_a);

    let external = handle
        .links(LinkQuery::new(LinkClassification::External))
        .await
        .expect("external links");
    let outside_row = external
        .items
        .iter()
        .find(|link| link.target_url == outside)
        .expect("external link row");
    assert_eq!(outside_row.source_url, target);
    assert_eq!(outside_row.source_host, host_b);

    let (_, external_rows) = read_csv_rows(&run_dir.join("links/external.csv"));
    assert_eq!(external_rows.len(), 1);
    assert_eq!(external_rows[0].get(0), Some(target.as_str()));
    assert_eq!(external_rows[0].get(4), Some(host_b));
}

#[tokio::test]
async fn cross_host_redirect_chain_shares_ten_hop_limit() {
    let fixture = FixtureServer::start().await;
    let port = fixture.addr.port();
    let hosts: Vec<String> = (0..=11)
        .map(|index| format!("h{index}.chain.test"))
        .collect();
    // 11 redirect responses are fetched (h0..h10); h10's redirect is the
    // 11th hop and must fail the claim instead of queuing h11.
    for index in 0..=10 {
        let target = format!("http://{}:{port}/step{}", hosts[index + 1], index + 1);
        fixture.set_redirect(&hosts[index], &format!("/step{index}"), &target);
    }
    let root = format!("http://{}:{port}/step0", hosts[0]);
    let temp = TempDir::new("stage2-cross-chain");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert!(snapshot.progress.failed >= 1);
    let total_requests: usize = fixture.requests().len();
    assert_eq!(total_requests, 11, "10 hops followed, 11th redirect fails");
    let h11 = format!("http://{}:{port}/step11", hosts[11]);
    assert_eq!(fixture.request_count("/step11"), 0);
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let failed_error: String = connection
        .query_row(
            "SELECT error FROM urls WHERE canonical_url = ?1 AND state = 'failed'",
            [format!("http://{}:{port}/step10", hosts[10])],
            |row| row.get(0),
        )
        .expect("failing hop row");
    assert!(
        failed_error.to_ascii_lowercase().contains("redirect limit"),
        "unexpected error: {failed_error}"
    );
    assert!(
        connection
            .query_row(
                "SELECT COUNT(*) FROM urls WHERE canonical_url = ?1",
                [&h11],
                |row| row.get::<_, i64>(0)
            )
            .expect("h11 row count")
            == 0
    );
}

#[tokio::test]
async fn cross_host_redirect_loop_fails_with_redirect_limit() {
    let fixture = FixtureServer::start().await;
    let port = fixture.addr.port();
    let host_a = "loop-a.loop.test";
    let host_b = "loop-b.loop.test";
    let url_a = format!("http://{host_a}:{port}/a");
    let url_b = format!("http://{host_b}:{port}/b");
    fixture.set_redirect(host_a, "/a", &url_b);
    fixture.set_redirect(host_b, "/b", &url_a);

    let temp = TempDir::new("stage2-cross-loop");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&url_a), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.failed, 1);
    assert_eq!(fixture.requests().len(), 2);
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let error: String = connection
        .query_row(
            "SELECT error FROM urls WHERE canonical_url = ?1 AND state = 'failed'",
            [&url_b],
            |row| row.get(0),
        )
        .expect("loop failure row");
    assert!(
        error.to_ascii_lowercase().contains("redirect"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn excluding_cross_host_redirect_target_mid_fetch_aborts_and_moves_edge_to_excluded() {
    let fixture = FixtureServer::start().await;
    let host_a = "www.cross-excl.test";
    let host_b = "slow.cross-excl.test";
    let root = base_url(&fixture, host_a, "/redirect");
    let slow = base_url(&fixture, host_b, "/slow");
    fixture.set_redirect(host_a, "/redirect", &slow);
    fixture.set_route(
        host_b,
        "/slow",
        RouteSpec::html(r#"<a href="https://outside.invalid/">Out</a>"#).delay_ms(1500),
    );

    let temp = TempDir::new("stage2-cross-host-exclude");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while fixture.request_count("/slow") == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fixture.request_count("/slow"), 1);

    let excluded = handle
        .exclude_subdomain(host_b)
        .await
        .expect("exclude redirected host");
    assert!(excluded.excluded_at.is_some());
    assert_eq!(excluded.discovered_urls, 1);
    assert_eq!(excluded.crawled_urls, 0);

    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(snapshot.progress.excluded, 1);
    let row = url_row_state(&run_dir, &slow);
    assert_eq!(row.0, "excluded");

    let (_, internal_rows) = read_csv_rows(&run_dir.join("links/internal.csv"));
    assert!(
        internal_rows.is_empty(),
        "redirect edge to excluded host must leave internal.csv"
    );
    let (_, excluded_rows) = read_csv_rows(&run_dir.join("links/excluded.csv"));
    assert_eq!(excluded_rows.len(), 1);
    assert_eq!(excluded_rows[0].get(0), Some(root.as_str()));
    assert_eq!(excluded_rows[0].get(1), Some(slow.as_str()));
    assert_eq!(excluded_rows[0].get(3), Some("redirect"));
    assert_eq!(excluded_rows[0].get(7), Some("target_host_excluded"));
    let (_, external_rows) = read_csv_rows(&run_dir.join("links/external.csv"));
    assert!(
        external_rows.is_empty(),
        "excluded page body must not contribute links"
    );
}

#[tokio::test]
async fn asset_discovered_before_page_is_upgraded_and_crawled() {
    let fixture = FixtureServer::start().await;
    let host = "asset-upgrade.test";
    let root = base_url(&fixture, host, "/");
    let next = base_url(&fixture, host, "/next");
    let shared = base_url(&fixture, host, "/shared");
    fixture.set_page(
        host,
        "/",
        &format!(r#"<img src="{shared}"><a href="{next}">Next</a>"#),
    );
    fixture.set_page(host, "/next", &format!(r#"<a href="{shared}">Shared</a>"#));
    fixture.set_page(host, "/shared", "<html>shared page</html>");

    let temp = TempDir::new("stage2-asset-page");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run(&run_dir, spec_for(&root), RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 3);
    assert_eq!(fixture.request_count("/shared"), 1);
    let (state, kind): (String, String) = {
        let connection = rusqlite::Connection::open_with_flags(
            run_dir.join("run.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("db");
        connection
            .query_row(
                "SELECT state, kind FROM urls WHERE canonical_url = ?1",
                [&shared],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("shared row")
    };
    assert_eq!((kind.as_str(), state.as_str()), ("page", "done"));
}

#[tokio::test]
async fn request_delay_spaces_same_origin_request_starts() {
    let fixture = FixtureServer::start().await;
    let host = "pacing-delay.test";
    let root = base_url(&fixture, host, "/");
    let a = base_url(&fixture, host, "/a");
    let b = base_url(&fixture, host, "/b");
    fixture.set_page(
        host,
        "/",
        &format!(r#"<a href="{a}">A</a><a href="{b}">B</a>"#),
    );
    fixture.set_page(host, "/a", "<html>a</html>");
    fixture.set_page(host, "/b", "<html>b</html>");

    let temp = TempDir::new("stage2-pacing");
    let run_dir = temp.run_dir("run");
    let mut spec = spec_for(&root);
    spec.request_delay_ms = 200;
    let (handle, _events) = start_run(&run_dir, spec, RunSecrets::default()).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 3);
    let mut times: Vec<_> = fixture
        .requests()
        .into_iter()
        .map(|request| (request.path, request.at))
        .collect();
    times.sort_by_key(|(_, at)| *at);
    assert_eq!(times.len(), 3);
    for pair in times.windows(2) {
        let gap = pair[1].1.saturating_duration_since(pair[0].1);
        assert!(
            gap >= Duration::from_millis(150),
            "requests {:?} -> {:?} spaced only {gap:?}",
            pair[0].0,
            pair[1].0
        );
    }
}

#[tokio::test]
async fn saturated_event_channel_does_not_drop_terminal_events() {
    let fixture = FixtureServer::start().await;
    let host = "events-critical.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(host, "/", "<html>events</html>");

    let temp = TempDir::new("stage2-events-critical");
    let run_dir = temp.run_dir("run");
    let (events_tx, mut events_rx) = mpsc::channel(1);
    let handle = CrawlRun::start(
        &run_dir,
        spec_for(&root),
        RunSecrets::default(),
        RequestGate::new(2),
        events_tx,
    )
    .await
    .expect("start run");

    // Let the bounded channel saturate before any receiver reads it.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_finished = false;
    let mut saw_terminal_state = false;
    while Instant::now() < deadline && !saw_finished {
        match tokio::time::timeout(Duration::from_millis(200), events_rx.recv()).await {
            Ok(Some(RunEvent::RunFinished { state, .. })) => {
                assert!(state.is_terminal());
                saw_finished = true;
            }
            Ok(Some(RunEvent::RunStateChanged { state, .. })) => {
                if state.is_terminal() {
                    saw_terminal_state = true;
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {}
        }
    }
    assert!(
        saw_finished,
        "terminal run_finished event must be delivered"
    );
    let snapshot = wait_run(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert!(
        saw_terminal_state,
        "terminal run_state_changed event must be delivered"
    );
}
