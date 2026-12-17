mod fixture_server;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::flags::{
    CompiledPatternSets, MAX_MATCHES_PER_PAGE, MAX_SCAN_TEXT_BYTES, decode_body, scan_http_page,
};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::{
    CrawlError, CrawlHandle, CrawlRun, CrawlRunSpec, LinkClassification, LinkQuery, MatchQuery,
    Pattern, PatternKind, PatternSet, RequestGate, RunEvent, RunReader, RunSecrets, RunState,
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

fn pattern_set(name: &str, patterns: Vec<Pattern>) -> PatternSet {
    PatternSet {
        pattern_set_id: "01900000-0000-7000-8000-000000000001".to_owned(),
        name: name.to_owned(),
        patterns,
        created_at: "2026-12-16T00:00:00Z".to_owned(),
        updated_at: "2026-12-16T00:00:00Z".to_owned(),
    }
}

fn literal(pattern: &str, case_sensitive: bool) -> Pattern {
    Pattern {
        kind: PatternKind::Literal,
        pattern: pattern.to_owned(),
        case_sensitive,
    }
}

fn regex_pattern(pattern: &str) -> Pattern {
    Pattern {
        kind: PatternKind::Regex,
        pattern: pattern.to_owned(),
        case_sensitive: false,
    }
}

fn spec_for(root_url: &str, pattern_sets: Vec<PatternSet>) -> CrawlRunSpec {
    CrawlRunSpec {
        run_id: Some("01900000-0000-7000-8000-000000000601".to_owned()),
        site_id: Some("01900000-0000-7000-8000-000000000602".to_owned()),
        batch_id: Some("01900000-0000-7000-8000-000000000603".to_owned()),
        root_url: root_url.to_owned(),
        pattern_sets,
        ..CrawlRunSpec::default()
    }
}

async fn start_run_with(
    run_dir: &Path,
    root_url: &str,
    pattern_sets: Vec<PatternSet>,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(512);
    let handle = CrawlRun::start(
        run_dir,
        spec_for(root_url, pattern_sets),
        RunSecrets::default(),
        RequestGate::new(4),
        events_tx,
    )
    .await
    .expect("start run");
    (handle, events_rx)
}

async fn wait_run(handle: &CrawlHandle, timeout: Duration) -> multicrawler_crawler::RunSnapshot {
    tokio::time::timeout(timeout, handle.wait())
        .await
        .expect("run wait timed out")
        .expect("run result")
}

fn read_manifest(run_dir: &Path) -> RunManifest {
    serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read run.json"))
        .expect("parse manifest")
}

fn base_url(fixture: &FixtureServer, host: &str, path: &str) -> String {
    format!("http://{host}:{}{path}", fixture.addr.port())
}

async fn wait_for_request(fixture: &FixtureServer, path: &str, timeout: Duration) {
    let deadline = std::time::Instant::now() + timeout;
    while fixture.request_count(path) == 0 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fixture.request_count(path), 1, "expected request to {path}");
}

#[tokio::test]
async fn literal_regex_matches_context_jsonl_and_queries_match_contract() {
    let fixture = FixtureServer::start().await;
    let host = "flags-basic.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<html><body>
            <p>Welcome CAFÉ and café</p>
            <p>fl<span>ag</span>{AbC_123} token flag{abc_123}</p>
            <p>Case Sensitive VALUE value</p>
        </body></html>"#,
    );
    let sets = vec![pattern_set(
        "Flags",
        vec![
            literal("café", false),
            literal("VALUE", true),
            regex_pattern(r"(?i)flag\{[a-z0-9_]+\}"),
        ],
    )];
    let temp = TempDir::new("stage3-flags-basic");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run_with(&run_dir, &root, sets).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);

    let page = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(
        page,
        reader
            .matches(MatchQuery::default())
            .expect("reader matches")
    );
    let matches_by_pattern: Vec<(&str, &str)> = page
        .items
        .iter()
        .map(|row| (row.pattern.as_str(), row.r#match.as_str()))
        .collect();
    // Literal insensitive: CAFÉ and café.
    assert!(matches_by_pattern.contains(&("café", "CAFÉ")));
    assert!(matches_by_pattern.contains(&("café", "café")));
    // Literal case-sensitive: only VALUE, not value.
    assert!(matches_by_pattern.contains(&("VALUE", "VALUE")));
    assert_eq!(
        matches_by_pattern
            .iter()
            .filter(|(_, matched)| *matched == "value")
            .count(),
        0
    );
    // Regex inline (?i) matches both cases, including text split across inline tags.
    assert!(matches_by_pattern.contains(&(r"(?i)flag\{[a-z0-9_]+\}", "flag{AbC_123}")));
    assert!(matches_by_pattern.contains(&(r"(?i)flag\{[a-z0-9_]+\}", "flag{abc_123}")));
    assert_eq!(page.items.len(), 5);
    assert_eq!(page.coverage.pages_scanned, 1);
    assert_eq!(page.coverage.pages_partial, 0);
    assert_eq!(page.coverage.non_text_skipped, 0);
    assert_eq!(page.coverage.scan_failed, 0);
    assert_eq!(page.coverage.matches_truncated, 0);
    for row in &page.items {
        assert_eq!(row.pattern_set, "Flags");
        assert_eq!(row.url, root);
        assert_eq!(row.host, host);
        assert!(!row.context.contains("<span>"));
        assert!(row.context.contains(&row.r#match));
        assert!(!row.context.contains('\n'));
        assert!(row.context.chars().count() <= 300);
    }

    // Filters, search, and pagination.
    let searched = handle
        .matches(MatchQuery {
            pattern_set: Some("Flags".to_owned()),
            search: Some("VALUE".to_owned()),
            cursor: None,
            limit: 10,
        })
        .await
        .expect("searched matches");
    assert!(!searched.items.is_empty());
    assert!(searched.items.iter().any(|row| row.r#match == "VALUE"));
    for row in &searched.items {
        let haystack = format!(
            "{} {} {} {} {} {} {}",
            row.pattern_set, row.pattern, row.url, row.host, row.r#match, row.context, row.url
        )
        .to_lowercase();
        assert!(haystack.contains("value"));
    }
    let first_page = handle
        .matches(MatchQuery {
            limit: 2,
            ..MatchQuery::default()
        })
        .await
        .expect("first page");
    assert_eq!(first_page.items.len(), 2);
    let first_cursor = first_page.next_cursor.expect("cursor");
    let second_page = handle
        .matches(MatchQuery {
            cursor: Some(first_cursor),
            limit: 10,
            ..MatchQuery::default()
        })
        .await
        .expect("next page");
    assert_eq!(second_page.items.len(), 3);
    assert!(second_page.next_cursor.is_none());
    let mut all_matches: Vec<String> = first_page
        .items
        .iter()
        .chain(second_page.items.iter())
        .map(|row| row.r#match.clone())
        .collect();
    all_matches.sort();
    assert_eq!(all_matches.len(), 5);
    let other_set = handle
        .matches(MatchQuery {
            pattern_set: Some("Missing".to_owned()),
            ..MatchQuery::default()
        })
        .await
        .expect("missing set filter");
    assert!(other_set.items.is_empty());
    assert_eq!(other_set.coverage, page.coverage);

    // JSONL rows have exactly the contract fields and parse back.
    let matches_bytes = fs::read(run_dir.join("flags/matches.jsonl")).expect("matches jsonl");
    let lines: Vec<&[u8]> = matches_bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(lines.len(), 5);
    let expected_keys: BTreeSet<&str> = [
        "pattern_set",
        "pattern",
        "kind",
        "url",
        "host",
        "match",
        "context",
    ]
    .into_iter()
    .collect();
    for line in lines {
        let value: serde_json::Value = serde_json::from_slice(line).expect("jsonl row");
        let keys: BTreeSet<&str> = value
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, expected_keys);
        assert_eq!(value["pattern_set"], "Flags");
        match value["kind"].as_str().expect("kind") {
            "literal" | "regex" => {}
            other => panic!("unexpected kind {other}"),
        }
    }

    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.matches, 5);
    assert_eq!(manifest.counts.pages_scanned, 1);
    assert_eq!(manifest.counts.pages_partial, 0);
    assert_eq!(manifest.counts.non_text_skipped, 0);
    assert_eq!(manifest.counts.scan_failed, 0);
    assert_eq!(manifest.counts.matches_truncated, 0);

    // Logs and manifest never carry raw matched values.
    let log_text = fs::read_to_string(run_dir.join("logs/run.log")).expect("run log");
    let manifest_text = fs::read_to_string(run_dir.join("run.json")).expect("run json");
    for secret in ["CAFÉ", "flag{AbC_123}", "flag{abc_123}"] {
        assert!(!log_text.contains(secret), "log leaked {secret}");
        assert!(!manifest_text.contains(secret), "manifest leaked {secret}");
    }
    assert!(log_text.contains("Flags"));
}

#[tokio::test]
async fn encodings_are_decoded_in_standards_order_and_non_text_is_skipped() {
    let fixture = FixtureServer::start().await;
    let host = "flags-encoding.test";
    let root = base_url(&fixture, host, "/");
    fixture.set_page(
        host,
        "/",
        r#"<a href="/bom">bom</a><a href="/meta">meta</a><a href="/sjis">sjis</a><a href="/img">img</a><a href="/pdf">pdf</a>"#,
    );
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice("<html><body>café bomflag</body></html>".as_bytes());
    fixture.set_route(
        host,
        "/bom",
        RouteSpec {
            status: 200,
            body: bom,
            content_type: "text/html".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let (meta_bytes, _, _) = encoding_rs::WINDOWS_1252
        .encode("<html><head><meta charset=windows-1252></head><body>café metaflag</body></html>");
    fixture.set_route(
        host,
        "/meta",
        RouteSpec {
            status: 200,
            body: meta_bytes.to_vec(),
            content_type: "text/html".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let (sjis_bytes, _, _) =
        encoding_rs::SHIFT_JIS.encode("<html><body><p>秘密 sjisflag</p></body></html>");
    fixture.set_route(
        host,
        "/sjis",
        RouteSpec {
            status: 200,
            body: sjis_bytes.to_vec(),
            content_type: "text/html; charset=shift_jis".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    fixture.set_route(
        host,
        "/img",
        RouteSpec {
            status: 200,
            body: b"pngflag \x00\x01\x02 binary".to_vec(),
            content_type: "image/png".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    fixture.set_route(
        host,
        "/pdf",
        RouteSpec {
            status: 200,
            body: b"%PDF-1.4 pdfflag".to_vec(),
            content_type: "application/pdf".to_owned(),
            headers: Vec::new(),
            delay_ms: 0,
        },
    );
    let sets = vec![pattern_set(
        "Enc",
        vec![
            literal("café", false),
            literal("秘密", false),
            literal("bomflag", false),
            literal("metaflag", false),
            literal("sjisflag", false),
            literal("pngflag", false),
            literal("pdfflag", false),
        ],
    )];
    let temp = TempDir::new("stage3-flags-encoding");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run_with(&run_dir, &root, sets).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let page = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    let matched: Vec<&str> = page.items.iter().map(|row| row.r#match.as_str()).collect();
    for expected in ["café", "café", "秘密", "bomflag", "metaflag", "sjisflag"] {
        assert!(
            matched.contains(&expected),
            "missing expected match {expected:?} in {matched:?}"
        );
    }
    assert!(!matched.contains(&"pngflag"));
    assert!(!matched.contains(&"pdfflag"));
    assert_eq!(page.coverage.pages_scanned, 4);
    assert_eq!(page.coverage.non_text_skipped, 2);
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.non_text_skipped, 2);
    assert_eq!(manifest.counts.pages_scanned, 4);
}

#[test]
fn decoding_order_prefers_bom_then_transport_then_meta_then_detector() {
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend_from_slice("café".as_bytes());
    let decoded = decode_body(Some("text/plain; charset=windows-1252"), &bom);
    assert_eq!(decoded.text, "café");
    assert_eq!(decoded.encoding, "UTF-8");
    assert!(!decoded.replacement_chars);

    let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("秘密");
    let decoded = decode_body(Some("text/plain; charset=shift_jis"), &sjis);
    assert_eq!(decoded.text, "秘密");
    assert_eq!(decoded.encoding, "Shift_JIS");

    let (win, _, _) = encoding_rs::WINDOWS_1252.encode("<meta charset=windows-1252><p>café</p>");
    let decoded = decode_body(Some("text/html"), &win);
    assert_eq!(decoded.text, "<meta charset=windows-1252><p>café</p>");
    assert_eq!(decoded.encoding, "windows-1252");
}

#[tokio::test]
async fn repeated_matches_and_page_caps_are_truncated_and_recorded() {
    let fixture = FixtureServer::start().await;
    let host = "flags-caps.test";
    let root = base_url(&fixture, host, "/");
    let mut body = String::new();
    for _ in 0..60 {
        body.push_str("needle ");
    }
    body.push('\n');
    for index in 0..11 {
        let token = format!("p{index:02}");
        for _ in 0..50 {
            body.push_str(&token);
            body.push(' ');
        }
        body.push('\n');
    }
    fixture.set_route(host, "/", RouteSpec::text(&body));
    let mut patterns = vec![literal("needle", false)];
    for index in 0..11 {
        patterns.push(literal(&format!("p{index:02}"), false));
    }
    let sets = vec![pattern_set("Caps", patterns)];
    let temp = TempDir::new("stage3-flags-caps");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run_with(&run_dir, &root, sets).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let page = handle
        .matches(MatchQuery {
            limit: 1000,
            ..MatchQuery::default()
        })
        .await
        .expect("matches");
    let needle_count = page
        .items
        .iter()
        .filter(|row| row.pattern == "needle")
        .count();
    assert_eq!(needle_count, 50);
    assert_eq!(page.items.len(), MAX_MATCHES_PER_PAGE);
    assert_eq!(page.coverage.matches_truncated, 1);
    assert_eq!(page.coverage.pages_scanned, 1);
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.matches, MAX_MATCHES_PER_PAGE as u64);
    assert_eq!(manifest.counts.matches_truncated, 1);
}

#[tokio::test]
async fn oversized_page_is_scanned_on_prefix_and_marked_partial() {
    let fixture = FixtureServer::start().await;
    let host = "flags-partial.test";
    let root = base_url(&fixture, host, "/");
    let mut body = String::with_capacity(MAX_SCAN_TEXT_BYTES + 64);
    body.push_str("prefixflag ");
    body.push_str(&"a".repeat(MAX_SCAN_TEXT_BYTES));
    body.push_str(" suffixflag");
    fixture.set_route(host, "/", RouteSpec::text(&body));
    let sets = vec![pattern_set(
        "Partial",
        vec![literal("prefixflag", false), literal("suffixflag", false)],
    )];
    let temp = TempDir::new("stage3-flags-partial");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run_with(&run_dir, &root, sets).await;
    let snapshot = wait_run(&handle, Duration::from_secs(20)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let page = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].r#match, "prefixflag");
    assert_eq!(page.coverage.pages_scanned, 1);
    assert_eq!(page.coverage.pages_partial, 1);
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.pages_partial, 1);
}

#[tokio::test]
async fn pattern_set_validation_enforces_counts_and_regex_safety() {
    let mut many_literals = Vec::new();
    for index in 0..251 {
        many_literals.push(literal(&format!("l{index}"), false));
    }
    let error = pattern_set("TooMany", many_literals)
        .validate()
        .expect_err("literal cap");
    assert!(matches!(error, CrawlError::InvalidConfig { .. }));
    assert_eq!(error.field(), Some("patterns"));

    let mut many_regexes = Vec::new();
    for index in 0..101 {
        many_regexes.push(regex_pattern(&format!("r{index}")));
    }
    let error = pattern_set("TooManyRegex", many_regexes)
        .validate()
        .expect_err("regex cap");
    assert_eq!(error.field(), Some("patterns"));

    let error = pattern_set("Lookahead", vec![regex_pattern("(?=x)")])
        .validate()
        .expect_err("lookaround rejected");
    assert_eq!(error.field(), Some("patterns[0].pattern"));

    let error = pattern_set("Backref", vec![regex_pattern(r"(a)\1")])
        .validate()
        .expect_err("backreference rejected");
    assert_eq!(error.field(), Some("patterns[0].pattern"));

    let error = pattern_set("Oversize", vec![literal(&"a".repeat(2049), false)])
        .validate()
        .expect_err("size cap");
    assert_eq!(error.field(), Some("patterns[0].pattern"));

    let error = CompiledPatternSets::compile(&[pattern_set(
        "RuntimeBad",
        vec![regex_pattern("(?=runtime)")],
    )])
    .expect_err("compile validates");
    assert_eq!(error.field(), Some("pattern_sets[0].patterns[0].pattern"));
}

#[test]
fn scanner_handles_non_text_and_partial_prefix_without_running_engine() {
    let compiled =
        CompiledPatternSets::compile(&[pattern_set("Unit", vec![literal("needle", false)])])
            .expect("compile");
    let non_text = scan_http_page(
        &compiled,
        "http://example.test/",
        "example.test",
        Some("image/png"),
        b"needle",
    );
    assert_eq!(
        non_text.outcome,
        Some(multicrawler_crawler::flags::ScanOutcome::NonText)
    );
    let mut body = String::from("needle ");
    body.push_str(&"a".repeat(MAX_SCAN_TEXT_BYTES));
    let partial = scan_http_page(
        &compiled,
        "http://example.test/",
        "example.test",
        Some("text/plain"),
        body.as_bytes(),
    );
    assert_eq!(
        partial.outcome,
        Some(multicrawler_crawler::flags::ScanOutcome::Partial)
    );
    assert_eq!(partial.matches.len(), 1);

    let decoded = decode_body(Some("text/plain; charset=utf-8"), &[b'a', 0xFF, b'b']);
    assert!(decoded.replacement_chars);
    assert!(decoded.text.contains('\u{FFFD}'));
    let french = "Les cafés français sont ouverts été comme hiver. ".repeat(6);
    let (windows_1252, _, _) = encoding_rs::WINDOWS_1252.encode(&french);
    let detected = decode_body(Some("text/plain"), &windows_1252);
    assert_eq!(detected.text, french);
    assert!(detected.encoding.eq_ignore_ascii_case("windows-1252"));
}

#[tokio::test]
async fn scan_ignores_script_style_hidden_content_and_caps_collapsed_context() {
    let fixture = FixtureServer::start().await;
    let host = "flags-visible.test";
    let root = base_url(&fixture, host, "/");
    let surrounding = "surrounding words with   irregular\twhitespace ".repeat(8);
    let html = format!(
        r#"<html><head>
            <style>.x{{content:"styleflag"}}</style>
            <script>var scriptvalue = "scriptflag";</script>
        </head><body>
            <p hidden>hiddenflag</p>
            <p style="display: none">displaynoneflag</p>
            <noscript>noscriptflag</noscript>
            <div>{surrounding}visibleflag {surrounding}</div>
        </body></html>"#
    );
    fixture.set_page(host, "/", &html);
    let sets = vec![pattern_set(
        "Visible",
        vec![
            literal("visibleflag", false),
            literal("scriptflag", false),
            literal("styleflag", false),
            literal("hiddenflag", false),
            literal("displaynoneflag", false),
            literal("noscriptflag", false),
        ],
    )];
    let temp = TempDir::new("stage3-flags-visible");
    let run_dir = temp.run_dir("run");
    let (handle, _events) = start_run_with(&run_dir, &root, sets).await;
    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let page = handle
        .matches(MatchQuery::default())
        .await
        .expect("matches");
    assert_eq!(page.items.len(), 1, "{:?}", page.items);
    let row = &page.items[0];
    assert_eq!(row.r#match, "visibleflag");
    assert!(row.context.contains("visibleflag"));
    assert!(row.context.chars().count() <= 300);
    assert!(!row.context.contains('\n'));
    assert!(!row.context.contains('\t'));
    assert!(!row.context.contains("  "));
    assert!(row.context.len() >= 120, "expected surrounding snippet");
}

#[tokio::test]
async fn excluding_host_withholds_matches_from_queries_jsonl_and_coverage() {
    let fixture = FixtureServer::start().await;
    let domain = "flags-excl.test";
    let blog = format!("blog.{domain}");
    let root = base_url(&fixture, domain, "/");
    let blog_url = base_url(&fixture, &blog, "/b");
    let slow_url = base_url(&fixture, domain, "/slow");
    fixture.set_page(
        domain,
        "/",
        &format!(
            r#"<html><body>rootflag <a href="{blog_url}">blog</a><a href="{slow_url}">slow</a></body></html>"#
        ),
    );
    fixture.set_page(&blog, "/b", "<html><body>blogsecretflag</body></html>");
    fixture.set_route(
        domain,
        "/slow",
        RouteSpec::html("<html><body>slowflag</body></html>").delay_ms(2000),
    );
    let sets = vec![pattern_set(
        "Flags",
        vec![
            literal("rootflag", false),
            literal("blogsecretflag", false),
            literal("slowflag", false),
        ],
    )];
    let temp = TempDir::new("stage3-flags-excl");
    let run_dir = temp.run_dir("run");
    // One worker pins claim order: `/b` (first root link) commits before the
    // slow `/slow` starts, so blog matches exist and slow stays in flight for
    // the exclusion snapshot.
    let mut spec = spec_for(&root, sets);
    spec.per_site_concurrency = 1;
    let (events_tx, _events_rx) = mpsc::channel(512);
    let handle = CrawlRun::start(
        &run_dir,
        spec,
        RunSecrets::default(),
        RequestGate::new(4),
        events_tx,
    )
    .await
    .expect("start run");
    wait_for_request(&fixture, "/slow", Duration::from_secs(5)).await;
    // Ensure blog page is done before exclusion so its matches were stored.
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let blog_state: String = connection
        .query_row(
            "SELECT state FROM urls WHERE canonical_url = ?1",
            [&blog_url],
            |row| row.get(0),
        )
        .expect("blog state");
    drop(connection);
    assert_eq!(blog_state, "done");
    let before = handle.matches(MatchQuery::default()).await.expect("before");
    assert!(before.items.iter().any(|row| row.host == blog));
    assert!(
        before
            .items
            .iter()
            .any(|row| row.r#match == "blogsecretflag")
    );

    handle.exclude_subdomain(&blog).await.expect("exclude");
    let active_links = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await
        .expect("links");
    assert!(
        active_links
            .items
            .iter()
            .all(|link| link.target_host != blog)
    );
    let after_exclusion = handle
        .matches(MatchQuery::default())
        .await
        .expect("after exclude");
    assert!(after_exclusion.items.iter().all(|row| row.host != blog));
    assert!(
        after_exclusion
            .items
            .iter()
            .all(|row| row.r#match != "blogsecretflag")
    );
    assert_eq!(after_exclusion.coverage.pages_scanned, 1);

    let snapshot = wait_run(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let final_page = handle.matches(MatchQuery::default()).await.expect("final");
    assert!(final_page.items.iter().all(|row| row.host != blog));
    assert!(final_page.items.iter().any(|row| row.r#match == "slowflag"));
    assert_eq!(final_page.coverage.pages_scanned, 2);
    let matches_bytes = fs::read_to_string(run_dir.join("flags/matches.jsonl")).expect("jsonl");
    assert!(!matches_bytes.contains("blogsecretflag"));
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.matches, 2);
    assert_eq!(manifest.counts.pages_scanned, 2);
    // Rows for the excluded host remain in SQLite rather than being deleted.
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("db");
    let stored: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM matches WHERE host = ?1",
            [&blog],
            |row| row.get(0),
        )
        .expect("stored matches");
    assert_eq!(stored, 1);
}
