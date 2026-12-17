use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use multicrawler_crawler::api::{ExclusionReason, LinkKind, LinkPage, LinkRow};
use multicrawler_crawler::events::{LogLevel, RunState};
use multicrawler_crawler::outputs::RunManifest;
use multicrawler_crawler::outputs::csv::{EXCLUDED_LINK_CSV_HEADER, LINK_CSV_HEADER};
use multicrawler_crawler::store::queries::{
    AttemptRecord, CommitOutcome, FinalPageAccount, NewRun, PageCommitData,
};
use multicrawler_crawler::store::{Store, UrlCompletion};
use multicrawler_crawler::{
    CrawlError, CrawlRunSpec, LinkClassification, LinkQuery, RunConfigSnapshot, Scope,
};
use rusqlite::params;
use sha2::{Digest, Sha256};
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

    fn path(&self) -> &Path {
        &self.path
    }

    fn run_dir(&self) -> PathBuf {
        let run_dir = self.path.join("run");
        fs::create_dir_all(&run_dir).expect("create run dir");
        run_dir
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn db_err(error: rusqlite::Error) -> CrawlError {
    CrawlError::Storage {
        path: None,
        message: error.to_string(),
    }
}

fn spec_for(root_url: &str) -> CrawlRunSpec {
    CrawlRunSpec {
        run_id: Some("01900000-0000-7000-8000-000000000101".to_owned()),
        site_id: Some("01900000-0000-7000-8000-000000000102".to_owned()),
        batch_id: Some("01900000-0000-7000-8000-000000000103".to_owned()),
        root_url: root_url.to_owned(),
        ..CrawlRunSpec::default()
    }
}

fn new_run(spec: &CrawlRunSpec, created_at: &str) -> NewRun {
    let config = spec.snapshot().expect("snapshot");
    NewRun {
        run_id: spec.run_id.clone().expect("run id"),
        site_id: spec.site_id.clone(),
        batch_id: spec.batch_id.clone(),
        original_root_url: spec.root_url.clone(),
        config,
        created_at: created_at.to_owned(),
    }
}

async fn initialized_store(run_dir: &Path, root_url: &str) -> Store {
    let store = Store::open_in_run_dir(run_dir).expect("open store");
    store
        .initialize_run(new_run(&spec_for(root_url), "2026-12-16T00:00:00.000Z"))
        .await
        .expect("initialize run");
    store
}

async fn complete_seed(store: &Store, now: &str) {
    let claim = store
        .claim_next_url("seed-lease", "2026-12-16T00:00:01.000Z", now)
        .await
        .expect("claim")
        .expect("seed queued");
    let committed = store
        .complete_url_claim(
            &claim.url_key,
            &claim.lease_token,
            UrlCompletion {
                http_status: Some(200),
                content_type: Some("text/html".to_owned()),
                body_size: Some(128),
                final_url: Some(claim.canonical_url.clone()),
            },
            now,
        )
        .await
        .expect("complete seed");
    assert!(committed);
}

fn list_temp_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".tmp-"))
            {
                found.push(path);
            }
        }
    }
    found
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

#[tokio::test]
async fn opening_new_database_applies_pragmas_strict_schema_and_is_idempotent() {
    let temp = TempDir::new("store-open");
    let run_dir = temp.run_dir();
    let store = Store::open_in_run_dir(&run_dir).expect("open new store");
    store
        .initialize_run(new_run(
            &spec_for("https://example.com/"),
            "2026-12-16T00:00:00.000Z",
        ))
        .await
        .expect("initialize run");

    store
        .write(|connection| {
            let journal_mode: String = connection
                .query_row("PRAGMA journal_mode", [], |row| row.get(0))
                .map_err(db_err)?;
            assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
            let synchronous: i64 = connection
                .query_row("PRAGMA synchronous", [], |row| row.get(0))
                .map_err(db_err)?;
            assert_eq!(synchronous, 1, "synchronous=NORMAL");
            let foreign_keys: i64 = connection
                .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
                .map_err(db_err)?;
            assert_eq!(foreign_keys, 1);
            let busy_timeout: i64 = connection
                .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
                .map_err(db_err)?;
            assert_eq!(busy_timeout, 5000);
            let user_version: i64 = connection
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .map_err(db_err)?;
            assert_eq!(
                user_version,
                multicrawler_crawler::store::schema::SCHEMA_VERSION
            );
            assert_eq!(user_version, 6);

            let mut statement = connection.prepare("PRAGMA table_list").map_err(db_err)?;
            let tables = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(1)?, row.get::<_, i64>(5)?))
                })
                .map_err(db_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db_err)?;
            for expected in [
                "run",
                "urls",
                "attempts",
                "artifacts",
                "links",
                "run_events",
                "run_logs",
                "excluded_hosts",
                "robots_cache",
                "origin_verification",
                "session_state",
            ] {
                let found = tables
                    .iter()
                    .find(|(name, _)| name == expected)
                    .unwrap_or_else(|| panic!("missing table {expected}"));
                assert_eq!(found.1, 1, "{expected} must be STRICT");
            }

            let foreign_key_error = connection
                .execute(
                    "INSERT INTO attempts (url_key, attempt_no, started_at, finished_at, outcome)
                     VALUES ('missing-url', 1, 'a', 'b', 'response')",
                    [],
                )
                .expect_err("foreign keys enforced");
            assert!(
                foreign_key_error
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("foreign key")
            );
            Ok(())
        })
        .await
        .expect("pragma checks");

    store
        .append_log(LogLevel::Info, "persisted marker")
        .await
        .expect("append log");
    drop(store);

    let reopened = Store::open_in_run_dir(&run_dir).expect("reopen store");
    let run = reopened.load_run().expect("load run");
    assert_eq!(run.run_id, "01900000-0000-7000-8000-000000000101");
    assert_eq!(run.state, RunState::Queued);
    let config: RunConfigSnapshot = reopened.config().expect("config");
    assert_eq!(config.registrable_domain, "example.com");
    assert_eq!(config.scope, Scope::RegistrableDomain);
    let user_version: i64 = reopened
        .read(|connection| {
            connection
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .map_err(db_err)
        })
        .expect("user_version");
    assert_eq!(user_version, 6);
    let logs = reopened.list_logs(None, 10).expect("logs");
    assert_eq!(logs.items.len(), 1);
    assert_eq!(logs.items[0].message, "persisted marker");
    let url_count: i64 = reopened
        .read(|connection| {
            connection
                .query_row("SELECT COUNT(*) FROM urls", [], |row| row.get(0))
                .map_err(db_err)
        })
        .expect("url count");
    assert_eq!(url_count, 1, "reopen must not re-run migration");
}

#[tokio::test]
async fn upgrading_a_v1_database_adds_stage2_schema_and_preserves_rows() {
    let temp = TempDir::new("store-upgrade");
    let run_dir = temp.run_dir();
    {
        let store = initialized_store(&run_dir, "https://example.com/").await;
        complete_seed(&store, "2026-12-16T00:00:02.000Z").await;
        store
            .insert_link(LinkRow {
                source_url: "https://example.com/".to_owned(),
                target_url: "https://example.com/about".to_owned(),
                anchor_text: "About".to_owned(),
                kind: LinkKind::Link,
                source_host: "example.com".to_owned(),
                target_host: "example.com".to_owned(),
                source_depth: 0,
                exclusion_reason: None,
            })
            .await
            .expect("insert link");
        store
            .append_log(LogLevel::Info, "pre-upgrade log")
            .await
            .expect("log");
    }

    // Reconstruct a representative v1-shaped database from the current file.
    {
        let connection = rusqlite::Connection::open(run_dir.join("run.db")).expect("open v1");
        connection
            .execute_batch(
                "DROP TABLE matches;
                 DROP TABLE scan_results;
                 DROP TABLE mirror_paths;
                 DROP TABLE excluded_hosts;
                 DROP TABLE robots_cache;
                 DROP TABLE origin_verification;
                 DROP TABLE session_state;
                 ALTER TABLE artifacts DROP COLUMN content_type;
                 ALTER TABLE urls DROP COLUMN raw_skipped;
                 ALTER TABLE urls DROP COLUMN css_depth;
                 ALTER TABLE urls DROP COLUMN excluded_at;
                 ALTER TABLE urls DROP COLUMN redirect_hops;
                 PRAGMA user_version = 1;",
            )
            .expect("downgrade to v1 shape");
    }

    let upgraded = Store::open_in_run_dir(&run_dir).expect("upgrade store");
    let version: i64 = upgraded
        .read(|connection| {
            connection
                .pragma_query_value(None, "user_version", |row| row.get(0))
                .map_err(db_err)
        })
        .expect("user_version");
    assert_eq!(version, 6);
    let run = upgraded.load_run().expect("run preserved");
    assert_eq!(run.run_id, "01900000-0000-7000-8000-000000000101");
    let logs = upgraded.list_logs(None, 10).expect("logs preserved");
    assert_eq!(logs.items.len(), 1);
    assert_eq!(logs.items[0].message, "pre-upgrade log");
    let links = upgraded.links_all().expect("links preserved");
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].anchor_text, "About");
    upgraded
        .write(|connection| {
            let excluded_at: Option<String> = connection
                .query_row("SELECT excluded_at FROM urls LIMIT 1", [], |row| row.get(0))
                .map_err(db_err)?;
            assert_eq!(excluded_at, None);
            let excluded_hosts: i64 = connection
                .query_row("SELECT COUNT(*) FROM excluded_hosts", [], |row| row.get(0))
                .map_err(db_err)?;
            assert_eq!(excluded_hosts, 0);
            let robots: i64 = connection
                .query_row("SELECT COUNT(*) FROM robots_cache", [], |row| row.get(0))
                .map_err(db_err)?;
            assert_eq!(robots, 0);
            let redirect_hops: i64 = connection
                .query_row("SELECT redirect_hops FROM urls LIMIT 1", [], |row| {
                    row.get(0)
                })
                .map_err(db_err)?;
            assert_eq!(redirect_hops, 0);
            Ok(())
        })
        .await
        .expect("stage2 schema present");
}

#[tokio::test]
async fn upgrading_v2_and_v3_databases_applies_v4_migration_preserving_rows_and_defaults() {
    for target_version in [2_i64, 3_i64] {
        let temp = TempDir::new(&format!("store-upgrade-v{target_version}"));
        let run_dir = temp.run_dir();
        {
            let store = initialized_store(&run_dir, "https://example.com/").await;
            complete_seed(&store, "2026-12-16T00:00:02.000Z").await;
            store
                .insert_link(LinkRow {
                    source_url: "https://example.com/".to_owned(),
                    target_url: "https://example.com/about".to_owned(),
                    anchor_text: "About".to_owned(),
                    kind: LinkKind::Link,
                    source_host: "example.com".to_owned(),
                    target_host: "example.com".to_owned(),
                    source_depth: 0,
                    exclusion_reason: None,
                })
                .await
                .expect("insert link");
            let log_message = format!("pre-v{target_version} log");
            store
                .append_log(LogLevel::Info, &log_message)
                .await
                .expect("log");
            let root_key =
                multicrawler_crawler::store::queries::url_key_for("https://example.com/");
            store
                .write(move |connection| {
                    connection
                        .execute(
                            "INSERT INTO artifacts (
                                artifact_id, url_key, kind, relative_path, temp_path, sha256,
                                size_bytes, state, host, excluded, created_at, committed_at,
                                content_type
                             ) VALUES ('pre-v4-artifact', ?1, 'raw', 'saved/pre-v4',
                                       NULL, 'abc123', 4, 'committed', 'example.com', 0,
                                       't0', 't0', 'text/html; charset=windows-1252')",
                            params![root_key],
                        )
                        .map_err(db_err)?;
                    Ok(())
                })
                .await
                .expect("insert artifact");
        }
        {
            let connection = rusqlite::Connection::open(run_dir.join("run.db")).expect("open");
            let mut downgrade = String::from(
                "DROP TABLE matches;
                 DROP TABLE scan_results;
                 DROP TABLE mirror_paths;
                 DROP TABLE origin_verification;
                 DROP TABLE session_state;
                 ALTER TABLE artifacts DROP COLUMN content_type;
                 ALTER TABLE urls DROP COLUMN raw_skipped;
                 ALTER TABLE urls DROP COLUMN css_depth;",
            );
            if target_version == 2 {
                downgrade.push_str("ALTER TABLE urls DROP COLUMN redirect_hops;");
            }
            downgrade.push_str(&format!("PRAGMA user_version = {target_version};"));
            connection
                .execute_batch(&downgrade)
                .expect("downgrade to target version");
        }
        let upgraded = Store::open_in_run_dir(&run_dir).expect("upgrade store");
        let version: i64 = upgraded
            .read(|connection| {
                connection
                    .pragma_query_value(None, "user_version", |row| row.get(0))
                    .map_err(db_err)
            })
            .expect("user_version");
        assert_eq!(version, 6, "target version {target_version}");
        let run = upgraded.load_run().expect("run preserved");
        assert_eq!(run.run_id, "01900000-0000-7000-8000-000000000101");
        let logs = upgraded.list_logs(None, 10).expect("logs preserved");
        assert!(
            logs.items
                .iter()
                .any(|entry| entry.message == format!("pre-v{target_version} log"))
        );
        assert_eq!(upgraded.links_all().expect("links preserved").len(), 1);
        upgraded
            .write(|connection| {
                let tables = {
                    let mut statement = connection.prepare("PRAGMA table_list").map_err(db_err)?;
                    let rows = statement
                        .query_map([], |row| row.get::<_, String>(1))
                        .map_err(db_err)?;
                    rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
                };
                for expected in ["matches", "scan_results", "mirror_paths"] {
                    assert!(tables.iter().any(|name| name == expected));
                }
                let artifact: (String, i64, Option<String>) = connection
                    .query_row(
                        "SELECT state, size_bytes, content_type FROM artifacts
                         WHERE artifact_id = 'pre-v4-artifact'",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .map_err(db_err)?;
                assert_eq!(artifact, ("committed".to_owned(), 4, None));
                let (raw_skipped, css_depth, redirect_hops): (i64, i64, i64) = connection
                    .query_row(
                        "SELECT raw_skipped, css_depth, redirect_hops FROM urls LIMIT 1",
                        [],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .map_err(db_err)?;
                assert_eq!((raw_skipped, css_depth, redirect_hops), (0, 0, 0));
                Ok(())
            })
            .await
            .expect("v4 schema defaults and preserved rows");
    }
}

#[tokio::test]
async fn final_page_upsert_promotes_existing_asset_row_and_clears_skip_metadata() {
    let temp = TempDir::new("store-final-page-upsert");
    let run_dir = temp.run_dir();
    let store = initialized_store(&run_dir, "https://example.com/").await;
    let claim = store
        .claim_next_url(
            "root-lease",
            "2026-12-16T00:00:01.000Z",
            "2026-12-16T00:05:01.000Z",
        )
        .await
        .expect("claim root")
        .expect("root queued");
    let final_host = "blog.example.com";
    let final_url = "https://blog.example.com/landing";
    let final_key = multicrawler_crawler::store::queries::url_key_for(final_url);
    let insert_key = final_key.clone();
    store
        .write(move |connection| {
            connection
                .execute(
                    "INSERT INTO urls (
                        url_key, original_url, canonical_url, host, kind, depth, state,
                        skip_reason, excluded_at, created_at, updated_at, completed_at
                     ) VALUES (?1, ?2, ?2, ?3, 'asset', 9, 'skipped',
                               'url_exclude_pattern', '2026-12-16T00:00:01.000Z',
                               '2026-12-16T00:00:01.000Z', '2026-12-16T00:00:01.000Z',
                               '2026-12-16T00:00:01.000Z')",
                    params![insert_key, final_url, final_host],
                )
                .map_err(db_err)?;
            Ok(())
        })
        .await
        .expect("insert asset row");
    let result = store
        .commit_page_result(PageCommitData {
            url_key: claim.url_key.clone(),
            lease_token: claim.lease_token.clone(),
            host: claim.host.clone(),
            completion: UrlCompletion {
                http_status: Some(200),
                content_type: Some("text/html; charset=utf-8".to_owned()),
                body_size: Some(42),
                final_url: Some(final_url.to_owned()),
            },
            links: Vec::new(),
            discovered: Vec::new(),
            max_pages: 0,
            matches: Vec::new(),
            scan: None,
            raw_skipped: false,
            completed_artifacts: Vec::new(),
            final_page: Some(FinalPageAccount {
                url_key: final_key.clone(),
                url: final_url.to_owned(),
                host: final_host.to_owned(),
                depth: 1,
            }),
            now: "2026-12-16T00:00:02.000Z".to_owned(),
        })
        .await
        .expect("commit page result");
    assert_eq!(result.outcome, CommitOutcome::Committed);
    let query_key = final_key.clone();
    let row = store
        .read(move |connection| {
            connection
                .query_row(
                    "SELECT kind, state, skip_reason, excluded_at, host, depth, http_status
                     FROM urls WHERE url_key = ?1",
                    params![query_key],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, Option<String>>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, i64>(5)?,
                            row.get::<_, Option<i64>>(6)?,
                        ))
                    },
                )
                .map_err(db_err)
        })
        .expect("query final page row");
    assert_eq!(
        row,
        (
            "page".to_owned(),
            "done".to_owned(),
            None,
            None,
            final_host.to_owned(),
            1,
            Some(200),
        )
    );
}

#[tokio::test]
async fn stale_lease_completion_is_rejected_and_row_state_stays_unchanged() {
    let temp = TempDir::new("store-lease");
    let run_dir = temp.run_dir();
    let store = initialized_store(&run_dir, "https://example.com/").await;

    let t0 = "2026-12-16T00:00:01.000Z";
    let old_expiry = "2026-12-16T00:00:11.000Z";
    let old_claim = store
        .claim_next_url("old-token", t0, old_expiry)
        .await
        .expect("claim old")
        .expect("seed queued");
    assert_eq!(old_claim.lease_token, "old-token");
    assert!(
        store
            .claim_next_url("other-token", t0, old_expiry)
            .await
            .expect("second claim")
            .is_none(),
        "active lease is not claimable twice"
    );

    let t1 = "2026-12-16T00:00:12.000Z";
    let new_expiry = "2026-12-16T00:00:22.000Z";
    let new_claim = store
        .claim_next_url("new-token", t1, new_expiry)
        .await
        .expect("reclaim expired lease")
        .expect("expired lease reclaimable");
    assert_eq!(new_claim.url_key, old_claim.url_key);
    assert_eq!(new_claim.lease_token, "new-token");

    let completion = UrlCompletion {
        http_status: Some(200),
        content_type: Some("text/html".to_owned()),
        body_size: Some(42),
        final_url: Some("https://example.com/".to_owned()),
    };
    let stale = store
        .complete_url_claim(&old_claim.url_key, "old-token", completion.clone(), t1)
        .await
        .expect("stale completion attempt");
    assert!(!stale, "stale lease token must be rejected");

    let row = store
        .read(|connection| {
            connection
                .query_row(
                    "SELECT state, lease_token, http_status FROM urls WHERE url_key = ?1",
                    params![old_claim.url_key],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<i64>>(2)?,
                        ))
                    },
                )
                .map_err(db_err)
        })
        .expect("row after stale commit");
    assert_eq!(row.0, "in_flight");
    assert_eq!(row.1.as_deref(), Some("new-token"));
    assert_eq!(row.2, None);

    assert!(
        !store
            .fail_url_claim(&old_claim.url_key, "old-token", "late failure", None, t1)
            .await
            .expect("stale fail")
    );
    assert!(
        store
            .complete_url_claim(&new_claim.url_key, "new-token", completion.clone(), t1)
            .await
            .expect("new lease completion")
    );
    let row = store
        .read(|connection| {
            connection
                .query_row(
                    "SELECT state, lease_token, http_status, completed_at FROM urls WHERE url_key = ?1",
                    params![new_claim.url_key],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<i64>>(2)?,
                            row.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .map_err(db_err)
        })
        .expect("row after completion");
    assert_eq!(row.0, "done");
    assert_eq!(row.1, None);
    assert_eq!(row.2, Some(200));
    assert_eq!(row.3.as_deref(), Some(t1));
    assert!(
        !store
            .complete_url_claim(&new_claim.url_key, "new-token", completion, t1)
            .await
            .expect("late duplicate completion")
    );
}

#[tokio::test]
async fn record_attempt_is_fenced_on_lease_and_in_flight_state() {
    let temp = TempDir::new("store-attempt-fence");
    let run_dir = temp.run_dir();
    let store = initialized_store(&run_dir, "https://example.com/").await;
    let claim = store
        .claim_next_url(
            "lease-a",
            "2026-12-16T00:00:01.000Z",
            "2026-12-16T00:00:11.000Z",
        )
        .await
        .expect("claim")
        .expect("seed queued");

    let stale = store
        .record_attempt(AttemptRecord {
            url_key: claim.url_key.clone(),
            lease_token: "wrong-lease".to_owned(),
            started_at: "2026-12-16T00:00:01.500Z".to_owned(),
            finished_at: "2026-12-16T00:00:02.000Z".to_owned(),
            outcome: "response".to_owned(),
            http_status: Some(200),
            error: None,
            retry_after_ms: None,
            next_attempt_at: None,
        })
        .await
        .expect("stale attempt");
    assert_eq!(stale, None, "stale lease token must not record an attempt");

    let counts = store
        .read(|connection| {
            connection
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM attempts),
                            attempt_count, next_attempt_at
                     FROM urls WHERE url_key = ?1",
                    [&claim.url_key],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    },
                )
                .map_err(db_err)
        })
        .expect("attempt counts after stale write");
    assert_eq!(counts, (0, 0, None));

    let next_at = "2026-12-16T00:00:05.000Z";
    let recorded = store
        .record_attempt(AttemptRecord {
            url_key: claim.url_key.clone(),
            lease_token: claim.lease_token.clone(),
            started_at: "2026-12-16T00:00:01.500Z".to_owned(),
            finished_at: "2026-12-16T00:00:02.000Z".to_owned(),
            outcome: "retry".to_owned(),
            http_status: Some(503),
            error: Some("server error".to_owned()),
            retry_after_ms: Some(3_000),
            next_attempt_at: Some(next_at.to_owned()),
        })
        .await
        .expect("fenced attempt")
        .expect("matching in-flight lease records attempt");
    assert_eq!(recorded, 1);

    let after_valid = store
        .read(|connection| {
            connection
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM attempts),
                            attempt_count, next_attempt_at
                     FROM urls WHERE url_key = ?1",
                    [&claim.url_key],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    },
                )
                .map_err(db_err)
        })
        .expect("attempt counts after valid write");
    assert_eq!(after_valid, (1, 1, Some(next_at.to_owned())));

    let completed = store
        .complete_url_claim(
            &claim.url_key,
            &claim.lease_token,
            UrlCompletion {
                http_status: Some(200),
                content_type: Some("text/html".to_owned()),
                body_size: Some(10),
                final_url: Some(claim.canonical_url.clone()),
            },
            "2026-12-16T00:00:03.000Z",
        )
        .await
        .expect("complete claimed url");
    assert!(completed);

    let late = store
        .record_attempt(AttemptRecord {
            url_key: claim.url_key.clone(),
            lease_token: claim.lease_token.clone(),
            started_at: "2026-12-16T00:00:02.500Z".to_owned(),
            finished_at: "2026-12-16T00:00:04.000Z".to_owned(),
            outcome: "late".to_owned(),
            http_status: Some(200),
            error: None,
            retry_after_ms: None,
            next_attempt_at: None,
        })
        .await
        .expect("late attempt");
    assert_eq!(late, None, "non-in_flight rows must not be updated");

    let after_late = store
        .read(|connection| {
            connection
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM attempts), attempt_count
                     FROM urls WHERE url_key = ?1",
                    [&claim.url_key],
                    |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                )
                .map_err(db_err)
        })
        .expect("attempt counts after late write");
    assert_eq!(after_late, (1, 1));
}

#[tokio::test]
async fn link_pagination_handles_more_than_one_thousand_rows_at_max_and_smaller_limits() {
    let temp = TempDir::new("store-link-pagination");
    let run_dir = temp.run_dir();
    let store = initialized_store(&run_dir, "https://example.com/").await;
    let total = 1205_usize;
    for index in 0..total {
        store
            .insert_link(LinkRow {
                source_url: "https://example.com/".to_owned(),
                target_url: format!("https://example.com/page/{index:04}"),
                anchor_text: format!("Link {index}"),
                kind: LinkKind::Link,
                source_host: "example.com".to_owned(),
                target_host: "example.com".to_owned(),
                source_depth: 0,
                exclusion_reason: None,
            })
            .await
            .expect("insert link");
    }
    let expected_targets: Vec<String> = (0..total)
        .map(|index| format!("https://example.com/page/{index:04}"))
        .collect();
    let targets = |page: &LinkPage| -> Vec<String> {
        page.items
            .iter()
            .map(|row| row.target_url.clone())
            .collect()
    };

    let first = store
        .query_links(LinkQuery {
            classification: LinkClassification::Internal,
            search: None,
            cursor: None,
            limit: 1000,
        })
        .expect("first max-limit page");
    assert_eq!(first.items.len(), 1000);
    assert!(
        first.next_cursor.is_some(),
        "a full 1000-row page with remaining rows must expose a next cursor"
    );
    assert_eq!(targets(&first), expected_targets[..1000]);
    let first_unique: HashSet<&str> = first
        .items
        .iter()
        .map(|row| row.target_url.as_str())
        .collect();
    assert_eq!(first_unique.len(), 1000);

    let second = store
        .query_links(LinkQuery {
            classification: LinkClassification::Internal,
            search: None,
            cursor: first.next_cursor.clone(),
            limit: 1000,
        })
        .expect("second max-limit page");
    assert_eq!(second.items.len(), total - 1000);
    assert!(second.next_cursor.is_none());
    assert_eq!(targets(&second), expected_targets[1000..]);

    let mut combined = targets(&first);
    combined.extend(targets(&second));
    assert_eq!(combined, expected_targets);
    let combined_unique: HashSet<&str> = combined.iter().map(String::as_str).collect();
    assert_eq!(
        combined_unique.len(),
        total,
        "no duplicate link rows across pages"
    );

    let mut cursor = None;
    let mut paged = Vec::new();
    let mut pages = 0_usize;
    loop {
        let page = store
            .query_links(LinkQuery {
                classification: LinkClassification::Internal,
                search: None,
                cursor: cursor.clone(),
                limit: 123,
            })
            .expect("smaller-limit page");
        assert!(page.items.len() <= 123);
        pages += 1;
        paged.extend(targets(&page));
        match page.next_cursor {
            Some(next) => {
                assert_ne!(Some(next.clone()), cursor, "cursor must advance");
                cursor = Some(next);
            }
            None => break,
        }
    }
    assert_eq!(pages, total.div_ceil(123));
    assert_eq!(paged, expected_targets);

    let after_end = store
        .query_links(LinkQuery {
            classification: LinkClassification::Internal,
            search: None,
            cursor: Some("999999999".to_owned()),
            limit: 1000,
        })
        .expect("cursor beyond last row");
    assert!(after_end.items.is_empty());
    assert!(after_end.next_cursor.is_none());
}

#[tokio::test]
async fn link_edges_fill_empty_anchor_and_keep_first_non_empty() {
    let temp = TempDir::new("store-anchor-fill");
    let run_dir = temp.run_dir();
    let store = initialized_store(&run_dir, "https://example.com/").await;
    let link = |target: &str, anchor: &str| LinkRow {
        source_url: "https://example.com/".to_owned(),
        target_url: target.to_owned(),
        anchor_text: anchor.to_owned(),
        kind: LinkKind::Link,
        source_host: "example.com".to_owned(),
        target_host: "example.com".to_owned(),
        source_depth: 0,
        exclusion_reason: None,
    };
    store
        .insert_link(link("https://example.com/fill", ""))
        .await
        .expect("empty anchor first");
    store
        .insert_link(link("https://example.com/fill", "First"))
        .await
        .expect("later non-empty anchor");
    store
        .insert_link(link("https://example.com/fill", "Second"))
        .await
        .expect("later anchor must not replace first");
    store
        .insert_link(link("https://example.com/keep", "Kept"))
        .await
        .expect("non-empty first");
    store
        .insert_link(link("https://example.com/keep", ""))
        .await
        .expect("empty later");
    store
        .insert_link(link("https://example.com/keep", "Later"))
        .await
        .expect("later non-empty must not replace first");

    let links = store.links_all().expect("links");
    assert_eq!(links.len(), 2, "one row per source/target pair");
    let fill = links
        .iter()
        .find(|row| row.target_url.ends_with("/fill"))
        .expect("fill row");
    assert_eq!(fill.anchor_text, "First");
    let keep = links
        .iter()
        .find(|row| row.target_url.ends_with("/keep"))
        .expect("keep row");
    assert_eq!(keep.anchor_text, "Kept");
}

#[tokio::test]
async fn export_writes_contract_files_hashes_and_advances_generation() {
    let temp = TempDir::new("store-export");
    let run_dir = temp.run_dir();
    let store = initialized_store(&run_dir, "https://example.com/").await;
    complete_seed(&store, "2026-12-16T00:00:02.000Z").await;
    store
        .insert_link(LinkRow {
            source_url: "https://example.com/".to_owned(),
            target_url: "https://example.com/about".to_owned(),
            anchor_text: "About".to_owned(),
            kind: LinkKind::Link,
            source_host: "example.com".to_owned(),
            target_host: "example.com".to_owned(),
            source_depth: 0,
            exclusion_reason: None,
        })
        .await
        .expect("internal link");
    store
        .insert_link(LinkRow {
            source_url: "https://example.com/".to_owned(),
            target_url: "https://outside.test/landing".to_owned(),
            anchor_text: "External".to_owned(),
            kind: LinkKind::Link,
            source_host: "example.com".to_owned(),
            target_host: "outside.test".to_owned(),
            source_depth: 0,
            exclusion_reason: None,
        })
        .await
        .expect("external link");
    store
        .insert_link(LinkRow {
            source_url: "https://example.com/".to_owned(),
            target_url: "https://blog.example.com/".to_owned(),
            anchor_text: "Blog".to_owned(),
            kind: LinkKind::Link,
            source_host: "example.com".to_owned(),
            target_host: "blog.example.com".to_owned(),
            source_depth: 0,
            exclusion_reason: Some(ExclusionReason::TargetHostExcluded),
        })
        .await
        .expect("excluded link");
    store
        .append_log(LogLevel::Info, "export log line")
        .await
        .expect("append log");
    store
        .set_state(RunState::Completed, None, None, "2026-12-16T00:00:03.000Z")
        .await
        .expect("terminal state");

    let manifest = store.export_snapshot().await.expect("first export");
    assert_eq!(manifest.schema_version, 1);
    assert_eq!(manifest.export_generation, 1);
    assert_eq!(manifest.state, RunState::Completed);
    assert_eq!(manifest.run_id, "01900000-0000-7000-8000-000000000101");
    assert_eq!(
        manifest.site_id.as_deref(),
        Some("01900000-0000-7000-8000-000000000102")
    );
    assert_eq!(
        manifest.batch_id.as_deref(),
        Some("01900000-0000-7000-8000-000000000103")
    );
    assert_eq!(manifest.config_snapshot.registrable_domain, "example.com");
    assert_eq!(manifest.config_snapshot.scope, Scope::RegistrableDomain);
    assert!(!manifest.config_snapshot.psl_snapshot_date.is_empty());
    assert_eq!(manifest.config_snapshot.snapshot_hash.len(), 64);
    assert_eq!(manifest.counts.done, 1);
    assert_eq!(manifest.counts.links_internal, 1);
    assert_eq!(manifest.counts.links_external, 1);
    assert_eq!(manifest.counts.links_excluded, 1);

    for relative in [
        "links/internal.csv",
        "links/external.csv",
        "links/excluded.csv",
        "flags/matches.jsonl",
        "logs/run.log",
        "run.json",
    ] {
        assert!(
            run_dir.join(relative).is_file(),
            "missing exported file {relative}"
        );
    }
    assert!(list_temp_files(&run_dir).is_empty());

    let manifest_bytes = fs::read(run_dir.join("run.json")).expect("read manifest");
    let manifest_json: serde_json::Value =
        serde_json::from_slice(&manifest_bytes).expect("parse run.json");
    assert_eq!(manifest_json["export_generation"], 1);
    assert_eq!(manifest_json["state"], "completed");
    assert_eq!(
        manifest_json["config_snapshot"]["registrable_domain"],
        "example.com"
    );
    assert_eq!(
        manifest_json["config_snapshot"]["scope"],
        "registrable_domain"
    );
    assert!(
        !manifest_json["config_snapshot"]["psl_snapshot_date"]
            .as_str()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        manifest_json["config_snapshot"]["snapshot_hash"]
            .as_str()
            .unwrap()
            .len(),
        64
    );

    assert_eq!(manifest.outputs.len(), 5);
    for output in &manifest.outputs {
        let bytes = fs::read(run_dir.join(&output.path)).expect("read output");
        assert_eq!(output.size_bytes, bytes.len() as u64, "{}", output.path);
        assert_eq!(output.sha256, sha256_hex(&bytes), "{}", output.path);
        let recorded = manifest_json["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["path"] == output.path)
            .expect("manifest output entry");
        assert_eq!(recorded["sha256"], output.sha256);
        assert_eq!(recorded["size_bytes"], output.size_bytes);
    }

    let internal_bytes = fs::read(run_dir.join("links/internal.csv")).expect("internal csv");
    assert_eq!(&internal_bytes[..3], &[0xEF, 0xBB, 0xBF]);
    assert!(internal_bytes.windows(2).any(|window| window == b"\r\n"));
    let mut internal_reader = csv::ReaderBuilder::new().from_reader(&internal_bytes[3..]);
    assert_eq!(
        internal_reader
            .headers()
            .expect("headers")
            .iter()
            .collect::<Vec<_>>()
            .join(","),
        LINK_CSV_HEADER
    );
    let internal_rows: Vec<csv::StringRecord> = internal_reader
        .records()
        .collect::<Result<Vec<_>, _>>()
        .expect("parse internal rows");
    assert_eq!(internal_rows.len(), 1);
    assert_eq!(internal_rows[0].get(0), Some("https://example.com/"));
    assert_eq!(internal_rows[0].get(1), Some("https://example.com/about"));

    let external_bytes = fs::read(run_dir.join("links/external.csv")).expect("external");
    let mut external_reader = csv::ReaderBuilder::new().from_reader(&external_bytes[3..]);
    assert_eq!(external_reader.headers().expect("headers").len(), 7);
    let external_rows: Vec<_> = external_reader
        .records()
        .collect::<Result<Vec<_>, _>>()
        .expect("parse external");
    assert_eq!(external_rows.len(), 1);
    assert_eq!(external_rows[0].get(3), Some("link"));

    let excluded_bytes = fs::read(run_dir.join("links/excluded.csv")).expect("excluded");
    let mut excluded_reader = csv::ReaderBuilder::new().from_reader(&excluded_bytes[3..]);
    assert_eq!(
        excluded_reader
            .headers()
            .expect("headers")
            .iter()
            .collect::<Vec<_>>()
            .join(","),
        EXCLUDED_LINK_CSV_HEADER
    );
    let excluded_rows: Vec<_> = excluded_reader
        .records()
        .collect::<Result<Vec<_>, _>>()
        .expect("parse excluded");
    assert_eq!(excluded_rows.len(), 1);
    assert_eq!(excluded_rows[0].get(7), Some("target_host_excluded"));

    let matches = fs::read(run_dir.join("flags/matches.jsonl")).expect("matches");
    assert!(matches.is_empty());
    let log = fs::read_to_string(run_dir.join("logs/run.log")).expect("run log");
    assert!(log.contains("export log line"));
    assert!(!log.starts_with('\u{feff}'));

    let second = store.export_snapshot().await.expect("second export");
    assert_eq!(second.export_generation, 2);
    let manifest_json: RunManifest =
        serde_json::from_slice(&fs::read(run_dir.join("run.json")).expect("read run.json"))
            .expect("parse run.json as manifest");
    assert_eq!(manifest_json.export_generation, 2);
    let run = store.load_run().expect("load run");
    assert_eq!(run.export_generation, 2);
}

#[tokio::test]
async fn formula_prefixes_are_neutralized_in_csv_while_sqlite_stays_raw() {
    let temp = TempDir::new("store-formula");
    let run_dir = temp.run_dir();
    let store = initialized_store(&run_dir, "https://example.com/").await;
    complete_seed(&store, "2026-12-16T00:00:02.000Z").await;
    let raw_anchors = [
        "=SUM(A1:A2)",
        "+cmd|' /C calc'!A0",
        "-2+3",
        "@SUM(1,2)",
        "=HYPERLINK(\"http://example.test\",\"click, me\")",
        "  =SUM(A1:A2)",
        "\n+cmd",
        "\t-1+1",
        "\r@SUM(1,2)",
        "\u{000b}=1+1",
    ];
    for (index, anchor) in raw_anchors.iter().enumerate() {
        store
            .insert_link(LinkRow {
                source_url: "https://example.com/".to_owned(),
                target_url: format!("https://outside.test/{index}"),
                anchor_text: (*anchor).to_owned(),
                kind: LinkKind::Link,
                source_host: "example.com".to_owned(),
                target_host: "outside.test".to_owned(),
                source_depth: 0,
                exclusion_reason: None,
            })
            .await
            .expect("insert link");
    }
    store
        .set_state(RunState::Completed, None, None, "2026-12-16T00:00:03.000Z")
        .await
        .expect("state");
    store.export_snapshot().await.expect("export");

    let bytes = fs::read(run_dir.join("links/external.csv")).expect("external csv");
    assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
    let mut reader = csv::ReaderBuilder::new().from_reader(&bytes[3..]);
    let records: Vec<csv::StringRecord> = reader
        .records()
        .collect::<Result<Vec<_>, _>>()
        .expect("parse csv");
    assert_eq!(records.len(), raw_anchors.len());
    for (record, raw) in records.iter().zip(raw_anchors.iter()) {
        let expected = format!("'{raw}");
        assert_eq!(record.get(2), Some(expected.as_str()));
    }
    let parsed = csv::ReaderBuilder::new()
        .from_reader(&bytes[3..])
        .records()
        .collect::<Result<Vec<_>, _>>()
        .expect("parse quoted csv");
    assert_eq!(
        parsed[4].get(2),
        Some("'=HYPERLINK(\"http://example.test\",\"click, me\")")
    );

    let stored_anchors: Vec<String> = store
        .read(|connection| {
            let mut statement = connection
                .prepare("SELECT anchor_text FROM links ORDER BY id ASC")
                .map_err(db_err)?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(db_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
        })
        .expect("raw anchors");
    assert_eq!(stored_anchors, raw_anchors);
}

#[tokio::test]
async fn failed_export_is_a_storage_error_without_temp_or_truncated_files() {
    let temp = TempDir::new("store-export-fail");
    let run_dir = temp.run_dir();
    let store = initialized_store(&run_dir, "https://example.com/").await;
    complete_seed(&store, "2026-12-16T00:00:02.000Z").await;
    store
        .set_state(RunState::Completed, None, None, "2026-12-16T00:00:03.000Z")
        .await
        .expect("state");

    let internal_path = run_dir.join("links").join("internal.csv");
    fs::create_dir_all(&internal_path).expect("sabotage internal.csv as directory");
    let error = store
        .export_snapshot()
        .await
        .expect_err("rename onto directory fails");
    assert!(matches!(error, CrawlError::Storage { .. }), "{error:?}");
    assert!(list_temp_files(&run_dir).is_empty());
    assert!(!run_dir.join("run.json").exists());
    assert!(!run_dir.join("links").join("external.csv").exists());
    fs::remove_dir_all(&internal_path).expect("remove sabotage dir");

    let first = store.export_snapshot().await.expect("export after fix");
    assert_eq!(first.export_generation, 1);

    // Fail later in the export sequence after the CSV writes succeeded.
    let matches_path = run_dir.join("flags").join("matches.jsonl");
    fs::remove_file(&matches_path).expect("remove matches");
    fs::create_dir_all(&matches_path).expect("sabotage matches as dir");
    let error = store
        .export_snapshot()
        .await
        .expect_err("late rename failure");
    assert!(matches!(error, CrawlError::Storage { .. }), "{error:?}");
    assert!(list_temp_files(&run_dir).is_empty());
    for path in [
        "links/internal.csv",
        "links/external.csv",
        "links/excluded.csv",
    ] {
        let bytes = fs::read(run_dir.join(path)).expect("csv still present");
        assert!(!bytes.is_empty());
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        let parsed = csv::ReaderBuilder::new()
            .from_reader(&bytes[3..])
            .headers()
            .expect("valid csv header")
            .clone();
        assert_eq!(parsed.len(), if path.contains("excluded") { 8 } else { 7 });
    }
    let manifest = fs::read(run_dir.join("run.json")).expect("previous run.json remains");
    let manifest: RunManifest = serde_json::from_slice(&manifest).expect("valid manifest");
    assert_eq!(manifest.export_generation, 1);
    fs::remove_dir_all(&matches_path).expect("remove matches sabotage");
    let recovered = store.export_snapshot().await.expect("recovered export");
    assert_eq!(recovered.export_generation, 2);
}

#[tokio::test]
#[allow(clippy::permissions_set_readonly_false)]
async fn opening_missing_or_readonly_paths_returns_storage_errors() {
    let temp = TempDir::new("store-open-fail");
    let missing_parent = temp.path().join("missing").join("run.db");
    let error = Store::open(&missing_parent).expect_err("missing parent");
    assert!(matches!(error, CrawlError::Storage { .. }), "{error:?}");
    assert!(!missing_parent.exists());

    let not_a_directory = temp.path().join("not-a-dir");
    fs::write(&not_a_directory, b"file").expect("write file");
    let error = Store::open(&not_a_directory.join("run.db")).expect_err("parent is a file");
    assert!(matches!(error, CrawlError::Storage { .. }), "{error:?}");

    let readonly_dir = temp.path().join("readonly");
    fs::create_dir_all(&readonly_dir).expect("create readonly dir");
    let db_path = readonly_dir.join("run.db");
    {
        let store = Store::open(&db_path).expect("create db");
        store
            .initialize_run(new_run(
                &spec_for("https://example.com/"),
                "2026-12-16T00:00:00.000Z",
            ))
            .await
            .expect("initialize");
    }
    let mut permissions = fs::metadata(&db_path).expect("metadata").permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&db_path, permissions).expect("set readonly");
    let result = Store::open(&db_path);
    let mut restore = fs::metadata(&db_path).expect("metadata").permissions();
    restore.set_readonly(false);
    let _ = fs::set_permissions(&db_path, restore);
    let error = result.expect_err("readonly db must fail to open for writing");
    assert!(matches!(error, CrawlError::Storage { .. }), "{error:?}");
}

#[tokio::test]
async fn log_entries_have_increasing_seq_cursor_pages_and_redaction() {
    let temp = TempDir::new("store-logs");
    let run_dir = temp.run_dir();
    let store = initialized_store(&run_dir, "https://example.com/").await;
    store.set_redaction_values(vec!["canary-secret-value".to_owned()]);

    let mut appended = Vec::new();
    for index in 1..=25 {
        let message = if index == 25 {
            "token canary-secret-value and Cookie: session=abc123\nSet-Cookie: sid=cookie-canary-999"
                .to_owned()
        } else {
            format!("message {index}")
        };
        let entry = store
            .append_log(LogLevel::Info, &message)
            .await
            .expect("append log");
        appended.push(entry);
    }
    for (index, entry) in appended.iter().enumerate() {
        assert_eq!(entry.seq, (index + 1) as u64);
        assert!(!entry.at.is_empty());
    }
    assert_eq!(appended[24].level, LogLevel::Info);
    assert!(!appended[24].message.contains("canary-secret-value"));
    assert!(!appended[24].message.contains("abc123"));
    assert!(!appended[24].message.contains("cookie-canary-999"));
    assert!(appended[24].message.contains("[REDACTED]"));

    let newest = store.list_logs(None, 10).expect("newest page");
    assert_eq!(
        newest
            .items
            .iter()
            .map(|entry| entry.seq)
            .collect::<Vec<_>>(),
        (16..=25).collect::<Vec<_>>()
    );
    assert_eq!(newest.next_cursor.as_deref(), Some("16"));
    assert_eq!(
        newest.items.last().map(|entry| entry.message.as_str()),
        Some("token [REDACTED] and Cookie: [REDACTED]\nSet-Cookie: [REDACTED]")
    );

    let middle = store
        .list_logs(newest.next_cursor.as_deref(), 10)
        .expect("middle page");
    assert_eq!(
        middle
            .items
            .iter()
            .map(|entry| entry.seq)
            .collect::<Vec<_>>(),
        (6..=15).collect::<Vec<_>>()
    );
    assert_eq!(middle.next_cursor.as_deref(), Some("6"));

    let oldest = store
        .list_logs(middle.next_cursor.as_deref(), 10)
        .expect("oldest page");
    assert_eq!(
        oldest
            .items
            .iter()
            .map(|entry| entry.seq)
            .collect::<Vec<_>>(),
        (1..=5).collect::<Vec<_>>()
    );
    assert_eq!(oldest.next_cursor, None);

    let all = store.list_logs(None, 0).expect("default page");
    assert_eq!(all.items.len(), 25);
    assert_eq!(all.next_cursor, None);
}
