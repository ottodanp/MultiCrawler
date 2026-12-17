mod fixture_server;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::config::CrawlRunSpec;
use multicrawler_crawler::http::{HttpSession, HttpTimeouts};
use multicrawler_crawler::robots::{
    PRODUCT_TOKEN, ROBOTS_BODY_LIMIT, RobotsLoader, RobotsRules, origin_key,
};
use multicrawler_crawler::store::Store;
use multicrawler_crawler::store::queries::RobotsOutcome;
use multicrawler_crawler::url_scope::canonicalize_url;
use multicrawler_crawler::{CrawlRun, RequestGate, RunSecrets, RunState};
use tokio::sync::mpsc;
use url::Url;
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

fn spec_for(root_url: &str) -> CrawlRunSpec {
    CrawlRunSpec {
        run_id: Some("01900000-0000-7000-8000-000000000301".to_owned()),
        root_url: root_url.to_owned(),
        ..CrawlRunSpec::default()
    }
}

fn url_for(fixture: &FixtureServer, host: &str, path: &str) -> Url {
    let raw = format!("http://{host}:{}{path}", fixture.addr.port());
    canonicalize_url(&raw).expect("fixture URL")
}

#[test]
fn parser_table_matches_rfc9309_contract() {
    // Named group overrides `*`.
    let rules = RobotsRules::from_body(
        "User-agent: *\nDisallow: /\n\nUser-agent: MultiCrawler\nAllow: /\nDisallow: /private\n",
    );
    assert_eq!(PRODUCT_TOKEN, "MultiCrawler");
    assert!(rules.is_allowed_path("/"));
    assert!(!rules.is_allowed_path("/private/page"));

    // Multiple matching groups merge.
    let rules = RobotsRules::from_body(
        "User-agent: MultiCrawler\nDisallow: /a\n\nUser-agent: MultiCrawler\nDisallow: /b\n",
    );
    assert!(!rules.is_allowed_path("/a/x"));
    assert!(!rules.is_allowed_path("/b/x"));
    assert!(rules.is_allowed_path("/c"));

    // Longest rule wins.
    let rules = RobotsRules::from_body(
        "User-agent: *\nDisallow: /a\nAllow: /a/b\nDisallow: /x\nAllow: /x/\n",
    );
    assert!(rules.is_allowed_path("/a/b/c"));
    assert!(!rules.is_allowed_path("/a/c"));
    assert!(rules.is_allowed_path("/x/y"));
    assert!(rules.is_allowed_path("/other"));

    // Equal-length Allow/Disallow tie allows.
    let rules = RobotsRules::from_body("User-agent: *\nDisallow: /tie\nAllow: /tie\n");
    assert!(rules.is_allowed_path("/tie"));

    // `*` and `$` wildcards.
    let rules = RobotsRules::from_body("User-agent: *\nDisallow: /*.pdf$\nDisallow: /fish*.php\n");
    assert!(!rules.is_allowed_path("/docs/file.pdf"));
    assert!(rules.is_allowed_path("/docs/file.pdf?download=1"));
    assert!(!rules.is_allowed_path("/fish.php"));
    assert!(!rules.is_allowed_path("/fish/chips.php"));
    assert!(rules.is_allowed_path("/fish/chips.txt"));

    // Query string is part of the match.
    let rules = RobotsRules::from_body("User-agent: *\nDisallow: /search?q=\n");
    assert!(!rules.is_allowed_path("/search?q=rust"));
    assert!(rules.is_allowed_path("/search?b=1"));

    // Invalid lines ignored; BOM and CRLF accepted.
    let rules = RobotsRules::from_body(
        "\u{FEFF}User-agent: *\r\nInvalid line without colon\r\nDisallow: /secret\r\n",
    );
    assert!(!rules.is_allowed_path("/secret"));
    assert!(rules.is_allowed_path("/public"));

    // Percent normalization in rule and request paths.
    let rules = RobotsRules::from_body("User-agent: *\nDisallow: /%7Euser\n");
    assert!(!rules.is_allowed_path("/~user"));
    assert!(!rules.is_allowed_path("/%7Euser"));

    // Crawl-delay 120 seconds is preserved without clamping.
    let rules =
        RobotsRules::from_body("User-agent: MultiCrawler\nCrawl-delay: 120\nDisallow: /x\n");
    assert_eq!(rules.crawl_delay(), Some(Duration::from_secs(120)));
    assert_eq!(rules.outcome(), RobotsOutcome::Rules);

    let allow_all = RobotsRules::allow_all();
    assert!(allow_all.is_allowed_path("/anything"));
    assert_eq!(allow_all.outcome(), RobotsOutcome::AllowAll);
    let disallow_all = RobotsRules::disallow_all();
    assert!(!disallow_all.is_allowed_path("/anything"));
    assert!(disallow_all.is_allowed_path("/robots.txt"));
    assert_eq!(disallow_all.outcome(), RobotsOutcome::DisallowAll);
}

#[test]
fn cached_rules_round_trip_preserves_policy_and_delay() {
    let rules =
        RobotsRules::from_body("User-agent: MultiCrawler\nCrawl-delay: 120\nDisallow: /private\n");
    let cached = rules.to_cached(
        "http://example.test:8080",
        "2026-12-16T00:00:00.000Z".to_owned(),
    );
    assert_eq!(cached.outcome, RobotsOutcome::Rules);
    assert_eq!(cached.crawl_delay_ms, Some(120_000));
    let restored = RobotsRules::from_cached(&cached);
    assert_eq!(restored.outcome(), RobotsOutcome::Rules);
    assert_eq!(restored.crawl_delay(), Some(Duration::from_secs(120)));
    assert!(!restored.is_allowed_path("/private/page"));

    let allow_all = RobotsRules::allow_all();
    let cached = allow_all.to_cached("http://a.test", "now".to_owned());
    assert_eq!(
        RobotsRules::from_cached(&cached).outcome(),
        RobotsOutcome::AllowAll
    );
    let disallow_all = RobotsRules::disallow_all();
    let cached = disallow_all.to_cached("http://b.test", "now".to_owned());
    assert_eq!(
        RobotsRules::from_cached(&cached).outcome(),
        RobotsOutcome::DisallowAll
    );
}

#[tokio::test]
async fn loader_fetches_200_rules_caches_per_origin_and_preserves_crawl_delay() {
    let fixture = FixtureServer::start().await;
    let host = "robots-200.test";
    fixture.set_robots(
        host,
        200,
        "User-agent: MultiCrawler\nCrawl-delay: 120\nDisallow: /private\n",
    );
    let temp = TempDir::new("robots-200");
    let run_dir = temp.run_dir("run");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    let spec = spec_for(&format!("http://{host}:{}/", fixture.addr.port()));
    let session = HttpSession::for_robots(&spec).expect("robots session");
    let loader = RobotsLoader::with_session(session);
    let gate = RequestGate::new(2);
    let target = url_for(&fixture, host, "/private/page");
    let rules = loader
        .rules_for(&target, &store, &gate)
        .await
        .expect("rules");
    assert_eq!(rules.outcome(), RobotsOutcome::Rules);
    assert!(!rules.is_allowed(&target));
    assert_eq!(rules.crawl_delay(), Some(Duration::from_secs(120)));
    assert_eq!(fixture.request_count("/robots.txt"), 1);

    let cached = store
        .cached_robots(&origin_key(&target))
        .expect("cache read")
        .expect("cache row");
    assert_eq!(cached.outcome, RobotsOutcome::Rules);
    assert_eq!(cached.crawl_delay_ms, Some(120_000));

    let other = url_for(&fixture, host, "/private/other");
    let cached_rules = loader
        .rules_for(&other, &store, &gate)
        .await
        .expect("cached rules");
    assert!(!cached_rules.is_allowed(&other));
    assert_eq!(
        fixture.request_count("/robots.txt"),
        1,
        "second origin URL must use the cached rules"
    );
}

#[tokio::test]
async fn loader_treats_404_and_403_as_allow_all_without_retry() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("robots-allow");
    let run_dir = temp.run_dir("run");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    let gate = RequestGate::new(2);
    for status in [404_u16, 403_u16] {
        let host = format!("robots-allow-{status}.test");
        fixture.set_robots(&host, status, "User-agent: *\nDisallow: /\n");
        let spec = spec_for(&format!("http://{host}:{}/", fixture.addr.port()));
        let session = HttpSession::for_robots(&spec).expect("session");
        let loader = RobotsLoader::with_session(session);
        let target = url_for(&fixture, &host, "/anything");
        let rules = loader
            .rules_for(&target, &store, &gate)
            .await
            .expect("rules");
        assert_eq!(rules.outcome(), RobotsOutcome::AllowAll, "status {status}");
        assert!(rules.is_allowed(&target), "status {status}");
        assert_eq!(
            fixture
                .requests_for_host(&host)
                .iter()
                .filter(|request| request.path == "/robots.txt")
                .count(),
            1
        );
        assert_eq!(
            store
                .cached_robots(&origin_key(&target))
                .expect("cache")
                .expect("row")
                .outcome,
            RobotsOutcome::AllowAll
        );
    }
}

#[tokio::test]
async fn loader_treats_429_and_5xx_as_unreachable_after_three_attempts() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("robots-unreachable");
    let run_dir = temp.run_dir("run");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    let gate = RequestGate::new(2);
    for status in [429_u16, 500_u16, 503_u16] {
        let host = format!("robots-{status}.test");
        fixture.set_route(
            &host,
            "/robots.txt",
            RouteSpec::text("User-agent: *\nDisallow: /\n").status(status),
        );
        let spec = spec_for(&format!("http://{host}:{}/", fixture.addr.port()));
        let session = HttpSession::for_robots(&spec).expect("session");
        let loader = RobotsLoader::with_session(session);
        let target = url_for(&fixture, &host, "/anything");
        let rules = loader
            .rules_for(&target, &store, &gate)
            .await
            .expect("rules");
        assert_eq!(
            rules.outcome(),
            RobotsOutcome::DisallowAll,
            "status {status}"
        );
        assert!(!rules.is_allowed(&target), "status {status}");
        assert_eq!(
            fixture
                .requests_for_host(&host)
                .iter()
                .filter(|request| request.path == "/robots.txt")
                .count(),
            3,
            "status {status}"
        );
        assert_eq!(
            store
                .cached_robots(&origin_key(&target))
                .expect("cache")
                .expect("row")
                .outcome,
            RobotsOutcome::DisallowAll
        );
    }
}

#[tokio::test]
async fn loader_treats_timeout_as_unreachable_after_retries() {
    let fixture = FixtureServer::start().await;
    let host = "robots-timeout.test";
    fixture.set_route(
        host,
        "/robots.txt",
        RouteSpec::text("User-agent: *\nDisallow: /\n").delay_ms(400),
    );
    let temp = TempDir::new("robots-timeout");
    let run_dir = temp.run_dir("run");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    let spec = spec_for(&format!("http://{host}:{}/", fixture.addr.port()));
    let session = HttpSession::for_robots_with_timeouts(
        &spec,
        HttpTimeouts {
            connect: Duration::from_millis(500),
            response_headers: Duration::from_millis(60),
            body_idle: Duration::from_millis(60),
            total: Duration::from_secs(2),
        },
    )
    .expect("session");
    let loader = RobotsLoader::with_session(session);
    let gate = RequestGate::new(2);
    let target = url_for(&fixture, host, "/page");
    let started = Instant::now();
    let rules = loader
        .rules_for(&target, &store, &gate)
        .await
        .expect("rules");
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(rules.outcome(), RobotsOutcome::DisallowAll);
    assert!(!rules.is_allowed(&target));
    assert_eq!(fixture.request_count("/robots.txt"), 3);
}

#[tokio::test]
async fn loader_handles_five_redirect_hops_and_treats_sixth_as_unavailable() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("robots-redirects");
    let run_dir = temp.run_dir("run");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    let gate = RequestGate::new(2);
    let port = fixture.addr.port();

    let host5 = "robots-5.test";
    fixture.set_redirect(host5, "/robots.txt", &format!("http://{host5}:{port}/r1"));
    for index in 1..5 {
        fixture.set_redirect(
            host5,
            &format!("/r{index}"),
            &format!("http://{host5}:{port}/r{}", index + 1),
        );
    }
    fixture.set_route(
        host5,
        "/r5",
        RouteSpec::text("User-agent: *\nDisallow: /blocked\n"),
    );
    let spec5 = spec_for(&format!("http://{host5}:{port}/"));
    let loader5 = RobotsLoader::with_session(HttpSession::for_robots(&spec5).expect("session"));
    let target5 = url_for(&fixture, host5, "/blocked/page");
    let rules5 = loader5
        .rules_for(&target5, &store, &gate)
        .await
        .expect("rules");
    assert_eq!(rules5.outcome(), RobotsOutcome::Rules);
    assert!(!rules5.is_allowed(&target5));
    assert_eq!(fixture.request_count("/r5"), 1);

    let host6 = "robots-6.test";
    fixture.set_redirect(host6, "/robots.txt", &format!("http://{host6}:{port}/r1"));
    for index in 1..6 {
        fixture.set_redirect(
            host6,
            &format!("/r{index}"),
            &format!("http://{host6}:{port}/r{}", index + 1),
        );
    }
    fixture.set_route(
        host6,
        "/r6",
        RouteSpec::text("User-agent: *\nDisallow: /blocked\n"),
    );
    let spec6 = spec_for(&format!("http://{host6}:{port}/"));
    let loader6 = RobotsLoader::with_session(HttpSession::for_robots(&spec6).expect("session"));
    let target6 = url_for(&fixture, host6, "/blocked/page");
    let rules6 = loader6
        .rules_for(&target6, &store, &gate)
        .await
        .expect("rules");
    assert_eq!(rules6.outcome(), RobotsOutcome::AllowAll);
    assert!(rules6.is_allowed(&target6));
    assert_eq!(
        fixture.request_count("/r6"),
        0,
        "sixth redirect must not be followed"
    );
}

#[tokio::test]
async fn robots_off_makes_no_robots_request_and_fetches_disallowed_pages() {
    let fixture = FixtureServer::start().await;
    let host = "robots-off.test";
    let port = fixture.addr.port();
    fixture.set_page(
        host,
        "/",
        r#"<html><body><a href="/disallowed">Blocked</a></body></html>"#,
    );
    fixture.set_page(host, "/disallowed", "<html><body>content</body></html>");
    fixture.set_robots(host, 200, "User-agent: *\nDisallow: /\n");
    let temp = TempDir::new("robots-off");
    let run_dir = temp.run_dir("run");
    let (events_tx, _events_rx) = mpsc::channel(256);
    let spec = spec_for(&format!("http://{host}:{port}/"));
    let handle = CrawlRun::start(
        &run_dir,
        spec,
        RunSecrets::default(),
        RequestGate::new(2),
        events_tx,
    )
    .await
    .expect("start run");
    let snapshot = tokio::time::timeout(Duration::from_secs(5), handle.wait())
        .await
        .expect("wait timeout")
        .expect("run result");
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 2);
    assert_eq!(
        fixture.request_count("/robots.txt"),
        0,
        "robots.txt must not be requested when robots is off"
    );
    assert_eq!(fixture.request_count("/disallowed"), 1);
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let cache_count: i64 = connection
        .query_row("SELECT COUNT(*) FROM robots_cache", [], |row| row.get(0))
        .expect("cache count");
    assert_eq!(cache_count, 0);
}

#[tokio::test]
async fn robots_on_skips_disallowed_page_and_asset_and_uses_cookieless_robots_requests() {
    let fixture = FixtureServer::start().await;
    let host = "robots-on.test";
    let port = fixture.addr.port();
    fixture.set_page(
        host,
        "/",
        r#"<html><body>
            <a href="/allowed">Allowed</a>
            <a href="/disallowed">Disallowed</a>
            <img src="/secret.png">
        </body></html>"#,
    );
    fixture.set_page(host, "/allowed", "<html><body>allowed</body></html>");
    fixture.set_page(host, "/disallowed", "<html><body>hidden</body></html>");
    fixture.set_robots(
        host,
        200,
        "User-agent: *\nDisallow: /disallowed\nDisallow: /secret.png\n",
    );
    let temp = TempDir::new("robots-on");
    let run_dir = temp.run_dir("run");
    let (events_tx, _events_rx) = mpsc::channel(256);
    let mut spec = spec_for(&format!("http://{host}:{port}/"));
    spec.respect_robots_txt = true;
    let canary = "robots-cookie-canary-7788";
    let handle = CrawlRun::start(
        &run_dir,
        spec,
        RunSecrets {
            imported_cookie_header: Some(format!("session={canary}")),
        },
        RequestGate::new(2),
        events_tx,
    )
    .await
    .expect("start run");
    let snapshot = tokio::time::timeout(Duration::from_secs(5), handle.wait())
        .await
        .expect("wait timeout")
        .expect("run result");
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 2);
    assert_eq!(fixture.request_count("/robots.txt"), 1);
    assert_eq!(fixture.request_count("/allowed"), 1);
    assert_eq!(fixture.request_count("/disallowed"), 0);
    assert_eq!(fixture.request_count("/secret.png"), 0);
    let robots_request = fixture
        .requests()
        .into_iter()
        .find(|request| request.path == "/robots.txt")
        .expect("robots request recorded");
    assert_eq!(
        robots_request.cookie, None,
        "robots fetch must not send browser cookies"
    );

    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let disallowed: (String, String) = connection
        .query_row(
            "SELECT kind, state FROM urls WHERE canonical_url LIKE '%/disallowed'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("disallowed row");
    assert_eq!(disallowed, ("page".to_owned(), "skipped".to_owned()));
    let reason: String = connection
        .query_row(
            "SELECT skip_reason FROM urls WHERE canonical_url LIKE '%/disallowed'",
            [],
            |row| row.get(0),
        )
        .expect("skip reason");
    assert_eq!(reason, "robots_disallowed");
    let asset: (String, String, String) = connection
        .query_row(
            "SELECT kind, state, skip_reason FROM urls WHERE canonical_url LIKE '%/secret.png'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("asset row");
    assert_eq!(
        asset,
        (
            "asset".to_owned(),
            "skipped".to_owned(),
            "robots_disallowed".to_owned()
        )
    );
    let cache_rows: i64 = connection
        .query_row("SELECT COUNT(*) FROM robots_cache", [], |row| row.get(0))
        .expect("cache rows");
    assert_eq!(cache_rows, 1);
}

#[tokio::test]
async fn loader_treats_408_as_unavailable_without_retry() {
    let fixture = FixtureServer::start().await;
    let host = "robots-408.test";
    fixture.set_route(
        host,
        "/robots.txt",
        RouteSpec::text("User-agent: *\nDisallow: /\n").status(408),
    );
    let temp = TempDir::new("robots-408");
    let run_dir = temp.run_dir("run");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    let spec = spec_for(&format!("http://{host}:{}/", fixture.addr.port()));
    let session = HttpSession::for_robots(&spec).expect("robots session");
    let loader = RobotsLoader::with_session(session);
    let gate = RequestGate::new(2);
    let target = url_for(&fixture, host, "/page");
    let rules = loader
        .rules_for(&target, &store, &gate)
        .await
        .expect("rules");
    assert_eq!(rules.outcome(), RobotsOutcome::AllowAll);
    assert!(rules.is_allowed(&target));
    assert_eq!(
        fixture.request_count("/robots.txt"),
        1,
        "408 must not be retried into disallow-all"
    );
}

#[tokio::test]
async fn loader_parses_prefix_of_oversized_2xx_robots_body() {
    let fixture = FixtureServer::start().await;
    let host = "robots-large.test";
    let mut body = String::from("User-agent: *\nDisallow: /private/\n");
    body.push_str(&"#".repeat(ROBOTS_BODY_LIMIT + 64 * 1024));
    fixture.set_robots(host, 200, &body);
    let temp = TempDir::new("robots-large");
    let run_dir = temp.run_dir("run");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    let spec = spec_for(&format!("http://{host}:{}/", fixture.addr.port()));
    let session = HttpSession::for_robots(&spec).expect("robots session");
    let loader = RobotsLoader::with_session(session);
    let gate = RequestGate::new(2);
    let target = url_for(&fixture, host, "/private/page");
    let rules = loader
        .rules_for(&target, &store, &gate)
        .await
        .expect("rules");
    assert_eq!(rules.outcome(), RobotsOutcome::Rules);
    assert!(!rules.is_allowed(&target));
    let cached = store
        .cached_robots(&origin_key(&target))
        .expect("cached lookup")
        .expect("cached rules");
    assert!(
        cached
            .body
            .as_deref()
            .is_some_and(|body| body.len() <= ROBOTS_BODY_LIMIT),
        "cached robots body must be bounded to the parse prefix"
    );
}

#[tokio::test]
async fn robots_redirect_out_of_scope_is_not_fetched() {
    let fixture = FixtureServer::start().await;
    let port = fixture.addr.port();
    let host = "robots-scope.test";
    let other = "other-robots-scope.test";
    fixture.set_redirect(
        host,
        "/robots.txt",
        &format!("http://{other}:{port}/robots.txt"),
    );
    fixture.set_robots(other, 200, "User-agent: *\nDisallow: /\n");
    let temp = TempDir::new("robots-scope");
    let run_dir = temp.run_dir("run");
    let store = Store::open_in_run_dir(&run_dir).expect("store");
    let spec = spec_for(&format!("http://{host}:{port}/"));
    let loader = RobotsLoader::new(&spec).expect("loader");
    let gate = RequestGate::new(2);
    let target = url_for(&fixture, host, "/page");
    let rules = loader
        .rules_for(&target, &store, &gate)
        .await
        .expect("rules");
    assert_eq!(rules.outcome(), RobotsOutcome::AllowAll);
    assert!(
        fixture.requests_for_host(other).is_empty(),
        "robots redirect must not fetch an external host"
    );
    assert_eq!(fixture.request_count("/robots.txt"), 1);
}

#[tokio::test]
async fn cancel_aborts_in_flight_robots_fetch_promptly() {
    let fixture = FixtureServer::start().await;
    let host = "robots-cancel.test";
    let port = fixture.addr.port();
    fixture.set_page(host, "/", "<html><body>home</body></html>");
    fixture.set_route(
        host,
        "/robots.txt",
        RouteSpec::text("User-agent: *\nDisallow: /\n").delay_ms(2000),
    );
    let temp = TempDir::new("robots-cancel");
    let run_dir = temp.run_dir("run");
    let (events_tx, _events_rx) = mpsc::channel(64);
    let mut spec = spec_for(&format!("http://{host}:{port}/"));
    spec.respect_robots_txt = true;
    let handle = CrawlRun::start(
        &run_dir,
        spec,
        RunSecrets::default(),
        RequestGate::new(2),
        events_tx,
    )
    .await
    .expect("start run");
    let deadline = Instant::now() + Duration::from_secs(5);
    while fixture.request_count("/robots.txt") == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fixture.request_count("/robots.txt"), 1);
    let started = Instant::now();
    let snapshot = tokio::time::timeout(Duration::from_secs(2), handle.cancel())
        .await
        .expect("cancel timeout")
        .expect("cancel result");
    assert!(
        started.elapsed() < Duration::from_millis(700),
        "cancel must abort a slow robots fetch promptly"
    );
    assert_eq!(snapshot.state, RunState::Cancelled);
    assert_eq!(fixture.request_count("/"), 0);
}

#[tokio::test]
async fn robots_requests_honor_request_delay_pacing() {
    let fixture = FixtureServer::start().await;
    let host = "robots-pacing.test";
    let port = fixture.addr.port();
    fixture.set_page(host, "/", "<html><body>home</body></html>");
    fixture.set_robots(host, 200, "User-agent: *\nAllow: /\n");
    let temp = TempDir::new("robots-pacing");
    let run_dir = temp.run_dir("run");
    let (events_tx, _events_rx) = mpsc::channel(64);
    let mut spec = spec_for(&format!("http://{host}:{port}/"));
    spec.respect_robots_txt = true;
    spec.request_delay_ms = 200;
    let handle = CrawlRun::start(
        &run_dir,
        spec,
        RunSecrets::default(),
        RequestGate::new(2),
        events_tx,
    )
    .await
    .expect("start run");
    let snapshot = tokio::time::timeout(Duration::from_secs(10), handle.wait())
        .await
        .expect("wait timeout")
        .expect("run result");
    assert_eq!(snapshot.state, RunState::Completed);
    let requests = fixture.requests();
    let robots = requests
        .iter()
        .find(|request| request.path == "/robots.txt")
        .expect("robots request");
    let page = requests
        .iter()
        .find(|request| request.path == "/")
        .expect("page request");
    let gap = if page.at >= robots.at {
        page.at.saturating_duration_since(robots.at)
    } else {
        robots.at.saturating_duration_since(page.at)
    };
    assert!(
        gap >= Duration::from_millis(150),
        "robots.txt and page requests spaced only {gap:?}"
    );
}
