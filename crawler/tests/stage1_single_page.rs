mod fixture_server;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fixture_server::{COMPRESSED_PAYLOAD, FixtureServer};
use multicrawler_crawler::http::{
    AttemptOutcome, FetchFailureKind, HttpSession, HttpTimeouts, RetryKind, TimeoutKind,
};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::{
    CrawlHandle, CrawlRun, CrawlRunSpec, RequestGate, RunEvent, RunReader, RunSecrets, RunSnapshot,
    RunState, Scope,
};
use rusqlite::OpenFlags;
use sha2::{Digest, Sha256};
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
        let run_dir = self.path.join(name);
        fs::create_dir_all(&run_dir).expect("create run dir");
        run_dir
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn make_spec(root_url: &str) -> CrawlRunSpec {
    CrawlRunSpec {
        run_id: Some("01900000-0000-7000-8000-000000000201".to_owned()),
        site_id: Some("01900000-0000-7000-8000-000000000202".to_owned()),
        batch_id: Some("01900000-0000-7000-8000-000000000203".to_owned()),
        root_url: root_url.to_owned(),
        ..CrawlRunSpec::default()
    }
}

async fn start_run_in(
    run_dir: &Path,
    root_url: &str,
    gate: Arc<RequestGate>,
    secrets: RunSecrets,
) -> (CrawlHandle, mpsc::Receiver<RunEvent>) {
    let (events_tx, events_rx) = mpsc::channel(256);
    let handle = CrawlRun::start(run_dir, make_spec(root_url), secrets, gate, events_tx)
        .await
        .expect("start run");
    (handle, events_rx)
}

async fn wait_with_timeout(handle: &CrawlHandle, duration: Duration) -> RunSnapshot {
    tokio::time::timeout(duration, handle.wait())
        .await
        .expect("run wait timed out")
        .expect("run supervisor result")
}

fn drain_events(receiver: &mut mpsc::Receiver<RunEvent>) -> Vec<RunEvent> {
    let mut events = Vec::new();
    while let Ok(event) = receiver.try_recv() {
        events.push(event);
    }
    events
}

struct UrlRow {
    state: String,
    http_status: Option<i64>,
    error: Option<String>,
    final_url: Option<String>,
    attempt_count: i64,
}

fn read_url_row(run_dir: &Path) -> UrlRow {
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open run.db read-only");
    connection
        .query_row(
            "SELECT state, http_status, error, final_url, attempt_count
             FROM urls ORDER BY depth ASC, rowid ASC LIMIT 1",
            [],
            |row| {
                Ok(UrlRow {
                    state: row.get(0)?,
                    http_status: row.get(1)?,
                    error: row.get(2)?,
                    final_url: row.get(3)?,
                    attempt_count: row.get(4)?,
                })
            },
        )
        .expect("read url row")
}

fn query_i64(run_dir: &Path, sql: &str) -> i64 {
    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open run.db read-only");
    connection
        .query_row(sql, [], |row| row.get(0))
        .expect("query scalar")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

fn read_csv(path: &Path) -> (String, Vec<csv::StringRecord>) {
    let bytes = fs::read(path).expect("read csv");
    assert_eq!(
        &bytes[..3],
        &[0xEF, 0xBB, 0xBF],
        "BOM in {}",
        path.display()
    );
    let mut reader = csv::ReaderBuilder::new().from_reader(&bytes[3..]);
    let header = reader
        .headers()
        .expect("csv header")
        .iter()
        .collect::<Vec<_>>()
        .join(",");
    let records = reader
        .records()
        .collect::<Result<Vec<_>, _>>()
        .expect("csv records");
    (header, records)
}

fn read_manifest(run_dir: &Path) -> RunManifest {
    serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read run.json"))
        .expect("parse run manifest")
}

fn event_run_id(event: &RunEvent) -> &str {
    match event {
        RunEvent::RunStateChanged { run_id, .. }
        | RunEvent::RunProgress { run_id, .. }
        | RunEvent::RunLog { run_id, .. }
        | RunEvent::RunDataChanged { run_id, .. }
        | RunEvent::RunFinished { run_id, .. }
        | RunEvent::VerificationRequired { run_id, .. }
        | RunEvent::VerificationResolved { run_id, .. } => run_id,
    }
}

fn collect_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files
}

#[tokio::test]
async fn seed_run_completes_with_contract_layout_manifest_and_reader_queries() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-seed");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/", fixture.base_url);
    let gate = RequestGate::new(4);
    let (handle, _events) = start_run_in(&run_dir, &root_url, gate, RunSecrets::default()).await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(snapshot.progress.failed, 0);
    assert_eq!(snapshot.progress.skipped, 0);
    assert_eq!(snapshot.progress.queued, 0);
    assert_eq!(snapshot.progress.in_flight, 0);
    assert_eq!(snapshot.progress.active_hosts, 1);
    assert_eq!(snapshot.pause_reason, None);
    assert_eq!(snapshot.pending_verification, None);

    let config = handle.config().await.expect("handle config");
    assert_eq!(config.root_url, format!("{}/", fixture.base_url));
    assert_eq!(config.registrable_domain, "127.0.0.1");
    assert_eq!(config.scope, Scope::HostExact);
    assert!(!config.psl_snapshot_date.is_empty());
    assert_eq!(config.snapshot_hash.len(), 64);

    let reader = RunReader::open(&run_dir).expect("open reader");
    assert_eq!(reader.snapshot().expect("reader snapshot"), snapshot);
    assert_eq!(reader.config().expect("reader config"), config);
    let reader_logs = reader.logs(None, 100).expect("reader logs");
    assert_eq!(
        handle.logs(None, 100).await.expect("handle logs"),
        reader_logs
    );
    assert!(!reader_logs.items.is_empty());
    assert!(
        reader_logs
            .items
            .windows(2)
            .all(|window| window[0].seq < window[1].seq)
    );

    for relative in [
        "run.db",
        "run.json",
        "links/internal.csv",
        "links/external.csv",
        "links/excluded.csv",
        "flags/matches.jsonl",
        "logs/run.log",
    ] {
        assert!(
            run_dir.join(relative).is_file(),
            "missing contract output {relative}"
        );
    }
    let (internal_header, internal_rows) = read_csv(&run_dir.join("links/internal.csv"));
    assert_eq!(
        internal_header,
        "source_url,target_url,anchor_text,kind,source_host,target_host,source_depth"
    );
    assert!(internal_rows.is_empty());
    let (external_header, external_rows) = read_csv(&run_dir.join("links/external.csv"));
    assert_eq!(
        external_header,
        "source_url,target_url,anchor_text,kind,source_host,target_host,source_depth"
    );
    assert!(external_rows.is_empty());
    let (excluded_header, excluded_rows) = read_csv(&run_dir.join("links/excluded.csv"));
    assert_eq!(
        excluded_header,
        "source_url,target_url,anchor_text,kind,source_host,target_host,source_depth,exclusion_reason"
    );
    assert!(excluded_rows.is_empty());

    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.schema_version, 1);
    assert_eq!(manifest.state, RunState::Completed);
    assert_eq!(manifest.run_id, "01900000-0000-7000-8000-000000000201");
    assert_eq!(
        manifest.site_id.as_deref(),
        Some("01900000-0000-7000-8000-000000000202")
    );
    assert_eq!(
        manifest.batch_id.as_deref(),
        Some("01900000-0000-7000-8000-000000000203")
    );
    assert_eq!(manifest.config_snapshot.registrable_domain, "127.0.0.1");
    assert_eq!(manifest.config_snapshot.scope, Scope::HostExact);
    assert!(!manifest.config_snapshot.psl_snapshot_date.is_empty());
    assert_eq!(manifest.config_snapshot.snapshot_hash.len(), 64);
    assert_eq!(manifest.export_generation, 1);
    assert_eq!(manifest.counts.done, 1);
    assert!(manifest.finished_at.is_some());
    for output in &manifest.outputs {
        let bytes = fs::read(run_dir.join(&output.path)).expect("read output");
        assert_eq!(output.size_bytes, bytes.len() as u64, "{}", output.path);
        assert_eq!(output.sha256, sha256_hex(&bytes), "{}", output.path);
    }
    let manifest_json: serde_json::Value =
        serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("run json"))
            .expect("json");
    assert_eq!(
        manifest_json["config_snapshot"]["registrable_domain"],
        "127.0.0.1"
    );
    assert_eq!(manifest_json["config_snapshot"]["scope"], "host_exact");
    assert!(
        manifest_json["config_snapshot"]["psl_snapshot_date"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
    );
    assert_eq!(
        manifest_json["config_snapshot"]["snapshot_hash"]
            .as_str()
            .expect("hash")
            .len(),
        64
    );

    let row = read_url_row(&run_dir);
    assert_eq!(row.state, "done");
    assert_eq!(row.http_status, Some(200));
    assert_eq!(row.final_url.as_deref(), Some(root_url.as_str()));
    assert_eq!(row.attempt_count, 1);
    assert_eq!(fixture.request_count("/"), 1);
}

#[tokio::test]
async fn events_have_strictly_increasing_seq_and_logs_match_persisted_rows() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-events");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/", fixture.base_url);
    let (handle, mut events_rx) = start_run_in(
        &run_dir,
        &root_url,
        RequestGate::new(2),
        RunSecrets::default(),
    )
    .await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    let events = drain_events(&mut events_rx);
    assert!(!events.is_empty());
    let seqs: Vec<u64> = events.iter().map(RunEvent::seq).collect();
    assert!(
        seqs.windows(2).all(|window| window[0] < window[1]),
        "event seq must be strictly increasing: {seqs:?}"
    );
    assert!(
        events
            .iter()
            .all(|event| { event_run_id(event) == "01900000-0000-7000-8000-000000000201" })
    );
    assert!(events.iter().any(|event| matches!(
        event,
        RunEvent::RunStateChanged {
            state: RunState::Running,
            ..
        }
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        RunEvent::RunStateChanged {
            state: RunState::Completed,
            pause_reason: None,
            ..
        }
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        RunEvent::RunProgress {
            state: RunState::Running,
            ..
        }
    )));

    let mut event_entries = Vec::new();
    for event in &events {
        if let RunEvent::RunLog { entries, .. } = event {
            assert!(!entries.is_empty());
            event_entries.extend(entries.clone());
        }
    }
    let persisted = handle.logs(None, 1000).await.expect("persisted logs");
    assert_eq!(event_entries, persisted.items);
    assert!(
        event_entries
            .windows(2)
            .all(|window| window[0].seq < window[1].seq)
    );

    let finished = events
        .iter()
        .find_map(|event| match event {
            RunEvent::RunFinished {
                state,
                output_dir,
                progress,
                ..
            } => Some((*state, output_dir, progress)),
            _ => None,
        })
        .expect("run_finished event");
    assert_eq!(finished.0, RunState::Completed);
    assert_eq!(finished.1, &run_dir);
    assert_eq!(finished.2, &snapshot.progress);

    let connection = rusqlite::Connection::open_with_flags(
        run_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open db");
    let mut statement = connection
        .prepare("SELECT seq, kind FROM run_events ORDER BY seq ASC")
        .expect("prepare events");
    let persisted_events: Vec<(i64, String)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query events")
        .collect::<Result<_, _>>()
        .expect("collect events");
    assert_eq!(persisted_events.len(), events.len());
    for (event, (seq, kind)) in events.iter().zip(persisted_events.iter()) {
        assert_eq!(*seq as u64, event.seq());
        assert_eq!(kind, event.event_type());
    }
}

#[tokio::test]
async fn in_scope_redirect_is_followed_once_and_records_final_url() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-redirect");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/redirect-internal", fixture.base_url);
    let (handle, _events) = start_run_in(
        &run_dir,
        &root_url,
        RequestGate::new(2),
        RunSecrets::default(),
    )
    .await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    let row = read_url_row(&run_dir);
    assert_eq!(row.state, "done");
    assert_eq!(row.http_status, Some(200));
    assert_eq!(
        row.final_url.as_deref(),
        Some(format!("{}/landing", fixture.base_url).as_str())
    );
    assert_eq!(fixture.request_count("/redirect-internal"), 1);
    assert_eq!(fixture.request_count("/landing"), 1);
    assert_eq!(query_i64(&run_dir, "SELECT COUNT(*) FROM urls"), 1);
    let (_, external_rows) = read_csv(&run_dir.join("links/external.csv"));
    assert!(external_rows.is_empty());
}

#[tokio::test]
async fn out_of_scope_redirect_is_recorded_externally_and_never_fetched() {
    let fixture = FixtureServer::start().await;
    let external = FixtureServer::start().await;
    let temp = TempDir::new("stage1-external");
    let run_dir = temp.run_dir("run");
    let target = format!("http://localhost:{}/landing", external.addr.port());
    let encoded = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("to", &target)
        .finish();
    let root_url = format!("{}/redirect-external?{encoded}", fixture.base_url);
    let (handle, _events) = start_run_in(
        &run_dir,
        &root_url,
        RequestGate::new(2),
        RunSecrets::default(),
    )
    .await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(
        external.requests().len(),
        0,
        "external host must not be fetched"
    );
    assert_eq!(fixture.request_count("/redirect-external"), 1);

    let row = read_url_row(&run_dir);
    assert_eq!(row.state, "done");
    assert_eq!(row.http_status, Some(302));
    assert_eq!(row.final_url.as_deref(), Some(target.as_str()));

    let (header, rows) = read_csv(&run_dir.join("links/external.csv"));
    assert_eq!(
        header,
        "source_url,target_url,anchor_text,kind,source_host,target_host,source_depth"
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get(0), Some(root_url.as_str()));
    assert_eq!(rows[0].get(1), Some(target.as_str()));
    assert_eq!(rows[0].get(2), Some(""));
    assert_eq!(rows[0].get(3), Some("redirect"));
    assert_eq!(rows[0].get(4), Some("127.0.0.1"));
    assert_eq!(rows[0].get(5), Some("localhost"));
    assert_eq!(rows[0].get(6), Some("0"));
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.links_external, 1);
    assert_eq!(manifest.counts.links_internal, 0);
}

#[tokio::test]
async fn redirect_loop_fails_after_ten_followed_hops() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-loop");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/loop", fixture.base_url);
    let (handle, _events) = start_run_in(
        &run_dir,
        &root_url,
        RequestGate::new(2),
        RunSecrets::default(),
    )
    .await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.failed, 1);
    assert_eq!(snapshot.progress.done, 0);
    let row = read_url_row(&run_dir);
    assert_eq!(row.state, "failed");
    assert_eq!(row.http_status, Some(302));
    let error = row.error.unwrap_or_default().to_ascii_lowercase();
    assert!(
        error.contains("redirect limit"),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.request_count("/loop"), 11);
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.state, RunState::CompletedWithErrors);
    assert_eq!(manifest.counts.failed, 1);
}

#[tokio::test]
async fn http_404_is_recorded_done_without_retry() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-404");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/status/404", fixture.base_url);
    let (handle, _events) = start_run_in(
        &run_dir,
        &root_url,
        RequestGate::new(2),
        RunSecrets::default(),
    )
    .await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(fixture.request_count("/status/404"), 1);
    let row = read_url_row(&run_dir);
    assert_eq!(row.state, "done");
    assert_eq!(row.http_status, Some(404));
}

#[tokio::test]
async fn retry_500_then_200_succeeds_on_second_attempt() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-retry500");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/retry/500", fixture.base_url);
    let (handle, _events) = start_run_in(
        &run_dir,
        &root_url,
        RequestGate::new(2),
        RunSecrets::default(),
    )
    .await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(fixture.request_count("/retry/500"), 2);
    assert_eq!(query_i64(&run_dir, "SELECT COUNT(*) FROM attempts"), 2);
    let row = read_url_row(&run_dir);
    assert_eq!(row.state, "done");
    assert_eq!(row.http_status, Some(200));
    assert_eq!(row.attempt_count, 2);
}

#[tokio::test]
async fn persistent_503_exhausts_three_attempts_and_fails_the_run_url() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-retry503");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/retry/503", fixture.base_url);
    let (handle, _events) = start_run_in(
        &run_dir,
        &root_url,
        RequestGate::new(2),
        RunSecrets::default(),
    )
    .await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.failed, 1);
    assert_eq!(fixture.request_count("/retry/503"), 3);
    assert_eq!(query_i64(&run_dir, "SELECT COUNT(*) FROM attempts"), 3);
    let row = read_url_row(&run_dir);
    assert_eq!(row.state, "failed");
    assert_eq!(row.http_status, Some(503));
    let error = row.error.unwrap_or_default().to_ascii_lowercase();
    assert!(error.contains("503"), "unexpected error: {error}");
    assert!(error.contains("3 attempts"), "unexpected error: {error}");
}

#[tokio::test]
async fn retry_after_schedules_retry_two_seconds_later_without_blocking_other_work() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-retry-after");
    let run_a_dir = temp.run_dir("run-a");
    let run_b_dir = temp.run_dir("run-b");
    let gate = RequestGate::new(1);
    let root_a = format!("{}/retry/429", fixture.base_url);
    let (handle_a, _events_a) = start_run_in(
        &run_a_dir,
        &root_a,
        Arc::clone(&gate),
        RunSecrets::default(),
    )
    .await;

    let wait_deadline = Instant::now() + Duration::from_secs(3);
    while fixture.request_count("/retry/429") == 0 && Instant::now() < wait_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fixture.request_count("/retry/429"), 1);

    let root_b = format!("{}/", fixture.base_url);
    let (handle_b, _events_b) = start_run_in(
        &run_b_dir,
        &root_b,
        Arc::clone(&gate),
        RunSecrets::default(),
    )
    .await;
    let started_b = Instant::now();
    let snapshot_b = tokio::time::timeout(Duration::from_millis(800), handle_b.wait())
        .await
        .expect("second run must not be blocked by parked retry")
        .expect("second run result");
    assert!(started_b.elapsed() < Duration::from_millis(800));
    assert_eq!(snapshot_b.state, RunState::Completed);
    assert_eq!(snapshot_b.progress.done, 1);

    let snapshot_a = wait_with_timeout(&handle_a, Duration::from_secs(6)).await;
    assert_eq!(snapshot_a.state, RunState::Completed);
    assert_eq!(snapshot_a.progress.done, 1);
    let requests: Vec<_> = fixture
        .requests()
        .into_iter()
        .filter(|request| request.path == "/retry/429")
        .collect();
    assert_eq!(requests.len(), 2);
    let spacing = requests[1].at.duration_since(requests[0].at);
    assert!(
        spacing >= Duration::from_secs(2),
        "Retry-After 2 must delay retry by at least two seconds, got {spacing:?}"
    );

    let connection = rusqlite::Connection::open_with_flags(
        run_a_dir.join("run.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("open run a db");
    let (outcome, retry_after_ms, next_attempt_at): (String, Option<i64>, Option<String>) =
        connection
            .query_row(
                "SELECT outcome, retry_after_ms, next_attempt_at FROM attempts ORDER BY id ASC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("first attempt");
    assert_eq!(outcome, "retry");
    assert_eq!(retry_after_ms, Some(2000));
    assert!(next_attempt_at.is_some());
    let attempts: i64 = connection
        .query_row("SELECT COUNT(*) FROM attempts", [], |row| row.get(0))
        .expect("attempt count");
    assert_eq!(attempts, 2);
}

#[tokio::test]
async fn header_storm_with_80kib_csp_and_150_set_cookie_headers_is_accepted() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-headers");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/headers", fixture.base_url);
    let (handle, _events) = start_run_in(
        &run_dir,
        &root_url,
        RequestGate::new(2),
        RunSecrets::default(),
    )
    .await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    assert_eq!(snapshot.progress.done, 1);
    assert_eq!(fixture.request_count("/headers"), 1);
    let row = read_url_row(&run_dir);
    assert_eq!(row.state, "done");
    assert_eq!(row.http_status, Some(200));
}

#[tokio::test]
async fn oversized_bodies_are_aborted_as_too_large() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-large");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/large", fixture.base_url);
    let (handle, _events) = start_run_in(
        &run_dir,
        &root_url,
        RequestGate::new(2),
        RunSecrets::default(),
    )
    .await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(10)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.failed, 1);
    assert_eq!(fixture.request_count("/large"), 1);
    let row = read_url_row(&run_dir);
    assert_eq!(row.state, "failed");
    let error = row.error.unwrap_or_default().to_ascii_lowercase();
    assert!(
        error.contains("exceeds") || error.contains("large"),
        "{error}"
    );

    let spec = make_spec(&format!("{}/", fixture.base_url));
    let session = HttpSession::new(&spec, &RunSecrets::default()).expect("http session");
    let stream_url = Url::parse(&format!("{}/large-stream", fixture.base_url)).expect("url");
    let outcome = tokio::time::timeout(Duration::from_secs(10), session.fetch_once(&stream_url))
        .await
        .expect("stream cap timeout");
    assert!(
        matches!(
            outcome,
            AttemptOutcome::Failure(ref failure)
                if failure.kind == FetchFailureKind::BodyTooLarge
        ),
        "unexpected streamed body outcome: {outcome:?}"
    );
}

#[tokio::test]
async fn gzip_brotli_zstd_and_deflate_bodies_decode_correctly() {
    let fixture = FixtureServer::start().await;
    let spec = make_spec(&format!("{}/", fixture.base_url));
    let session = HttpSession::new(&spec, &RunSecrets::default()).expect("http session");
    for encoding in ["gzip", "br", "zstd", "deflate"] {
        let url = Url::parse(&format!("{}/compressed/{encoding}", fixture.base_url)).expect("url");
        let outcome = session.fetch_once(&url).await;
        match outcome {
            AttemptOutcome::Response(response) => {
                assert_eq!(response.status, 200, "{encoding}");
                assert_eq!(
                    String::from_utf8(response.body).expect("utf8"),
                    COMPRESSED_PAYLOAD,
                    "{encoding} body mismatch"
                );
            }
            other => panic!("unexpected outcome for {encoding}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn header_and_body_idle_timeouts_return_typed_outcomes() {
    let fixture = FixtureServer::start().await;
    let spec = make_spec(&format!("{}/", fixture.base_url));
    let header_url = Url::parse(&format!("{}/slow-header?ms=500", fixture.base_url)).expect("url");
    let header_session = HttpSession::with_timeouts(
        &spec,
        &RunSecrets::default(),
        HttpTimeouts {
            connect: Duration::from_millis(500),
            response_headers: Duration::from_millis(100),
            body_idle: Duration::from_millis(500),
            total: Duration::from_secs(3),
        },
    )
    .expect("session");
    let started = Instant::now();
    let outcome = header_session.fetch_once(&header_url).await;
    assert!(started.elapsed() < Duration::from_millis(450));
    match outcome {
        AttemptOutcome::Retryable(failure) => {
            assert!(
                matches!(
                    failure.kind,
                    RetryKind::Timeout(TimeoutKind::ResponseHeaders)
                ),
                "unexpected header timeout kind: {failure:?}"
            );
        }
        other => panic!("unexpected slow-header outcome: {other:?}"),
    }

    let body_url = Url::parse(&format!("{}/slow-body?ms=500", fixture.base_url)).expect("url");
    let body_session = HttpSession::with_timeouts(
        &spec,
        &RunSecrets::default(),
        HttpTimeouts {
            connect: Duration::from_millis(500),
            response_headers: Duration::from_millis(1000),
            body_idle: Duration::from_millis(100),
            total: Duration::from_secs(3),
        },
    )
    .expect("session");
    let started = Instant::now();
    let outcome = body_session.fetch_once(&body_url).await;
    assert!(started.elapsed() < Duration::from_millis(900));
    match outcome {
        AttemptOutcome::Retryable(failure) => {
            assert!(
                matches!(failure.kind, RetryKind::Timeout(TimeoutKind::BodyIdle)),
                "unexpected body timeout kind: {failure:?}"
            );
        }
        other => panic!("unexpected slow-body outcome: {other:?}"),
    }
}

#[tokio::test]
async fn truncated_body_is_classified_as_retryable() {
    let fixture = FixtureServer::start().await;
    let spec = make_spec(&format!("{}/", fixture.base_url));
    let session = HttpSession::new(&spec, &RunSecrets::default()).expect("http session");
    let url = Url::parse(&format!("{}/truncated", fixture.base_url)).expect("url");
    let outcome = session.fetch_once(&url).await;
    match outcome {
        AttemptOutcome::Retryable(failure) => {
            assert_eq!(failure.kind, RetryKind::TruncatedBody, "{failure:?}");
        }
        other => panic!("unexpected truncated outcome: {other:?}"),
    }
}

#[tokio::test]
async fn connect_timeout_returns_typed_outcome() {
    // TEST-NET-1 address is not routed; a short connect timeout triggers.
    let spec = make_spec("http://192.0.2.1:81/");
    let session = HttpSession::with_timeouts(
        &spec,
        &RunSecrets::default(),
        HttpTimeouts {
            connect: Duration::from_millis(120),
            response_headers: Duration::from_secs(2),
            body_idle: Duration::from_secs(2),
            total: Duration::from_secs(3),
        },
    )
    .expect("session");
    let url = Url::parse("http://192.0.2.1:81/").expect("url");
    let outcome = session.fetch_once(&url).await;
    match outcome {
        AttemptOutcome::Retryable(failure) => {
            assert!(
                matches!(failure.kind, RetryKind::Timeout(TimeoutKind::Connect)),
                "unexpected connect outcome: {failure:?}"
            );
        }
        other => panic!("unexpected connect outcome: {other:?}"),
    }
}

#[tokio::test]
async fn imported_cookie_is_sent_host_only_and_never_leaks_to_outputs() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-secret");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/", fixture.base_url);
    let canary = "canary-cookie-secret-4242";
    let secrets = RunSecrets {
        imported_cookie_header: Some(format!("session={canary}; theme=dark")),
    };
    let (handle, mut events_rx) =
        start_run_in(&run_dir, &root_url, RequestGate::new(2), secrets).await;

    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::Completed);
    let requests = fixture.requests();
    assert_eq!(requests.len(), 1);
    let cookie = requests[0].cookie.as_deref().unwrap_or_default();
    assert!(cookie.contains(&format!("session={canary}")), "{cookie}");
    assert!(cookie.contains("theme=dark"), "{cookie}");

    let events = drain_events(&mut events_rx);
    let event_debug = format!("{events:?}");
    assert!(!event_debug.contains(canary));
    let log_text = fs::read_to_string(run_dir.join("logs/run.log")).expect("run log");
    assert!(!log_text.contains(canary));
    let manifest_text = fs::read_to_string(run_dir.join("run.json")).expect("manifest");
    assert!(!manifest_text.contains(canary));
    let logs = handle.logs(None, 100).await.expect("logs");
    assert!(!format!("{logs:?}").contains(canary));
    for file in collect_files(&run_dir) {
        let bytes = fs::read(&file).expect("read run file");
        assert!(
            !bytes
                .windows(canary.len())
                .any(|window| window == canary.as_bytes()),
            "secret leaked into {}",
            file.display()
        );
    }
}

#[tokio::test]
async fn challenge_signal_is_typed_and_skips_when_fallback_disabled() {
    let fixture = FixtureServer::start().await;
    let temp = TempDir::new("stage1-challenge");
    let run_dir = temp.run_dir("run");
    let root_url = format!("{}/challenge", fixture.base_url);
    let mut spec = make_spec(&root_url);
    spec.browser_fallback_enabled = false;
    let (events_tx, _events_rx) = mpsc::channel(64);
    let handle = CrawlRun::start(
        &run_dir,
        spec,
        RunSecrets::default(),
        RequestGate::new(2),
        events_tx,
    )
    .await
    .expect("start run");
    let snapshot = wait_with_timeout(&handle, Duration::from_secs(5)).await;
    assert_eq!(snapshot.state, RunState::CompletedWithErrors);
    assert_eq!(snapshot.progress.skipped, 1);
    let row = read_url_row(&run_dir);
    assert_eq!(row.state, "skipped");
    assert_eq!(fixture.request_count("/challenge"), 1);
    let manifest = read_manifest(&run_dir);
    assert_eq!(manifest.counts.blocked_challenges, 1);
}
