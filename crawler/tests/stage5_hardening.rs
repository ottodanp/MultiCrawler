//! Stage 5 U12 hardening integration tests: end-to-end multi-subdomain flow
//! with exclusion, pause/resume, output reconciliation, and a 1,000-page crawl
//! with permit-leak and cross-run independence checks.

mod fixture_server;

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fixture_server::{FixtureServer, RouteSpec};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::paths::is_safe_relative_path;
use multicrawler_crawler::{
    CrawlHandle, CrawlRun, CrawlRunSpec, ExclusionReason, LinkClassification, LinkKind, LinkQuery,
    LinkRow, MatchQuery, MatchRow, Pattern, PatternKind, PatternSet, PauseReason, RequestGate,
    RunEvent, RunReader, RunSecrets, RunSnapshot, RunState, ScanCoverage,
};
use rusqlite::OpenFlags;
use sha2::{Digest, Sha256};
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
        run_id: Some(Uuid::now_v7().to_string()),
        site_id: Some(Uuid::now_v7().to_string()),
        batch_id: Some(Uuid::now_v7().to_string()),
        root_url: root_url.to_owned(),
        js_mode: multicrawler_crawler::JsMode::Never,
        ..CrawlRunSpec::default()
    }
}

fn pattern_set(pattern: &str) -> PatternSet {
    PatternSet {
        pattern_set_id: Uuid::now_v7().to_string(),
        name: "HardeningFlags".to_owned(),
        patterns: vec![Pattern {
            kind: PatternKind::Literal,
            pattern: pattern.to_owned(),
            case_sensitive: false,
        }],
        created_at: "2026-12-16T00:00:00Z".to_owned(),
        updated_at: "2026-12-16T00:00:00Z".to_owned(),
    }
}

async fn start_run_with_gate(
    run_dir: &Path,
    spec: CrawlRunSpec,
    gate: Arc<RequestGate>,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(4096);
    let handle = CrawlRun::start(run_dir, spec, RunSecrets::default(), gate, events_tx)
        .await
        .expect("start run");
    (handle, events_rx)
}

async fn resume_run_with_gate(
    run_dir: &Path,
    spec: CrawlRunSpec,
    gate: Arc<RequestGate>,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(4096);
    let handle = CrawlRun::resume(run_dir, spec, RunSecrets::default(), gate, events_tx)
        .await
        .expect("resume run");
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
        .expect("parse run.json")
}

fn read_csv_rows(path: &Path) -> (String, Vec<csv::StringRecord>) {
    let bytes = fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    assert_eq!(
        &bytes[..3],
        &[0xEF, 0xBB, 0xBF],
        "UTF-8 BOM missing in {}",
        path.display()
    );
    assert!(
        bytes.windows(2).any(|window| window == b"\r\n"),
        "CRLF missing in {}",
        path.display()
    );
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

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn collect_files(root: &Path) -> Vec<PathBuf> {
    fn walk(current: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(root, &mut files);
    files
}

async fn wait_for_host_path(
    fixture: &FixtureServer,
    host: &str,
    path: &str,
    count: usize,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let seen = fixture
            .requests_for_host(host)
            .into_iter()
            .filter(|request| request.path == path)
            .count();
        if seen >= count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} request(s) to {host}{path}; saw {seen}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for_host_requests(
    fixture: &FixtureServer,
    host: &str,
    count: usize,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout;
    loop {
        let seen = fixture.requests_for_host(host).len();
        if seen >= count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {count} request(s) to {host}; saw {seen}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn all_links(handle: &CrawlHandle, classification: LinkClassification) -> Vec<LinkRow> {
    let mut items = Vec::new();
    let mut cursor = None;
    loop {
        let page = handle
            .links(LinkQuery {
                classification,
                search: None,
                cursor: cursor.clone(),
                limit: 50,
            })
            .await
            .expect("link query page");
        assert!(page.items.len() <= 50);
        let next = page.next_cursor.clone();
        items.extend(page.items);
        match next {
            Some(cursor_value) if cursor_value != cursor.clone().unwrap_or_default() => {
                cursor = Some(cursor_value);
            }
            _ => break,
        }
    }
    items
}

async fn all_matches(handle: &CrawlHandle) -> (Vec<MatchRow>, ScanCoverage) {
    let mut items = Vec::new();
    let mut cursor = None;
    let coverage = loop {
        let page = handle
            .matches(MatchQuery {
                pattern_set: None,
                search: None,
                cursor: cursor.clone(),
                limit: 500,
            })
            .await
            .expect("match query page");
        assert!(page.items.len() <= 500);
        let page_coverage = page.coverage;
        let next = page.next_cursor.clone();
        items.extend(page.items);
        match next {
            Some(cursor_value) if cursor_value != cursor.clone().unwrap_or_default() => {
                cursor = Some(cursor_value);
            }
            _ => break page_coverage,
        }
    };
    (items, coverage)
}

fn csv_row_to_link(record: &csv::StringRecord, excluded: bool) -> LinkRow {
    let exclusion_reason = if excluded {
        Some(
            ExclusionReason::parse(record.get(7).expect("exclusion reason column"))
                .expect("valid exclusion reason"),
        )
    } else {
        None
    };
    LinkRow {
        source_url: record.get(0).expect("source_url").to_owned(),
        target_url: record.get(1).expect("target_url").to_owned(),
        anchor_text: record.get(2).expect("anchor_text").to_owned(),
        kind: LinkKind::parse(record.get(3).expect("kind")).expect("valid kind"),
        source_host: record.get(4).expect("source_host").to_owned(),
        target_host: record.get(5).expect("target_host").to_owned(),
        source_depth: record
            .get(6)
            .expect("source_depth")
            .parse()
            .expect("numeric source_depth"),
        exclusion_reason,
    }
}

fn sorted_links(mut rows: Vec<LinkRow>) -> Vec<LinkRow> {
    rows.sort_by(|left, right| {
        (
            &left.source_url,
            &left.target_url,
            &left.anchor_text,
            left.kind.as_str(),
            &left.source_host,
            &left.target_host,
            left.source_depth,
            left.exclusion_reason.map(ExclusionReason::as_str),
        )
            .cmp(&(
                &right.source_url,
                &right.target_url,
                &right.anchor_text,
                right.kind.as_str(),
                &right.source_host,
                &right.target_host,
                right.source_depth,
                right.exclusion_reason.map(ExclusionReason::as_str),
            ))
    });
    rows
}

fn assert_manifest_hashes_and_containment(run_dir: &Path, manifest: &RunManifest) {
    let canonical_root = fs::canonicalize(run_dir).expect("canonical run root");
    for output in &manifest.outputs {
        assert!(is_safe_relative_path(&output.path), "{}", output.path);
        let path = run_dir.join(&output.path);
        let canonical = fs::canonicalize(&path)
            .unwrap_or_else(|error| panic!("output {} missing: {error}", output.path));
        assert!(
            canonical.starts_with(&canonical_root),
            "output escapes run root: {}",
            output.path
        );
        let bytes = fs::read(&path).expect("read output");
        assert_eq!(bytes.len() as u64, output.size_bytes, "{}", output.path);
        assert_eq!(sha256_hex(&bytes), output.sha256, "{}", output.path);
    }
    for file in &manifest.files {
        assert!(is_safe_relative_path(&file.path), "{}", file.path);
        let path = run_dir.join(&file.path);
        let canonical = fs::canonicalize(&path)
            .unwrap_or_else(|error| panic!("manifest file {} missing: {error}", file.path));
        assert!(
            canonical.starts_with(&canonical_root),
            "committed file escapes run root: {}",
            file.path
        );
        let bytes = fs::read(&path).expect("read manifest file");
        assert_eq!(bytes.len() as u64, file.size_bytes, "{}", file.path);
        assert_eq!(sha256_hex(&bytes), file.sha256, "{}", file.path);
    }
}

async fn assert_links_and_csv_reconcile(
    handle: &CrawlHandle,
    run_dir: &Path,
    manifest: &RunManifest,
    excluded_hosts: &HashSet<String>,
) -> (Vec<LinkRow>, Vec<LinkRow>, Vec<LinkRow>) {
    let internal = all_links(handle, LinkClassification::Internal).await;
    let external = all_links(handle, LinkClassification::External).await;
    let excluded = all_links(handle, LinkClassification::Excluded).await;

    let (internal_header, internal_csv) = read_csv_rows(&run_dir.join("links/internal.csv"));
    let (external_header, external_csv) = read_csv_rows(&run_dir.join("links/external.csv"));
    let (excluded_header, excluded_csv) = read_csv_rows(&run_dir.join("links/excluded.csv"));
    assert_eq!(
        internal_header,
        "source_url,target_url,anchor_text,kind,source_host,target_host,source_depth"
    );
    assert_eq!(external_header, internal_header);
    assert_eq!(
        excluded_header,
        "source_url,target_url,anchor_text,kind,source_host,target_host,source_depth,exclusion_reason"
    );

    let internal_rows: Vec<LinkRow> = internal_csv
        .iter()
        .map(|row| csv_row_to_link(row, false))
        .collect();
    let external_rows: Vec<LinkRow> = external_csv
        .iter()
        .map(|row| csv_row_to_link(row, false))
        .collect();
    let excluded_rows: Vec<LinkRow> = excluded_csv
        .iter()
        .map(|row| csv_row_to_link(row, true))
        .collect();
    assert_eq!(
        sorted_links(internal.clone()),
        sorted_links(internal_rows),
        "internal.csv must match active internal query"
    );
    assert_eq!(
        sorted_links(external.clone()),
        sorted_links(external_rows),
        "external.csv must match active external query"
    );
    assert_eq!(
        sorted_links(excluded.clone()),
        sorted_links(excluded_rows),
        "excluded.csv must match active excluded query"
    );
    assert_eq!(manifest.counts.links_internal, internal.len() as u64);
    assert_eq!(manifest.counts.links_external, external.len() as u64);
    assert_eq!(manifest.counts.links_excluded, excluded.len() as u64);

    for row in internal.iter().chain(external.iter()) {
        assert!(
            !excluded_hosts.contains(&row.source_host),
            "active CSV/query retained excluded source host: {row:?}"
        );
        assert!(
            !excluded_hosts.contains(&row.target_host),
            "active CSV/query retained excluded target host: {row:?}"
        );
    }
    for row in &excluded {
        let source_excluded = excluded_hosts.contains(&row.source_host);
        let target_excluded = excluded_hosts.contains(&row.target_host);
        let expected = match (source_excluded, target_excluded) {
            (true, true) => ExclusionReason::BothHostsExcluded,
            (true, false) => ExclusionReason::SourceHostExcluded,
            (false, true) => ExclusionReason::TargetHostExcluded,
            (false, false) => panic!("excluded row without excluded host: {row:?}"),
        };
        assert_eq!(row.exclusion_reason, Some(expected), "{row:?}");
    }
    (internal, external, excluded)
}

fn assert_matches_and_jsonl_reconcile(
    run_dir: &Path,
    manifest: &RunManifest,
    matches: &[MatchRow],
    coverage: ScanCoverage,
) {
    let jsonl = fs::read_to_string(run_dir.join("flags/matches.jsonl")).expect("matches.jsonl");
    let rows: Vec<MatchRow> = jsonl
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("valid match jsonl row"))
        .collect();
    assert_eq!(rows, matches, "matches.jsonl must match active match query");
    assert_eq!(manifest.counts.matches, matches.len() as u64);
    assert_eq!(manifest.counts.pages_scanned, coverage.pages_scanned);
    assert_eq!(manifest.counts.pages_partial, coverage.pages_partial);
    assert_eq!(manifest.counts.non_text_skipped, coverage.non_text_skipped);
    assert_eq!(manifest.counts.scan_failed, coverage.scan_failed);
    assert_eq!(
        manifest.counts.matches_truncated,
        coverage.matches_truncated
    );
}

#[tokio::test]
async fn stage5_multi_subdomain_flow_reconciles_links_flags_raw_mirror_exclusion_and_pause_resume()
{
    let fixture = FixtureServer::start().await;
    let external_fixture = FixtureServer::start().await;
    let domain = "flow-stage5.test";
    let root_host = domain;
    let media_host = format!("media.{domain}");
    let shop_host = format!("shop.{domain}");
    let blog_host = format!("blog.{domain}");
    let outside_host = "outside-flow.test";

    let root_url = base_url(&fixture, root_host, "/");
    let media_url = base_url(&fixture, &media_host, "/m");
    let shop_page_url = base_url(&fixture, &shop_host, "/page");
    let shop_slow_url = base_url(&fixture, &shop_host, "/shop-slow");
    let blog_done_url = base_url(&fixture, &blog_host, "/done");
    let blog_slow_url = base_url(&fixture, &blog_host, "/slow");
    let blog_queued_url = base_url(&fixture, &blog_host, "/queued");
    let outside_url = base_url(&external_fixture, outside_host, "/ext");

    fixture.set_page(
        root_host,
        "/",
        &format!(
            r#"<html><body><p>flowflag root</p>
            <a href="{blog_done_url}">Blog Done</a>
            <a href="{blog_slow_url}">Blog Slow</a>
            <a href="{blog_queued_url}">Blog Queued</a>
            <a href="{shop_page_url}">Shop</a>
            <a href="{media_url}">Media</a>
            <a href="{outside_url}">Outside</a>
            </body></html>"#
        ),
    );
    fixture.set_page(
        &media_host,
        "/m",
        &format!(r#"<html><body><p>flowflag media</p><a href="{root_url}">Home</a></body></html>"#),
    );
    fixture.set_page(
        &shop_host,
        "/page",
        &format!(
            r#"<html><body><p>flowflag shop page</p><a href="{shop_slow_url}">Shop Slow</a></body></html>"#
        ),
    );
    fixture.set_route(
        &shop_host,
        "/shop-slow",
        RouteSpec::html(&format!(
            r#"<html><body><p>flowflag shop slow</p><a href="{root_url}">Home</a></body></html>"#
        ))
        .delay_ms(2200),
    );
    fixture.set_page(
        &blog_host,
        "/done",
        &format!(
            r#"<html><body><p>flowflag blog done</p>
            <a href="{root_url}">Home</a>
            <a href="{shop_page_url}">From Blog</a>
            <a href="{blog_slow_url}">Slow Again</a>
            </body></html>"#
        ),
    );
    fixture.set_route(
        &blog_host,
        "/slow",
        RouteSpec::html("<html><body><p>flowflag blog slow late</p></body></html>").delay_ms(1800),
    );
    fixture.set_page(
        &blog_host,
        "/queued",
        "<html><body><p>flowflag blog queued</p></body></html>",
    );
    external_fixture.set_page(outside_host, "/ext", "<html><body>outside</body></html>");

    let temp = TempDir::new("stage5-flow");
    let run_dir = temp.run_dir("run");
    let gate = RequestGate::new(4);
    let mut spec = spec_for(&root_url);
    spec.per_site_concurrency = 1;
    spec.save_raw_responses = true;
    spec.mirror_site = true;
    spec.pattern_sets = vec![pattern_set("flowflag")];
    let resume_spec = spec.clone();

    let (handle, mut rx) = start_run_with_gate(&run_dir, spec, Arc::clone(&gate)).await;
    wait_for_host_path(&fixture, &blog_host, "/done", 1, Duration::from_secs(10)).await;
    wait_for_host_path(&fixture, &blog_host, "/slow", 1, Duration::from_secs(10)).await;
    // `/done` must already be committed while `/slow` is in flight and
    // `/queued` remains queued because the run cap is one.
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("read run.db");
    let blog_done_state: String = connection
        .query_row(
            "SELECT state FROM urls WHERE canonical_url = ?1",
            [&blog_done_url],
            |row| row.get(0),
        )
        .expect("blog done row");
    assert_eq!(blog_done_state, "done");
    let blog_queued_state: String = connection
        .query_row(
            "SELECT state FROM urls WHERE canonical_url = ?1",
            [&blog_queued_url],
            |row| row.get(0),
        )
        .expect("blog queued row");
    assert_eq!(blog_queued_state, "queued");
    drop(connection);

    let record = handle
        .exclude_subdomain(&blog_host)
        .await
        .expect("exclude blog mid-run");
    assert_eq!(record.host, blog_host);
    assert!(!record.is_root);
    assert!(record.excluded_at.is_some());
    assert_eq!(record.discovered_urls, 3, "done, slow, queued");
    assert_eq!(
        record.crawled_urls, 1,
        "only /done committed before exclusion"
    );

    // Immediately after exclusion, exported CSVs and active queries already
    // agree and contain no excluded-host rows in internal/external outputs.
    let mut excluded_hosts = HashSet::new();
    excluded_hosts.insert(blog_host.clone());
    let manifest_after_exclusion = read_manifest(&run_dir);
    assert_eq!(manifest_after_exclusion.state, RunState::Running);
    let (internal_excl, external_excl, excluded_excl) = assert_links_and_csv_reconcile(
        &handle,
        &run_dir,
        &manifest_after_exclusion,
        &excluded_hosts,
    )
    .await;
    assert!(
        internal_excl
            .iter()
            .all(|row| row.source_host != blog_host && row.target_host != blog_host)
    );
    assert!(
        external_excl
            .iter()
            .all(|row| row.source_host != blog_host && row.target_host != blog_host)
    );
    assert!(excluded_excl.iter().any(|row| {
        row.source_url == root_url
            && row.target_url == blog_done_url
            && row.exclusion_reason == Some(ExclusionReason::TargetHostExcluded)
    }));
    assert!(excluded_excl.iter().any(|row| {
        row.source_url == root_url
            && row.target_url == blog_slow_url
            && row.exclusion_reason == Some(ExclusionReason::TargetHostExcluded)
    }));
    assert!(excluded_excl.iter().any(|row| {
        row.source_url == root_url
            && row.target_url == blog_queued_url
            && row.exclusion_reason == Some(ExclusionReason::TargetHostExcluded)
    }));
    assert!(excluded_excl.iter().any(|row| {
        row.source_url == blog_done_url
            && row.target_url == root_url
            && row.exclusion_reason == Some(ExclusionReason::SourceHostExcluded)
    }));
    assert!(excluded_excl.iter().any(|row| {
        row.source_url == blog_done_url
            && row.target_url == shop_page_url
            && row.exclusion_reason == Some(ExclusionReason::SourceHostExcluded)
    }));
    assert!(excluded_excl.iter().any(|row| {
        row.source_url == blog_done_url
            && row.target_url == blog_slow_url
            && row.exclusion_reason == Some(ExclusionReason::BothHostsExcluded)
    }));
    let generation_after_exclusion = manifest_after_exclusion.export_generation;

    // Wait for the delayed shop page to be in flight, then pause mid-run.
    wait_for_host_path(
        &fixture,
        &shop_host,
        "/shop-slow",
        1,
        Duration::from_secs(10),
    )
    .await;
    let paused = tokio::time::timeout(Duration::from_secs(10), handle.pause())
        .await
        .expect("pause timeout")
        .expect("pause result");
    assert_eq!(paused.state, RunState::Paused);
    assert_eq!(paused.pause_reason, Some(PauseReason::User));
    assert_eq!(paused.progress.in_flight, 0);
    assert_eq!(paused.progress.queued, 1, "shop-slow requeued by pause");
    assert_eq!(paused.progress.done, 4);
    assert_eq!(paused.progress.excluded, 2);
    assert_eq!(paused.pending_verification, None);
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("read paused run.db");
    let in_flight: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM urls WHERE state = 'in_flight'",
            [],
            |row| row.get(0),
        )
        .expect("in-flight count");
    assert_eq!(in_flight, 0, "pause must leave no in_flight rows");
    let slow_state: (String, Option<String>) = connection
        .query_row(
            "SELECT state, lease_token FROM urls WHERE canonical_url = ?1",
            [&shop_slow_url],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("shop slow row");
    assert_eq!(slow_state.0, "queued");
    assert!(slow_state.1.is_none(), "requeued row must drop its lease");
    drop(connection);
    let paused_manifest = read_manifest(&run_dir);
    assert_eq!(paused_manifest.state, RunState::Paused);
    assert_eq!(paused_manifest.pause_reason, Some(PauseReason::User));
    assert!(
        paused_manifest.export_generation > generation_after_exclusion,
        "pause must export a newer snapshot"
    );
    assert_manifest_hashes_and_containment(&run_dir, &paused_manifest);
    assert_links_and_csv_reconcile(&handle, &run_dir, &paused_manifest, &excluded_hosts).await;

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    let pre_pause_max_seq = events
        .iter()
        .map(RunEvent::seq)
        .max()
        .expect("initial run emitted events");
    drop(handle);

    let (resumed_handle, mut resume_rx) =
        resume_run_with_gate(&run_dir, resume_spec, Arc::clone(&gate)).await;
    let final_snapshot = wait_run(&resumed_handle, Duration::from_secs(20)).await;
    assert_eq!(final_snapshot.state, RunState::Completed);
    assert_eq!(final_snapshot.pause_reason, None);
    assert_eq!(final_snapshot.progress.queued, 0);
    assert_eq!(final_snapshot.progress.in_flight, 0);
    assert_eq!(final_snapshot.progress.done, 5);
    assert_eq!(final_snapshot.progress.excluded, 2);
    assert_eq!(final_snapshot.progress.failed, 0);
    assert_eq!(final_snapshot.progress.skipped, 0);
    assert_eq!(final_snapshot.progress.active_hosts, 3);
    assert_eq!(final_snapshot.pending_verification, None);

    let mut resume_events = Vec::new();
    while let Ok(event) = resume_rx.try_recv() {
        resume_events.push(event);
    }
    assert!(!resume_events.is_empty());
    for event in &resume_events {
        assert!(
            event.seq() > pre_pause_max_seq,
            "resumed event seq {} must exceed pre-pause max {}",
            event.seq(),
            pre_pause_max_seq
        );
    }
    let mut previous = pre_pause_max_seq;
    for event in &resume_events {
        assert!(
            event.seq() > previous,
            "event seq must be strictly monotonic"
        );
        previous = event.seq();
    }

    // Request accounting: late blog work never ran after exclusion; only the
    // interrupted shop-slow request was retried after resume.
    assert_eq!(fixture.request_count("/"), 1);
    assert_eq!(fixture.requests_for_host(&media_host).len(), 1);
    assert_eq!(
        fixture.requests_for_host(&shop_host).len(),
        3,
        "page, aborted slow, retried slow"
    );
    assert_eq!(
        fixture
            .requests_for_host(&shop_host)
            .iter()
            .filter(|request| request.path == "/shop-slow")
            .count(),
        2
    );
    assert_eq!(
        fixture
            .requests_for_host(&blog_host)
            .iter()
            .filter(|request| request.path == "/done")
            .count(),
        1
    );
    assert_eq!(
        fixture
            .requests_for_host(&blog_host)
            .iter()
            .filter(|request| request.path == "/slow")
            .count(),
        1
    );
    assert_eq!(fixture.request_count("/queued"), 0);
    assert!(external_fixture.requests().is_empty());

    let final_manifest = read_manifest(&run_dir);
    assert_eq!(final_manifest.state, RunState::Completed);
    assert_eq!(final_manifest.pause_reason, None);
    assert_eq!(final_manifest.counts.done, 5);
    assert_eq!(final_manifest.counts.excluded, 2);
    assert_eq!(final_manifest.counts.queued, 0);
    assert_eq!(final_manifest.counts.in_flight, 0);
    assert_eq!(final_manifest.counts.failed, 0);
    assert_eq!(final_manifest.counts.active_hosts, 3);
    assert!(
        final_manifest.export_generation > paused_manifest.export_generation,
        "finish must export after pause"
    );
    assert_eq!(
        final_manifest
            .outputs
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        vec![
            "links/internal.csv",
            "links/external.csv",
            "links/excluded.csv",
            "flags/matches.jsonl",
            "logs/run.log"
        ]
    );
    assert_manifest_hashes_and_containment(&run_dir, &final_manifest);

    let (internal, external, excluded) =
        assert_links_and_csv_reconcile(&resumed_handle, &run_dir, &final_manifest, &excluded_hosts)
            .await;
    assert_eq!(
        internal.len(),
        5,
        "root->shop, root->media, shop->slow, media->root, slow->root"
    );
    assert_eq!(external.len(), 1);
    assert_eq!(excluded.len(), 6);
    let excluded_reasons: HashSet<ExclusionReason> = excluded
        .iter()
        .filter_map(|row| row.exclusion_reason)
        .collect();
    assert_eq!(
        excluded_reasons,
        HashSet::from([
            ExclusionReason::SourceHostExcluded,
            ExclusionReason::TargetHostExcluded,
            ExclusionReason::BothHostsExcluded,
        ])
    );
    let total_db_links: i64 = {
        let connection = rusqlite::Connection::open_with_flags(
            run_dir.join("run.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("read final db");
        connection
            .query_row("SELECT COUNT(*) FROM links", [], |row| row.get(0))
            .expect("links count")
    };
    assert_eq!(
        total_db_links as usize,
        internal.len() + external.len() + excluded.len()
    );

    let (matches, coverage) = all_matches(&resumed_handle).await;
    assert_eq!(
        matches.len(),
        4,
        "active matches: root, media, shop page, shop slow"
    );
    assert!(
        matches
            .iter()
            .all(|row| row.host != blog_host && !row.url.contains(&blog_host))
    );
    assert_eq!(coverage.pages_scanned, 4);
    assert_eq!(coverage.non_text_skipped, 0);
    assert_eq!(coverage.scan_failed, 0);
    assert_matches_and_jsonl_reconcile(&run_dir, &final_manifest, &matches, coverage);
    let raw_db_matches: i64 = {
        let connection = rusqlite::Connection::open_with_flags(
            run_dir.join("run.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("read final db");
        connection
            .query_row("SELECT COUNT(*) FROM matches", [], |row| row.get(0))
            .expect("matches count")
    };
    assert_eq!(
        raw_db_matches, 5,
        "excluded host's match stays stored but withheld"
    );

    // Committed raw/mirror files for the excluded host remain on disk, are
    // labeled excluded in the manifest, and file queries agree.
    let blog_files: Vec<_> = final_manifest
        .files
        .iter()
        .filter(|file| file.host.as_deref() == Some(blog_host.as_str()))
        .collect();
    assert!(
        blog_files.len() >= 2,
        "blog done should have committed raw and mirror files"
    );
    assert!(blog_files.iter().any(|file| file.kind == "raw"));
    assert!(blog_files.iter().any(|file| file.kind == "mirror"));
    assert!(
        blog_files.iter().all(|file| file.excluded),
        "committed excluded-host files must be labeled excluded"
    );
    assert!(
        final_manifest
            .files
            .iter()
            .filter(|file| file.host.as_deref() != Some(blog_host.as_str()))
            .all(|file| !file.excluded)
    );
    for file in &blog_files {
        assert!(run_dir.join(&file.path).is_file());
    }
    assert_eq!(
        final_manifest.counts.saved_files,
        final_manifest
            .files
            .iter()
            .filter(|file| file.kind == "raw")
            .count() as u64
    );
    assert_eq!(
        final_manifest.counts.mirrored_files,
        final_manifest
            .files
            .iter()
            .filter(|file| file.kind == "mirror")
            .count() as u64
    );
    let saved_listing = resumed_handle
        .files(Some("saved"))
        .await
        .expect("saved listing");
    let mirror_listing = resumed_handle
        .files(Some("mirror"))
        .await
        .expect("mirror listing");
    assert_eq!(saved_listing.total_files, final_manifest.counts.saved_files);
    assert_eq!(
        mirror_listing.total_files,
        final_manifest.counts.mirrored_files
    );
    assert_eq!(
        saved_listing.total_bytes,
        final_manifest
            .files
            .iter()
            .filter(|file| file.kind == "raw")
            .map(|file| file.size_bytes)
            .sum::<u64>()
    );
    assert_eq!(
        mirror_listing.total_bytes,
        final_manifest
            .files
            .iter()
            .filter(|file| file.kind == "mirror")
            .map(|file| file.size_bytes)
            .sum::<u64>()
    );
    for file in &blog_files {
        let directory = if file.kind == "raw" {
            "saved"
        } else {
            "mirror"
        };
        let listing = if file.kind == "raw" {
            &saved_listing
        } else {
            &mirror_listing
        };
        let name = file
            .path
            .strip_prefix(&format!("{directory}/"))
            .expect("prefix path");
        if let Some(entry) = listing.entries.iter().find(|entry| entry.name == name) {
            assert!(entry.excluded, "{}", file.path);
        } else if let Some((first, _rest)) = name.split_once('/') {
            assert!(
                listing
                    .entries
                    .iter()
                    .any(|entry| entry.name == first && entry.excluded),
                "{} directory should be excluded",
                file.path
            );
        } else {
            panic!(
                "manifest file {} missing from {directory} listing",
                file.path
            );
        }
    }

    let subdomains = resumed_handle.subdomains().await.expect("subdomains");
    assert_eq!(subdomains.active.len(), 3);
    assert_eq!(subdomains.excluded.len(), 1);
    let root_record = subdomains
        .active
        .iter()
        .find(|record| record.host == root_host)
        .expect("root record");
    assert!(root_record.is_root);
    assert_eq!(root_record.discovered_urls, 1);
    assert_eq!(root_record.crawled_urls, 1);
    let excluded_blog = &subdomains.excluded[0];
    assert_eq!(excluded_blog.host, blog_host);
    assert_eq!(excluded_blog.discovered_urls, 3);
    assert_eq!(excluded_blog.crawled_urls, 1);
    assert!(excluded_blog.excluded_at.is_some());
    let shop_record = subdomains
        .active
        .iter()
        .find(|record| record.host == shop_host)
        .expect("shop record");
    assert_eq!(shop_record.discovered_urls, 2);
    assert_eq!(shop_record.crawled_urls, 2);

    let reader = RunReader::open(&run_dir).expect("reader");
    assert_eq!(
        reader.snapshot().expect("reader snapshot").state,
        RunState::Completed
    );
    assert_eq!(reader.subdomains().expect("reader subdomains"), subdomains);
    assert_eq!(
        reader
            .matches(MatchQuery::default())
            .expect("reader matches")
            .items,
        matches
    );
    assert_eq!(
        reader.files(Some("saved")).expect("reader files"),
        saved_listing
    );

    drop(resumed_handle);
    let closed = tokio::time::timeout(Duration::from_secs(1), resume_rx.recv()).await;
    assert!(
        matches!(closed, Ok(None)),
        "resumed event stream did not close cleanly: {closed:?}"
    );
    assert!(
        collect_files(&run_dir).iter().all(|path| !path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(".tmp-"))),
        "no temporary files should remain after clean completion"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thousand_page_crawl_completes_without_leaked_permits_and_second_run_exclusions_are_independent()
 {
    let fixture = FixtureServer::start().await;
    let domain = "scale-stage5.test";
    let alpha_host = format!("alpha.{domain}");
    let beta_host = format!("beta.{domain}");
    let root_url = base_url(&fixture, domain, "/");

    let mut root_html = String::from("<html><body><p>scale-flag root</p>");
    for index in 0..500_u32 {
        let host = &alpha_host;
        let page_url = base_url(&fixture, host, &format!("/p/{index}"));
        root_html.push_str(&format!(r#"<a href="{page_url}">A{index}</a>"#));
        fixture.set_page(
            host,
            &format!("/p/{index}"),
            &format!(
                r#"<html><body><p>scale-flag alpha {index}</p><a href="{root_url}">Home</a></body></html>"#
            ),
        );
    }
    for index in 500..999_u32 {
        let host = &beta_host;
        let page_url = base_url(&fixture, host, &format!("/p/{index}"));
        root_html.push_str(&format!(r#"<a href="{page_url}">B{index}</a>"#));
        fixture.set_page(
            host,
            &format!("/p/{index}"),
            &format!(
                r#"<html><body><p>scale-flag beta {index}</p><a href="{root_url}">Home</a></body></html>"#
            ),
        );
    }
    root_html.push_str("</body></html>");
    fixture.set_page(domain, "/", &root_html);

    let temp = TempDir::new("stage5-scale");
    let run1_dir = temp.run_dir("run1");
    let gate = RequestGate::new(8);
    let mut spec1 = spec_for(&root_url);
    spec1.per_site_concurrency = 8;
    spec1.pattern_sets = vec![pattern_set("scale-flag")];
    let run1_started = Instant::now();
    let (handle1, mut rx1) = start_run_with_gate(&run1_dir, spec1.clone(), Arc::clone(&gate)).await;
    let snapshot1 = wait_run(&handle1, Duration::from_secs(120)).await;
    let run1_elapsed = run1_started.elapsed();
    assert_eq!(snapshot1.state, RunState::Completed);
    assert_eq!(snapshot1.progress.done, 1_000);
    assert_eq!(snapshot1.progress.failed, 0);
    assert_eq!(snapshot1.progress.skipped, 0);
    assert_eq!(snapshot1.progress.excluded, 0);
    assert_eq!(snapshot1.progress.active_hosts, 3);
    assert!(
        run1_elapsed < Duration::from_secs(120),
        "1,000-page fixture took too long: {run1_elapsed:?}"
    );
    while rx1.try_recv().is_ok() {}

    let manifest1 = read_manifest(&run1_dir);
    assert_eq!(manifest1.counts.done, 1_000);
    assert_eq!(manifest1.counts.links_internal, 1_998);
    assert_eq!(manifest1.counts.links_external, 0);
    assert_eq!(manifest1.counts.links_excluded, 0);
    assert_eq!(manifest1.counts.matches, 1_000);
    assert_eq!(manifest1.counts.pages_scanned, 1_000);
    assert_eq!(manifest1.counts.saved_files, 0);
    assert_eq!(manifest1.counts.mirrored_files, 0);
    assert_manifest_hashes_and_containment(&run1_dir, &manifest1);
    let no_exclusions = HashSet::new();
    let (internal1, external1, excluded1) =
        assert_links_and_csv_reconcile(&handle1, &run1_dir, &manifest1, &no_exclusions).await;
    assert_eq!(internal1.len(), 1_998);
    assert!(external1.is_empty());
    assert!(excluded1.is_empty());
    let (matches1, coverage1) = all_matches(&handle1).await;
    assert_eq!(matches1.len(), 1_000);
    assert_eq!(coverage1.pages_scanned, 1_000);
    assert_eq!(coverage1.non_text_skipped, 0);
    assert_matches_and_jsonl_reconcile(&run1_dir, &manifest1, &matches1, coverage1);
    assert_eq!(
        matches1
            .iter()
            .map(|row| row.url.as_str())
            .collect::<HashSet<_>>()
            .len(),
        1_000
    );

    // No leaked permits: the post-run gate can be fully reacquired, blocks the
    // over-limit acquisition, and re-admits after release.
    let mut permits = Vec::new();
    for index in 0..8_usize {
        let permit = tokio::time::timeout(Duration::from_secs(2), gate.acquire())
            .await
            .unwrap_or_else(|_| panic!("request gate leaked permit slot {index}"));
        permits.push(permit);
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(150), gate.acquire())
            .await
            .is_err(),
        "request gate over-admitted beyond its configured limit"
    );
    drop(permits);
    let reacquired = tokio::time::timeout(Duration::from_secs(2), gate.acquire())
        .await
        .expect("request gate did not release/reacquire after drop");
    drop(reacquired);

    let reader1 = RunReader::open(&run1_dir).expect("run1 reader");
    assert_eq!(
        reader1.snapshot().expect("run1 snapshot").progress.done,
        1_000
    );
    let run1_internal_bytes = fs::read(run1_dir.join("links/internal.csv")).expect("run1 csv");
    let run1_matches_bytes = fs::read(run1_dir.join("flags/matches.jsonl")).expect("run1 jsonl");
    let run1_manifest_bytes = fs::read(run1_dir.join("run.json")).expect("run1 manifest");
    drop(handle1);
    let closed1 = tokio::time::timeout(Duration::from_secs(1), rx1.recv()).await;
    assert!(
        matches!(closed1, Ok(None)),
        "run1 event channel did not close: {closed1:?}"
    );
    let run1_files: HashSet<PathBuf> = collect_files(&run1_dir).into_iter().collect();

    // Second run on the same fixture, excluding both subdomains mid-run.
    let run2_dir = temp.run_dir("run2");
    let gate2 = RequestGate::new(8);
    let mut spec2 = spec1;
    spec2.run_id = Some(Uuid::now_v7().to_string());
    spec2.site_id = Some(Uuid::now_v7().to_string());
    spec2.batch_id = Some(Uuid::now_v7().to_string());
    let alpha_requests_before_run2 = fixture.requests_for_host(&alpha_host).len();
    let beta_requests_before_run2 = fixture.requests_for_host(&beta_host).len();
    let run2_started = Instant::now();
    let (handle2, mut rx2) = start_run_with_gate(&run2_dir, spec2, Arc::clone(&gate2)).await;
    wait_for_host_requests(
        &fixture,
        &alpha_host,
        alpha_requests_before_run2 + 1,
        Duration::from_secs(10),
    )
    .await;
    wait_for_host_requests(
        &fixture,
        &beta_host,
        beta_requests_before_run2 + 1,
        Duration::from_secs(10),
    )
    .await;
    let beta_record = handle2
        .exclude_subdomain(&beta_host)
        .await
        .expect("exclude beta mid-run");
    assert_eq!(beta_record.host, beta_host);
    assert_eq!(beta_record.discovered_urls, 499);
    assert!(beta_record.excluded_at.is_some());
    let alpha_record = handle2
        .exclude_subdomain(&alpha_host)
        .await
        .expect("exclude alpha mid-run");
    assert_eq!(alpha_record.host, alpha_host);
    assert_eq!(alpha_record.discovered_urls, 500);
    assert!(alpha_record.excluded_at.is_some());
    let snapshot2 = wait_run(&handle2, Duration::from_secs(30)).await;
    let run2_elapsed = run2_started.elapsed();
    eprintln!(
        "1000-page crawl run1={run1_elapsed:?} run2={run2_elapsed:?} max_active={}",
        fixture.max_active()
    );
    assert_eq!(snapshot2.state, RunState::Completed);
    assert_eq!(snapshot2.progress.failed, 0);
    assert_eq!(snapshot2.progress.queued, 0);
    assert_eq!(snapshot2.progress.in_flight, 0);
    assert_eq!(snapshot2.progress.done + snapshot2.progress.excluded, 1_000);
    assert_eq!(snapshot2.progress.active_hosts, 1);
    assert!(snapshot2.progress.done >= 1);
    while rx2.try_recv().is_ok() {}

    let manifest2 = read_manifest(&run2_dir);
    assert_eq!(manifest2.state, RunState::Completed);
    assert_ne!(manifest2.run_id, manifest1.run_id);
    assert_eq!(manifest2.counts.done + manifest2.counts.excluded, 1_000);
    assert_eq!(manifest2.counts.matches, 1);
    assert_eq!(manifest2.counts.pages_scanned, 1);
    assert_manifest_hashes_and_containment(&run2_dir, &manifest2);
    let mut subdomains_excluded = HashSet::new();
    subdomains_excluded.insert(alpha_host.clone());
    subdomains_excluded.insert(beta_host.clone());
    let (internal2, external2, excluded2) =
        assert_links_and_csv_reconcile(&handle2, &run2_dir, &manifest2, &subdomains_excluded).await;
    assert!(internal2.is_empty());
    assert!(external2.is_empty());
    let subdomains2 = handle2.subdomains().await.expect("run2 subdomains");
    assert_eq!(subdomains2.active.len(), 1);
    assert_eq!(subdomains2.active[0].host, domain);
    assert_eq!(subdomains2.excluded.len(), 2);
    let done_sub_pages = snapshot2.progress.done - 1;
    let crawled_sub_pages: u64 = subdomains2
        .excluded
        .iter()
        .map(|record| record.crawled_urls)
        .sum();
    assert_eq!(crawled_sub_pages, done_sub_pages);
    assert_eq!(excluded2.len() as u64, 999 + done_sub_pages);
    assert!(excluded2.iter().all(|row| {
        row.source_host == domain && subdomains_excluded.contains(&row.target_host)
            || subdomains_excluded.contains(&row.source_host) && row.target_host == domain
    }));
    let (matches2, coverage2) = all_matches(&handle2).await;
    assert_eq!(matches2.len(), 1);
    assert_eq!(matches2[0].host, domain);
    assert_eq!(coverage2.pages_scanned, 1);
    assert_matches_and_jsonl_reconcile(&run2_dir, &manifest2, &matches2, coverage2);
    let raw2_matches: i64 = {
        let connection = rusqlite::Connection::open_with_flags(
            run2_dir.join("run.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("run2 db");
        connection
            .query_row("SELECT COUNT(*) FROM matches", [], |row| row.get(0))
            .expect("run2 raw matches")
    };
    assert_eq!(raw2_matches as u64, snapshot2.progress.done);

    // Run 1 outputs remain byte-identical and independent of run 2.
    assert_eq!(
        fs::read(run1_dir.join("run.json")).expect("run1 manifest after run2"),
        run1_manifest_bytes
    );
    assert_eq!(
        fs::read(run1_dir.join("links/internal.csv")).expect("run1 csv after run2"),
        run1_internal_bytes
    );
    assert_eq!(
        fs::read(run1_dir.join("flags/matches.jsonl")).expect("run1 jsonl after run2"),
        run1_matches_bytes
    );
    let run1_files_after: HashSet<PathBuf> = collect_files(&run1_dir).into_iter().collect();
    assert_eq!(run1_files, run1_files_after);
    let reader1_after = RunReader::open(&run1_dir).expect("run1 reader after run2");
    assert_eq!(
        reader1_after.snapshot().expect("run1 after").progress.done,
        1_000
    );
    assert_eq!(
        reader1_after
            .matches(MatchQuery {
                pattern_set: None,
                search: None,
                cursor: None,
                limit: 1000,
            })
            .expect("run1 matches after")
            .items
            .len(),
        1_000
    );
    let reader2 = RunReader::open(&run2_dir).expect("run2 reader");
    assert_eq!(
        reader2.snapshot().expect("run2 snapshot").state,
        RunState::Completed
    );
    assert_eq!(
        reader1
            .matches(MatchQuery {
                pattern_set: None,
                search: None,
                cursor: None,
                limit: 1000,
            })
            .expect("run1 full matches")
            .items
            .len(),
        1_000
    );
    assert_eq!(
        reader1
            .matches(MatchQuery {
                pattern_set: None,
                search: None,
                cursor: None,
                limit: 1000,
            })
            .expect("run1 full matches")
            .items
            .len(),
        1_000
    );

    drop(handle2);
    let closed2 = tokio::time::timeout(Duration::from_secs(1), rx2.recv()).await;
    assert!(
        matches!(closed2, Ok(None)),
        "run2 event channel did not close: {closed2:?}"
    );
    assert!(
        collect_files(&run2_dir).iter().all(|path| !path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(".tmp-"))),
        "no temporary files should remain after run2 completion"
    );
}
