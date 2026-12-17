use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use multicrawler_crawler::{
    CrawlError, CrawlHandle, CrawlRun, CrawlRunSpec, FileListing, LinkClassification, LinkPage,
    LinkQuery, LinkRow, MatchPage, MatchQuery, MatchRow, RequestGate, RequestPermit,
    RunConfigSnapshot, RunEvent, RunReader, RunSecrets, RunSnapshot, SubdomainList,
    SubdomainRecord,
};
use serde_json::json;
use tokio::sync::mpsc;

fn valid_spec() -> CrawlRunSpec {
    CrawlRunSpec {
        root_url: "https://example.com/".to_owned(),
        ..CrawlRunSpec::default()
    }
}

#[tokio::test]
async fn request_gate_admits_limit_and_blocks_next() {
    let gate: Arc<RequestGate> = RequestGate::new(2);
    let first: RequestPermit<'_> = gate.acquire().await;
    let second: RequestPermit<'_> = gate.acquire().await;

    assert!(
        tokio::time::timeout(Duration::from_millis(50), gate.acquire())
            .await
            .is_err(),
        "third acquisition must wait while two permits are held"
    );

    drop(first);
    let third = tokio::time::timeout(Duration::from_millis(200), gate.acquire())
        .await
        .expect("released permit admits a waiting acquisition");
    drop(second);
    drop(third);
}

#[tokio::test]
async fn request_gate_lower_limit_takes_effect_after_permit_release() {
    let gate = RequestGate::new(2);
    let first = gate.acquire().await;
    let second = gate.acquire().await;

    gate.set_limit(1);
    drop(second);
    // One permit is still in flight and the lowered limit is 1, so a new
    // acquisition must wait until the remaining permit releases.
    assert!(
        tokio::time::timeout(Duration::from_millis(50), gate.acquire())
            .await
            .is_err(),
        "lowered limit must block new acquisition while one permit remains in flight"
    );

    drop(first);
    let third = tokio::time::timeout(Duration::from_millis(200), gate.acquire())
        .await
        .expect("released permit admits acquisition under lowered limit");
    drop(third);
}

#[tokio::test]
async fn request_gate_raising_limit_admits_waiting_work_immediately() {
    let gate = RequestGate::new(1);
    let held = gate.acquire().await;

    let (acquired_tx, mut acquired_rx) = mpsc::channel::<()>(1);
    let waiter_gate = Arc::clone(&gate);
    let waiter = tokio::spawn(async move {
        let permit = waiter_gate.acquire().await;
        let _ = acquired_tx.send(()).await;
        drop(permit);
    });

    assert!(
        tokio::time::timeout(Duration::from_millis(50), acquired_rx.recv())
            .await
            .is_err(),
        "waiter must block at limit 1"
    );

    gate.set_limit(3);
    tokio::time::timeout(Duration::from_millis(500), acquired_rx.recv())
        .await
        .expect("waiter admitted after limit increase")
        .expect("waiter task completed");
    waiter.await.expect("waiter task joined");
    drop(held);
}

#[tokio::test]
async fn request_gate_raising_limit_admits_multiple_waiters() {
    let gate = RequestGate::new(1);
    let held = gate.acquire().await;

    let (acquired_tx, mut acquired_rx) = mpsc::channel::<()>(4);
    let mut waiters = Vec::new();
    for _ in 0..2 {
        let waiter_gate = Arc::clone(&gate);
        let tx = acquired_tx.clone();
        waiters.push(tokio::spawn(async move {
            let permit = waiter_gate.acquire().await;
            let _ = tx.send(()).await;
            drop(permit);
        }));
    }
    drop(acquired_tx);

    assert!(
        tokio::time::timeout(Duration::from_millis(50), acquired_rx.recv())
            .await
            .is_err(),
        "waiters must block at limit 1"
    );

    gate.set_limit(3);
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_millis(500), acquired_rx.recv())
            .await
            .expect("raised limit admits waiting work immediately")
            .expect("waiter sent acquisition signal");
    }
    for waiter in waiters {
        waiter.await.expect("waiter task joined");
    }
    drop(held);
}

/// Compile-time contract check for the frozen `Crawler Crate API (v1)`.
#[allow(dead_code)]
async fn frozen_api_signature_check(
    run_dir: &Path,
    spec: CrawlRunSpec,
    secrets: RunSecrets,
    gate: Arc<RequestGate>,
    events: mpsc::Sender<RunEvent>,
) -> Result<(), CrawlError> {
    let handle: CrawlHandle = CrawlRun::start(
        run_dir,
        spec.clone(),
        RunSecrets::default(),
        Arc::clone(&gate),
        events.clone(),
    )
    .await?;
    let _cloned_handle: CrawlHandle = handle.clone();
    let handle: CrawlHandle = CrawlRun::resume(run_dir, spec, secrets, gate, events).await?;

    let _: RunSnapshot = handle.pause().await?;
    let _: RunSnapshot = handle.cancel().await?;
    let _: SubdomainRecord = handle.exclude_subdomain("blog.example.com").await?;
    let _: () = handle.begin_verification().await?;
    let _: () = handle.complete_verification().await?;
    let _: () = handle.skip_verification().await?;
    let _: RunSnapshot = handle.snapshot().await?;
    let _: RunSnapshot = handle.wait().await?;
    let _: RunConfigSnapshot = handle.config().await?;
    let _: SubdomainList = handle.subdomains().await?;
    let _: LinkPage = handle
        .links(LinkQuery::new(LinkClassification::Internal))
        .await?;
    let _: MatchPage = handle.matches(MatchQuery::default()).await?;
    let _: FileListing = handle.files(None).await?;
    let _: FileListing = handle.files(Some("saved")).await?;
    let _: multicrawler_crawler::LogPage = handle.logs(None, 50).await?;
    let _: multicrawler_crawler::LogPage = handle.logs(Some("cursor"), 50).await?;

    let reader: RunReader = RunReader::open(run_dir)?;
    let _: RunSnapshot = reader.snapshot()?;
    let _: RunConfigSnapshot = reader.config()?;
    let _: SubdomainList = reader.subdomains()?;
    let _: LinkPage = reader.links(LinkQuery::new(LinkClassification::External))?;
    let _: MatchPage = reader.matches(MatchQuery::default())?;
    let _: FileListing = reader.files(Some("mirror"))?;
    let _: multicrawler_crawler::LogPage = reader.logs(None, 50)?;
    let _: multicrawler_crawler::LogPage = reader.logs(Some("cursor"), 50)?;
    Ok(())
}

#[tokio::test]
async fn start_and_resume_validate_then_return_typed_not_implemented() {
    let (events_tx, _events_rx) = mpsc::channel(4);
    let gate = RequestGate::new(2);
    let spec = valid_spec();

    let error = CrawlRun::start(
        Path::new("run-dir"),
        spec.clone(),
        RunSecrets::default(),
        Arc::clone(&gate),
        events_tx.clone(),
    )
    .await
    .expect_err("U1 stub returns typed error");
    assert!(matches!(
        error,
        CrawlError::NotImplemented {
            method: "CrawlRun::start"
        }
    ));
    assert_eq!(error.code(), "not_implemented");

    let mut invalid = spec.clone();
    invalid.per_site_concurrency = 0;
    let error = CrawlRun::start(
        Path::new("run-dir"),
        invalid,
        RunSecrets::default(),
        Arc::clone(&gate),
        events_tx.clone(),
    )
    .await
    .expect_err("invalid spec rejected by start");
    assert!(matches!(error, CrawlError::InvalidConfig { .. }));
    assert_eq!(error.field(), Some("per_site_concurrency"));

    let error = CrawlRun::resume(
        Path::new("run-dir"),
        spec,
        RunSecrets::default(),
        gate,
        events_tx,
    )
    .await
    .expect_err("U1 stub returns typed error");
    assert!(matches!(
        error,
        CrawlError::NotImplemented {
            method: "CrawlRun::resume"
        }
    ));
}

#[test]
fn run_reader_open_is_a_typed_stub_without_touching_disk() {
    let error = RunReader::open(Path::new("missing-run-dir")).expect_err("U1 stub");
    assert!(matches!(
        error,
        CrawlError::NotImplemented {
            method: "RunReader::open"
        }
    ));
    assert_eq!(error.code(), "not_implemented");
    assert_eq!(error.field(), None);
}

#[test]
fn dto_wire_field_names_match_contract() {
    let match_row = MatchRow {
        pattern_set: "Flags".to_owned(),
        pattern: "flag{".to_owned(),
        kind: multicrawler_crawler::PatternKind::Literal,
        url: "https://example.com/".to_owned(),
        host: "example.com".to_owned(),
        r#match: "flag{test}".to_owned(),
        context: "context flag{test} context".to_owned(),
    };
    let value = serde_json::to_value(&match_row).expect("serialize match row");
    assert_eq!(value["pattern_set"], "Flags");
    assert_eq!(value["pattern"], "flag{");
    assert_eq!(value["kind"], "literal");
    assert_eq!(value["url"], "https://example.com/");
    assert_eq!(value["host"], "example.com");
    assert_eq!(value["match"], "flag{test}");
    assert_eq!(value["context"], "context flag{test} context");
    assert!(value.get("match_text").is_none());

    let link_row = LinkRow {
        source_url: "https://example.com/".to_owned(),
        target_url: "https://example.com/a".to_owned(),
        anchor_text: "A".to_owned(),
        kind: multicrawler_crawler::LinkKind::Redirect,
        source_host: "example.com".to_owned(),
        target_host: "example.com".to_owned(),
        source_depth: 1,
        exclusion_reason: None,
    };
    let value = serde_json::to_value(&link_row).expect("serialize link row");
    assert_eq!(value["kind"], "redirect");
    assert_eq!(value["source_depth"], 1);
    assert!(value["exclusion_reason"].is_null());

    let link_query = LinkQuery {
        classification: LinkClassification::Excluded,
        search: Some("docs".to_owned()),
        cursor: Some("cursor".to_owned()),
        limit: 25,
    };
    assert_eq!(
        serde_json::to_value(&link_query).expect("serialize query"),
        json!({
            "classification": "excluded",
            "search": "docs",
            "cursor": "cursor",
            "limit": 25
        })
    );

    let match_query = MatchQuery {
        pattern_set: Some("Flags".to_owned()),
        search: Some("token".to_owned()),
        cursor: None,
        limit: 10,
    };
    assert_eq!(
        serde_json::to_value(&match_query).expect("serialize query"),
        json!({
            "pattern_set": "Flags",
            "search": "token",
            "cursor": null,
            "limit": 10
        })
    );
}
