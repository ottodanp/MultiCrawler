mod support;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use multicrawler_client_lib::db::schema::SCHEMA_VERSION;
use multicrawler_client_lib::db::{
    AppDb, AppSettings, NewRunRecord, Pattern, PatternKind, PatternSetInput, SiteInput,
};
use multicrawler_crawler::{CrawlRunSpec, JsMode, RunSnapshot, RunState};
use rusqlite::Connection;
use support::{TempDir, read_file_retrying_transient_locks, site_input};
use uuid::Uuid;

fn now_iso() -> String {
    "2026-12-17T00:00:00.000Z".to_owned()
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

fn assert_storage_error(error: &multicrawler_client_lib::error::CmdError) {
    assert_eq!(error.code, "storage_error", "unexpected error: {error:?}");
}

#[tokio::test]
async fn migrations_create_schema_are_idempotent_and_upgrade_v0_fixture() {
    let temp = TempDir::new("sites-migrate");
    let db_path = temp.join("app.db");
    {
        let db = AppDb::open(&db_path).expect("open fresh db");
        assert!(db.list_sites().await.expect("list sites").is_empty());
        assert_eq!(
            db.get_app_settings()
                .await
                .expect("settings")
                .global_concurrency,
            8
        );
    }

    let connection = Connection::open(&db_path).expect("open raw app db");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read user_version");
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 3);
    let mut tables: Vec<String> = connection
        .prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
             ORDER BY name",
        )
        .expect("prepare table query")
        .query_map([], |row| row.get(0))
        .expect("query tables")
        .map(Result::unwrap)
        .collect();
    tables.sort();
    assert_eq!(
        tables,
        vec![
            "app_settings",
            "batch_runs",
            "batches",
            "pattern_sets",
            "runs",
            "saved_sites"
        ]
    );
    let strict_table_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master
             WHERE type = 'table' AND sql LIKE '%STRICT%'",
            [],
            |row| row.get(0),
        )
        .expect("count strict tables");
    assert_eq!(strict_table_count, 6);
    let mut statement = connection
        .prepare("PRAGMA table_info(runs)")
        .expect("prepare runs table_info");
    let columns: Vec<String> = statement
        .query_map([], |row| row.get::<_, String>(1))
        .expect("query runs columns")
        .map(Result::unwrap)
        .collect();
    assert!(
        columns.contains(&"last_event_seq".to_owned()),
        "v3 runs table must include last_event_seq: {columns:?}"
    );
    drop(statement);
    drop(connection);

    {
        let db = AppDb::open(&db_path).expect("reopen migrated db");
        assert!(db.list_sites().await.expect("list sites").is_empty());
        assert_eq!(
            db.get_app_settings()
                .await
                .expect("settings")
                .global_concurrency,
            8
        );
    }

    let legacy_path = temp.join("legacy.db");
    {
        let connection = Connection::open(&legacy_path).expect("create legacy db");
        connection
            .execute_batch(
                "CREATE TABLE legacy_nodes (id INTEGER PRIMARY KEY, payload TEXT NOT NULL);
                 INSERT INTO legacy_nodes (payload) VALUES ('keep');
                 PRAGMA user_version = 0;",
            )
            .expect("seed legacy fixture");
    }
    {
        let db = AppDb::open(&legacy_path).expect("upgrade version-0 fixture");
        assert!(db.list_sites().await.expect("list sites").is_empty());
        assert_eq!(
            db.get_app_settings()
                .await
                .expect("settings")
                .global_concurrency,
            8
        );
    }
    let connection = Connection::open(&legacy_path).expect("open upgraded db");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read user_version");
    assert_eq!(version, 3);
    let kept: String = connection
        .query_row("SELECT payload FROM legacy_nodes", [], |row| row.get(0))
        .expect("legacy table preserved");
    assert_eq!(kept, "keep");
    drop(connection);

    let future_path = temp.join("future.db");
    {
        let connection = Connection::open(&future_path).expect("create future db");
        connection
            .pragma_update(None, "user_version", 99)
            .expect("set future version");
    }
    let error = AppDb::open(&future_path).expect_err("newer schema must be rejected");
    assert_storage_error(&error);
}

#[tokio::test]
async fn save_list_and_update_site_normalizes_url_and_preserves_created_timestamp() {
    let temp = TempDir::new("sites-crud");
    let db = AppDb::open(&temp.join("app.db")).expect("open db");
    let pattern_set = db
        .save_pattern_set(PatternSetInput {
            pattern_set_id: None,
            name: "Docs patterns".to_owned(),
            patterns: vec![Pattern {
                kind: PatternKind::Literal,
                pattern: "guide".to_owned(),
                case_sensitive: false,
            }],
        })
        .await
        .expect("save pattern set");

    let mut input = site_input("  Docs Site  ", "HTTPS://Docs.Example.COM:443/Guide?x=1");
    input.per_site_concurrency = 6;
    input.request_delay_ms = 250;
    input.max_depth = 3;
    input.max_pages = 500;
    input.url_include_patterns = vec!["/docs/".to_owned()];
    input.url_exclude_patterns = vec!["/private/".to_owned()];
    input.respect_robots_txt = true;
    input.js_mode = JsMode::Never;
    input.save_raw_responses = true;
    input.mirror_site = true;
    input.browser_fallback_enabled = false;
    input.pattern_set_ids = vec![pattern_set.pattern_set_id.clone()];

    let saved = db.save_site(input.clone()).await.expect("save site");
    let parsed_id = Uuid::parse_str(&saved.site_id).expect("site_id is uuid");
    assert_eq!(parsed_id.get_version_num(), 7);
    assert_eq!(saved.name, "Docs Site");
    assert_eq!(saved.root_url, "https://docs.example.com/Guide?x=1");
    assert_eq!(saved.registrable_domain, "example.com");
    assert_eq!(saved.slug, "example-com");
    assert_eq!(saved.per_site_concurrency, 6);
    assert_eq!(saved.request_delay_ms, 250);
    assert_eq!(saved.max_depth, 3);
    assert_eq!(saved.max_pages, 500);
    assert_eq!(saved.url_include_patterns, vec!["/docs/"]);
    assert_eq!(saved.url_exclude_patterns, vec!["/private/"]);
    assert!(saved.respect_robots_txt);
    assert_eq!(saved.js_mode, JsMode::Never);
    assert!(saved.save_raw_responses);
    assert!(saved.mirror_site);
    assert!(!saved.browser_fallback_enabled);
    assert_eq!(saved.pattern_set_ids, input.pattern_set_ids);
    assert!(!saved.created_at.is_empty());
    assert!(!saved.updated_at.is_empty());
    let saved_json = serde_json::to_value(&saved).expect("serialize SiteSummary");
    assert_eq!(
        key_set(&saved_json),
        strs(&[
            "site_id",
            "name",
            "root_url",
            "registrable_domain",
            "slug",
            "per_site_concurrency",
            "request_delay_ms",
            "max_depth",
            "max_pages",
            "url_include_patterns",
            "url_exclude_patterns",
            "respect_robots_txt",
            "js_mode",
            "save_raw_responses",
            "mirror_site",
            "browser_fallback_enabled",
            "pattern_set_ids",
            "created_at",
            "updated_at",
        ])
    );

    let listed = db.list_sites().await.expect("list sites");
    assert_eq!(listed, vec![saved.clone()]);

    let resolved = db
        .resolve_run_snapshot(&saved.site_id)
        .await
        .expect("resolve snapshot");
    assert_eq!(
        resolved.config.root_url,
        "https://docs.example.com/Guide?x=1"
    );
    assert_eq!(resolved.config.registrable_domain, "example.com");
    assert_eq!(resolved.spec.per_site_concurrency, 6);
    assert_eq!(resolved.spec.pattern_sets, vec![pattern_set.clone()]);
    assert_eq!(resolved.config.pattern_sets, vec![pattern_set]);
    assert!(!resolved.config.snapshot_hash.is_empty());

    let mut update = input.clone();
    update.site_id = Some(saved.site_id.clone());
    update.name = "Loopback".to_owned();
    update.root_url = "http://127.0.0.1:8080/".to_owned();
    update.js_mode = JsMode::Always;
    update.pattern_set_ids = Vec::new();
    let updated = db.save_site(update).await.expect("update site");
    assert_eq!(updated.site_id, saved.site_id);
    assert_eq!(updated.name, "Loopback");
    assert_eq!(updated.root_url, "http://127.0.0.1:8080/");
    assert_eq!(updated.registrable_domain, "127.0.0.1");
    assert_eq!(updated.slug, "127-0-0-1");
    assert_eq!(updated.js_mode, JsMode::Always);
    assert_eq!(updated.created_at, saved.created_at);
    assert!(!updated.updated_at.is_empty());

    let listed = db.list_sites().await.expect("list sites after update");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0], updated);

    let mut second = site_input("Second", "https://sub.example.org/");
    second.js_mode = JsMode::Auto;
    let second = db.save_site(second).await.expect("save second site");
    assert_eq!(second.registrable_domain, "example.org");
    assert_eq!(second.slug, "example-org");
    assert_eq!(db.list_sites().await.expect("list sites").len(), 2);

    let mut unknown = input;
    unknown.site_id = Some("01900000-0000-7000-8000-000000009999".to_owned());
    let error = db
        .save_site(unknown)
        .await
        .expect_err("unknown site update rejected");
    assert_eq!(error.code, "not_found");
    assert_eq!(error.field.as_deref(), Some("site_id"));
}

#[tokio::test]
async fn invalid_site_inputs_return_field_errors_and_write_nothing() {
    let temp = TempDir::new("sites-invalid");
    let db = AppDb::open(&temp.join("app.db")).expect("open db");
    let valid = site_input("Site", "https://example.com/");

    type SiteMutator = Box<dyn Fn(&mut SiteInput)>;
    let cases: Vec<(SiteMutator, &str)> = vec![
        (Box::new(|input| input.name = "   ".to_owned()), "name"),
        (
            Box::new(|input| input.root_url = "ftp://example.com/".to_owned()),
            "root_url",
        ),
        (
            Box::new(|input| input.root_url = "https://user:pass@example.com/".to_owned()),
            "root_url",
        ),
        (
            Box::new(|input| input.root_url = "https://example.com/#frag".to_owned()),
            "root_url",
        ),
        (
            Box::new(|input| input.root_url = "https://co.uk/".to_owned()),
            "root_url",
        ),
        (
            Box::new(|input| input.root_url = "not a url".to_owned()),
            "root_url",
        ),
        (
            Box::new(|input| input.per_site_concurrency = 0),
            "per_site_concurrency",
        ),
        (
            Box::new(|input| input.per_site_concurrency = 33),
            "per_site_concurrency",
        ),
        (
            Box::new(|input| input.request_delay_ms = 60_001),
            "request_delay_ms",
        ),
        (Box::new(|input| input.max_depth = 51), "max_depth"),
        (Box::new(|input| input.max_pages = 1_000_001), "max_pages"),
        (
            Box::new(|input| input.url_include_patterns = vec!["(".to_owned()]),
            "url_include_patterns",
        ),
        (
            Box::new(|input| input.url_exclude_patterns = vec!["[".to_owned()]),
            "url_exclude_patterns",
        ),
    ];

    for (mutate, field) in cases {
        let mut input = valid.clone();
        mutate(&mut input);
        let error = db
            .save_site(input)
            .await
            .expect_err("invalid site must fail");
        assert_eq!(error.code, "validation_error", "field {field}: {error:?}");
        assert_eq!(error.field.as_deref(), Some(field), "error: {error:?}");
        assert!(!error.message.trim().is_empty());
        let error_json = serde_json::to_value(&error).expect("serialize CmdError");
        assert_eq!(key_set(&error_json), strs(&["code", "message", "field"]));
    }
    assert!(db.list_sites().await.expect("list sites").is_empty());

    let mut boundaries = valid.clone();
    boundaries.per_site_concurrency = 32;
    boundaries.request_delay_ms = 60_000;
    boundaries.max_depth = 50;
    boundaries.max_pages = 1_000_000;
    boundaries.url_include_patterns = vec!["^https://example\\.com/".to_owned()];
    boundaries.url_exclude_patterns = vec!["/logout$".to_owned()];
    let saved = db
        .save_site(boundaries)
        .await
        .expect("boundary values accepted");
    assert_eq!(saved.per_site_concurrency, 32);
    assert_eq!(db.list_sites().await.expect("list sites").len(), 1);
}

#[tokio::test]
async fn delete_site_rejects_non_terminal_runs_and_leaves_settings_untouched() {
    let temp = TempDir::new("sites-delete");
    let db = AppDb::open(&temp.join("app.db")).expect("open db");
    let settings = AppSettings {
        output_root: temp.join("outputs").to_string_lossy().into_owned(),
        global_concurrency: 8,
    };
    db.set_app_settings(settings.clone())
        .await
        .expect("set settings");
    let site = db
        .save_site(site_input("Site", "https://example.com/"))
        .await
        .expect("save site");
    let resolved = db
        .resolve_run_snapshot(&site.site_id)
        .await
        .expect("resolve snapshot");
    let run_id = Uuid::now_v7().to_string();
    let batch_id = Uuid::now_v7().to_string();
    db.insert_run_with_batch(NewRunRecord {
        run_id: run_id.clone(),
        batch_id,
        site_id: site.site_id.clone(),
        site_name: site.name.clone(),
        root_url: site.root_url.clone(),
        registrable_domain: site.registrable_domain.clone(),
        output_dir: temp
            .join("outputs")
            .join("example-com_20261217-000000_00000000")
            .to_string_lossy()
            .into_owned(),
        config: resolved.config,
        created_at: now_iso(),
        batch_global_concurrency: 8,
        update_global_concurrency: None,
    })
    .await
    .expect("insert queued run");

    let error = db
        .delete_site(&site.site_id)
        .await
        .expect_err("queued run blocks delete");
    assert_eq!(error.code, "site_in_use");
    assert_eq!(error.field.as_deref(), Some("site_id"));
    assert!(
        db.get_site(&site.site_id)
            .await
            .expect("get site")
            .is_some()
    );

    db.sync_run_snapshot(
        &run_id,
        RunSnapshot {
            state: RunState::Paused,
            ..RunSnapshot::default()
        },
        "2026-12-17T00:01:00.000Z",
    )
    .await
    .expect("mark paused");
    let error = db
        .delete_site(&site.site_id)
        .await
        .expect_err("paused run blocks delete");
    assert_eq!(error.code, "site_in_use");

    db.sync_run_snapshot(
        &run_id,
        RunSnapshot {
            state: RunState::Completed,
            ..RunSnapshot::default()
        },
        "2026-12-17T00:02:00.000Z",
    )
    .await
    .expect("mark completed");
    db.delete_site(&site.site_id)
        .await
        .expect("terminal run allows delete");
    assert!(
        db.get_site(&site.site_id)
            .await
            .expect("get site")
            .is_none()
    );
    assert_eq!(db.get_app_settings().await.expect("settings"), settings);

    let error = db
        .delete_site("01900000-0000-7000-8000-000000009999")
        .await
        .expect_err("unknown site delete fails");
    assert_eq!(error.code, "not_found");
    assert_eq!(error.field.as_deref(), Some("site_id"));
}

#[tokio::test]
async fn settings_seed_defaults_and_persist_across_handles() {
    let temp = TempDir::new("sites-settings");
    let db_path = temp.join("app.db");
    let updated = {
        let db = AppDb::open(&db_path).expect("open db");
        let defaults = db.get_app_settings().await.expect("default settings");
        assert_eq!(defaults.global_concurrency, 8);
        assert_eq!(
            key_set(&serde_json::to_value(&defaults).expect("serialize AppSettings")),
            strs(&["output_root", "global_concurrency"])
        );
        assert!(
            Path::new(&defaults.output_root).ends_with(Path::new("Documents").join("MultiCrawler")),
            "default output root must be under Documents\\MultiCrawler: {}",
            defaults.output_root
        );
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            assert!(
                PathBuf::from(&defaults.output_root).starts_with(PathBuf::from(profile)),
                "default output root must be under USERPROFILE: {}",
                defaults.output_root
            );
        }
        assert_eq!(
            db.get_app_settings_blocking().expect("blocking settings"),
            defaults
        );

        let updated = AppSettings {
            output_root: temp.join("custom-output").to_string_lossy().into_owned(),
            global_concurrency: 12,
        };
        db.set_app_settings(updated.clone())
            .await
            .expect("write settings");
        assert_eq!(db.get_app_settings().await.expect("read settings"), updated);
        updated
    };

    {
        let db = AppDb::open(&db_path).expect("reopen db");
        assert_eq!(
            db.get_app_settings().await.expect("persisted settings"),
            updated
        );
    }

    {
        let connection = Connection::open(&db_path).expect("open raw db");
        connection
            .execute("DELETE FROM app_settings", [])
            .expect("delete settings rows");
    }
    let db = AppDb::open(&db_path).expect("open db with missing settings");
    let defaults = db.get_app_settings().await.expect("fallback defaults");
    assert_eq!(defaults.global_concurrency, 8);
    assert!(
        Path::new(&defaults.output_root).ends_with(Path::new("Documents").join("MultiCrawler")),
        "fallback output root: {}",
        defaults.output_root
    );
}

#[tokio::test]
async fn app_database_schema_and_file_never_store_secret_canary() {
    let temp = TempDir::new("sites-canary");
    let db_path = temp.join("app.db");
    let canary = "cookie-canary-7c1f9a2e-SUPER-SECRET";
    {
        let db = AppDb::open(&db_path).expect("open db");
        db.save_site(site_input("Canary Site", "https://example.com/"))
            .await
            .expect("save site");
        db.set_app_settings(AppSettings {
            output_root: temp.join("outputs").to_string_lossy().into_owned(),
            global_concurrency: 8,
        })
        .await
        .expect("set settings");
        assert!(!format!("{db:?}").contains(canary));
    }

    let connection = Connection::open(&db_path).expect("open raw db");
    for table in [
        "saved_sites",
        "app_settings",
        "batches",
        "runs",
        "batch_runs",
        "pattern_sets",
    ] {
        let mut statement = connection
            .prepare(&format!("PRAGMA table_info({table})"))
            .expect("prepare table_info");
        let columns: Vec<String> = statement
            .query_map([], |row| row.get::<_, String>(1))
            .expect("query columns")
            .map(Result::unwrap)
            .collect();
        assert!(!columns.is_empty(), "table {table} must exist");
        for column in columns {
            let lower = column.to_ascii_lowercase();
            assert!(
                !lower.contains("secret")
                    && !lower.contains("cookie")
                    && !lower.contains("authorization"),
                "column {table}.{column} must not be secret-bearing"
            );
        }
    }
    drop(connection);

    let mut bytes =
        read_file_retrying_transient_locks(&db_path, "read app db bytes for canary scan");
    let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
    if wal_path.is_file() {
        bytes.extend(read_file_retrying_transient_locks(
            &wal_path,
            "read app db wal for canary scan",
        ));
    }
    assert!(
        !bytes
            .windows(canary.len())
            .any(|window| window == canary.as_bytes()),
        "raw SQLite bytes must not contain a secret canary"
    );
}

#[tokio::test]
async fn migration_v2_to_v3_adds_last_event_seq_default_zero_and_preserves_data() {
    let temp = TempDir::new("v2-to-v3");
    let db_path = temp.join("app.db");
    let output_root = temp.join("v2-output");
    let run_dir = temp.join("v2-run-dir");
    let site_id;
    let run_id = "01900000-0000-7000-8000-000000000771".to_owned();
    let batch_id = "01900000-0000-7000-8000-000000000772".to_owned();
    {
        let db = AppDb::open(&db_path).expect("create v3 then downgrade fixture");
        db.set_app_settings(AppSettings {
            output_root: output_root.to_string_lossy().into_owned(),
            global_concurrency: 12,
        })
        .await
        .expect("seed settings");
        let site = db
            .save_site(site_input("Preserved V2", "https://v2.example.test/"))
            .await
            .expect("seed site");
        site_id = site.site_id;
        let config = CrawlRunSpec {
            root_url: "https://v2.example.test/".to_owned(),
            ..CrawlRunSpec::default()
        }
        .snapshot()
        .expect("config");
        db.insert_run_with_batch(NewRunRecord {
            run_id: run_id.clone(),
            batch_id,
            site_id: site_id.clone(),
            site_name: site.name,
            root_url: config.root_url.clone(),
            registrable_domain: config.registrable_domain.clone(),
            output_dir: run_dir.to_string_lossy().into_owned(),
            config,
            created_at: "2026-12-17T00:00:00.000Z".to_owned(),
            batch_global_concurrency: 12,
            update_global_concurrency: None,
        })
        .await
        .expect("seed run");
    }

    // Turn the file into a genuine schema-v2 shape without last_event_seq.
    {
        let connection = Connection::open(&db_path).expect("open raw fixture");
        connection
            .execute_batch(
                "ALTER TABLE runs DROP COLUMN last_event_seq;
                 PRAGMA user_version = 2;",
            )
            .expect("downgrade fixture to v2 shape");
        let mut statement = connection
            .prepare("PRAGMA table_info(runs)")
            .expect("prepare runs columns");
        let columns: Vec<String> = statement
            .query_map([], |row| row.get::<_, String>(1))
            .expect("query runs columns")
            .map(Result::unwrap)
            .collect();
        assert!(!columns.contains(&"last_event_seq".to_owned()));
    }

    let db = AppDb::open(&db_path).expect("upgrade v2 fixture to v3");
    let settings = db.get_app_settings().await.expect("settings preserved");
    assert_eq!(settings.global_concurrency, 12);
    assert_eq!(
        settings.output_root,
        output_root.to_string_lossy().into_owned()
    );
    assert_eq!(
        db.get_site(&site_id)
            .await
            .expect("site read")
            .expect("site preserved")
            .name,
        "Preserved V2"
    );
    let stored_run = db
        .get_run(&run_id)
        .await
        .expect("run read")
        .expect("run preserved");
    assert_eq!(stored_run.state, RunState::Queued);
    assert_eq!(stored_run.output_dir, run_dir.to_string_lossy());
    assert_eq!(
        stored_run.last_event_seq, 0,
        "new v3 column must default existing rows to zero"
    );

    let connection = Connection::open(&db_path).expect("open upgraded raw db");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read user_version");
    assert_eq!(version, 3);
    let mut statement = connection
        .prepare("PRAGMA table_info(runs)")
        .expect("prepare runs columns");
    let columns: Vec<String> = statement
        .query_map([], |row| row.get::<_, String>(1))
        .expect("query runs columns")
        .map(Result::unwrap)
        .collect();
    assert!(columns.contains(&"last_event_seq".to_owned()));
    let table_sql: String = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'runs'",
            [],
            |row| row.get(0),
        )
        .expect("read runs table sql");
    assert!(table_sql.contains("STRICT"));
    drop(statement);
    drop(connection);

    // Reopening an already-v3 database is idempotent and keeps the fence value.
    drop(db);
    let reopened = AppDb::open(&db_path).expect("reopen v3");
    assert_eq!(
        reopened
            .get_run(&run_id)
            .await
            .expect("run read")
            .expect("run preserved")
            .last_event_seq,
        0
    );
}
