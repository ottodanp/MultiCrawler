mod support;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use multicrawler_client_lib::db::sites::SiteConfig;
use multicrawler_client_lib::db::{AppDb, AppSettings, Pattern, PatternKind, PatternSetInput};
use multicrawler_client_lib::manager::run_handle::{RunSummary, StartRunRequest};
use multicrawler_client_lib::manager::{FolderOpener, RunManager, SystemFolderOpener};
use multicrawler_crawler::http::register_test_host_override;
use multicrawler_crawler::{CrawlRunSpec, JsMode, RequestGate, RunState};
use rusqlite::{Connection, params};
use serde_json::json;
use support::{TempDir, TestServer, site_input};
use uuid::Uuid;

const SCHEMA_V1_FIXTURE: &str = r#"
CREATE TABLE saved_sites (
    site_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_url TEXT NOT NULL,
    registrable_domain TEXT NOT NULL,
    slug TEXT NOT NULL,
    config_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
) STRICT;

CREATE TABLE app_settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

CREATE TABLE batches (
    batch_id TEXT PRIMARY KEY,
    created_at TEXT NOT NULL,
    global_concurrency INTEGER NOT NULL CHECK (global_concurrency BETWEEN 1 AND 128)
) STRICT;

CREATE TABLE runs (
    run_id TEXT PRIMARY KEY,
    batch_id TEXT NOT NULL REFERENCES batches(batch_id),
    site_id TEXT NOT NULL,
    site_name TEXT NOT NULL,
    root_url TEXT NOT NULL,
    registrable_domain TEXT NOT NULL,
    output_dir TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN (
        'queued', 'running', 'awaiting_verification', 'paused', 'interrupted',
        'cancelled', 'completed', 'completed_with_errors', 'failed'
    )),
    pause_reason TEXT CHECK (pause_reason IS NULL OR pause_reason IN ('user', 'storage_error', 'app_close')),
    error_summary TEXT,
    queued INTEGER NOT NULL DEFAULT 0,
    in_flight INTEGER NOT NULL DEFAULT 0,
    done INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    skipped INTEGER NOT NULL DEFAULT 0,
    excluded INTEGER NOT NULL DEFAULT 0,
    pages_per_second REAL,
    active_hosts INTEGER NOT NULL DEFAULT 0,
    pending_verification_json TEXT,
    config_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT
) STRICT;

CREATE INDEX runs_domain_state_idx ON runs (registrable_domain, state);
CREATE INDEX runs_site_state_idx ON runs (site_id, state);

CREATE TABLE batch_runs (
    batch_id TEXT NOT NULL REFERENCES batches(batch_id) ON DELETE CASCADE,
    run_id TEXT NOT NULL REFERENCES runs(run_id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    PRIMARY KEY (batch_id, run_id)
) STRICT;
"#;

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

fn set_input(name: &str, patterns: Vec<Pattern>) -> PatternSetInput {
    PatternSetInput {
        pattern_set_id: None,
        name: name.to_owned(),
        patterns,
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

#[tokio::test]
async fn migration_v1_to_v2_preserves_existing_data_and_creates_pattern_sets() {
    let temp = TempDir::new("pattern-sets-migrate");
    let db_path = temp.join("app.db");

    let site_id = "01900000-0000-7000-8000-000000000101";
    let batch_id = "01900000-0000-7000-8000-000000000102";
    let run_id = "01900000-0000-7000-8000-000000000103";
    let legacy_pattern_set_id = "01900000-0000-7000-8000-0000000000aa";
    let created_at = "2026-12-16T12:00:00.000Z";
    let site_config = SiteConfig {
        per_site_concurrency: 4,
        request_delay_ms: 0,
        max_depth: 5,
        max_pages: 10_000,
        url_include_patterns: Vec::new(),
        url_exclude_patterns: Vec::new(),
        respect_robots_txt: false,
        js_mode: JsMode::Auto,
        save_raw_responses: false,
        mirror_site: false,
        browser_fallback_enabled: true,
        pattern_set_ids: vec![legacy_pattern_set_id.to_owned()],
    };
    let site_config_json = serde_json::to_string(&site_config).expect("serialize site config");
    let run_config = CrawlRunSpec {
        root_url: "https://preserved.example/".to_owned(),
        ..CrawlRunSpec::default()
    }
    .snapshot()
    .expect("snapshot for v1 fixture");
    let run_config_json = serde_json::to_string(&run_config).expect("serialize run config");

    {
        let connection = Connection::open(&db_path).expect("create v1 fixture db");
        connection
            .execute_batch(SCHEMA_V1_FIXTURE)
            .expect("create v1 schema");
        connection
            .execute(
                "INSERT INTO app_settings (key, value) VALUES
                     ('output_root', ?1), ('global_concurrency', '12')",
                params![temp.join("old-output").to_string_lossy().into_owned()],
            )
            .expect("seed settings");
        connection
            .execute(
                "INSERT INTO saved_sites
                     (site_id, name, root_url, registrable_domain, slug, config_json, created_at, updated_at)
                 VALUES (?1, 'Preserved Site', 'https://preserved.example/', 'preserved.example',
                         'preserved-example', ?2, ?3, ?3)",
                params![site_id, site_config_json, created_at],
            )
            .expect("seed site");
        connection
            .execute(
                "INSERT INTO batches (batch_id, created_at, global_concurrency)
                 VALUES (?1, ?2, 12)",
                params![batch_id, created_at],
            )
            .expect("seed batch");
        connection
            .execute(
                "INSERT INTO runs
                     (run_id, batch_id, site_id, site_name, root_url, registrable_domain, output_dir,
                      state, queued, done, active_hosts, config_json, created_at, started_at, finished_at)
                 VALUES (?1, ?2, ?3, 'Preserved Site', 'https://preserved.example/', 'preserved.example',
                         ?4, 'completed', 0, 3, 1, ?5, ?6, ?6, ?6)",
                params![
                    run_id,
                    batch_id,
                    site_id,
                    temp.join("old-run-dir").to_string_lossy().into_owned(),
                    run_config_json,
                    created_at
                ],
            )
            .expect("seed run");
        connection
            .execute(
                "INSERT INTO batch_runs (batch_id, run_id, ordinal) VALUES (?1, ?2, 0)",
                params![batch_id, run_id],
            )
            .expect("seed batch membership");
        connection
            .execute_batch("PRAGMA user_version = 1;")
            .expect("mark fixture v1");
    }

    let db = AppDb::open(&db_path).expect("upgrade v1 fixture");
    assert_eq!(db.list_sites().await.expect("list sites").len(), 1);
    let site = db
        .get_site(site_id)
        .await
        .expect("get site")
        .expect("preserved site");
    assert_eq!(site.name, "Preserved Site");
    assert_eq!(
        site.pattern_set_ids,
        vec![legacy_pattern_set_id.to_owned()],
        "migration must preserve legacy pattern set references without stripping them"
    );
    let stored_run = db
        .get_run(run_id)
        .await
        .expect("get run")
        .expect("preserved run");
    assert_eq!(stored_run.state, RunState::Completed);
    assert_eq!(stored_run.progress.done, 3);
    assert_eq!(stored_run.root_url, "https://preserved.example/");
    assert_eq!(stored_run.last_event_seq, 0);
    let settings = db.get_app_settings().await.expect("settings");
    assert_eq!(settings.global_concurrency, 12);
    assert_eq!(
        settings.output_root,
        temp.join("old-output").to_string_lossy().into_owned()
    );
    assert!(db.list_pattern_sets().await.expect("list sets").is_empty());

    let unresolved = db
        .resolve_run_snapshot(site_id)
        .await
        .expect_err("legacy dangling reference must stay unresolved until edited");
    assert_eq!(unresolved.code, "not_found");
    assert_eq!(unresolved.field.as_deref(), Some("pattern_set_ids"));
    assert!(unresolved.message.contains(legacy_pattern_set_id));

    let manager = RunManager::new_with_local_data(
        db,
        RequestGate::new(8),
        Arc::new(SystemFolderOpener) as Arc<dyn FolderOpener>,
        temp.join("local-app-data"),
    );
    let start_error = manager
        .start_run(StartRunRequest {
            site_id: site_id.to_owned(),
            ..StartRunRequest::default()
        })
        .await
        .expect_err("start_run rejects legacy dangling pattern set reference");
    assert_eq!(start_error.code, "not_found");
    assert_eq!(start_error.field.as_deref(), Some("pattern_set_ids"));
    assert!(start_error.message.contains(legacy_pattern_set_id));

    let saved = manager
        .db()
        .save_pattern_set(set_input("After upgrade", vec![literal("token", false)]))
        .await
        .expect("save pattern set after upgrade");
    assert_eq!(saved.name, "After upgrade");
    assert_eq!(
        manager.db().list_pattern_sets().await.expect("list sets"),
        vec![saved.clone()]
    );
    let mut resaved_form = site_input("Preserved Site", "https://preserved.example/");
    resaved_form.site_id = Some(site_id.to_owned());
    resaved_form.pattern_set_ids = vec![saved.pattern_set_id.clone()];
    let resaved = manager
        .db()
        .save_site(resaved_form)
        .await
        .expect("re-save legacy site with a real pattern set");
    assert_eq!(resaved.pattern_set_ids, vec![saved.pattern_set_id.clone()]);
    let resolved = manager
        .db()
        .resolve_run_snapshot(site_id)
        .await
        .expect("resolve after user re-saves site");
    assert_eq!(resolved.spec.pattern_sets, vec![saved.clone()]);
    assert_eq!(resolved.config.pattern_sets, vec![saved]);
    drop(manager);

    let connection = Connection::open(&db_path).expect("open migrated db raw");
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read user_version");
    assert_eq!(version, 3);
    let mut statement = connection
        .prepare("PRAGMA table_info(pattern_sets)")
        .expect("prepare table_info");
    let columns: Vec<String> = statement
        .query_map([], |row| row.get::<_, String>(1))
        .expect("query columns")
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        columns,
        vec![
            "pattern_set_id",
            "name",
            "patterns_json",
            "created_at",
            "updated_at"
        ]
    );
    let strict: String = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'pattern_sets'",
            [],
            |row| row.get(0),
        )
        .expect("read table SQL");
    assert!(
        strict.contains("STRICT"),
        "pattern_sets must be STRICT: {strict}"
    );
}

#[tokio::test]
async fn pattern_set_crud_round_trips_and_preserves_id_and_created_at() {
    let temp = TempDir::new("pattern-sets-crud");
    let db = AppDb::open(&temp.join("app.db")).expect("open db");

    let created = db
        .save_pattern_set(set_input(
            "  Sensitive Tokens  ",
            vec![
                literal("session", true),
                literal("api_key", false),
                regex(r"(?i)flag\{[a-z0-9_]+\}"),
            ],
        ))
        .await
        .expect("create pattern set");
    assert_eq!(created.name, "Sensitive Tokens");
    let parsed = Uuid::parse_str(&created.pattern_set_id).expect("uuid pattern_set_id");
    assert_eq!(parsed.get_version_num(), 7);
    assert_eq!(
        created.patterns,
        vec![
            literal("session", true),
            literal("api_key", false),
            regex(r"(?i)flag\{[a-z0-9_]+\}"),
        ]
    );
    assert!(!created.created_at.is_empty());
    assert_eq!(created.updated_at, created.created_at);

    let serialized = serde_json::to_value(&created).expect("serialize PatternSet");
    assert_eq!(
        key_set(&serialized),
        strs(&[
            "pattern_set_id",
            "name",
            "patterns",
            "created_at",
            "updated_at"
        ])
    );
    let patterns = serialized["patterns"].as_array().expect("patterns array");
    assert_eq!(patterns.len(), 3);
    assert_eq!(
        key_set(&patterns[0]),
        strs(&["kind", "pattern", "case_sensitive"])
    );
    assert_eq!(patterns[0]["kind"], "literal");
    assert_eq!(patterns[1]["case_sensitive"], false);
    assert_eq!(patterns[2]["kind"], "regex");

    assert_eq!(
        db.list_pattern_sets().await.expect("list sets"),
        vec![created.clone()]
    );
    assert_eq!(
        db.get_pattern_set(&created.pattern_set_id)
            .await
            .expect("get set"),
        Some(created.clone())
    );

    tokio::time::sleep(Duration::from_millis(10)).await;
    let updated = db
        .save_pattern_set(PatternSetInput {
            pattern_set_id: Some(created.pattern_set_id.clone()),
            name: "Updated Tokens".to_owned(),
            patterns: vec![regex(r"(?i)secret-[0-9]+")],
        })
        .await
        .expect("update pattern set");
    assert_eq!(updated.pattern_set_id, created.pattern_set_id);
    assert_eq!(updated.name, "Updated Tokens");
    assert_eq!(updated.patterns, vec![regex(r"(?i)secret-[0-9]+")]);
    assert_eq!(updated.created_at, created.created_at);
    assert_ne!(updated.updated_at, created.updated_at);
    assert_eq!(
        db.list_pattern_sets().await.expect("list after update"),
        vec![updated.clone()]
    );

    let second = db
        .save_pattern_set(set_input("Second", vec![literal("other", false)]))
        .await
        .expect("create second set");
    assert_ne!(second.pattern_set_id, created.pattern_set_id);
    let all = db.list_pattern_sets().await.expect("list all");
    assert_eq!(all.len(), 2);
    assert!(all.contains(&updated));
    assert!(all.contains(&second));

    let unknown_update = db
        .save_pattern_set(PatternSetInput {
            pattern_set_id: Some("01900000-0000-7000-8000-000000009999".to_owned()),
            name: "Missing".to_owned(),
            patterns: vec![literal("x", false)],
        })
        .await
        .expect_err("unknown update rejected");
    assert_eq!(unknown_update.code, "not_found");
    assert_eq!(unknown_update.field.as_deref(), Some("pattern_set_id"));

    let empty_update = db
        .save_pattern_set(PatternSetInput {
            pattern_set_id: Some("   ".to_owned()),
            name: "Empty id".to_owned(),
            patterns: vec![literal("x", false)],
        })
        .await
        .expect_err("empty id rejected");
    assert_eq!(empty_update.code, "validation_error");
    assert_eq!(empty_update.field.as_deref(), Some("pattern_set_id"));

    db.delete_pattern_set(&second.pattern_set_id)
        .await
        .expect("delete unreferenced set");
    assert!(
        db.get_pattern_set(&second.pattern_set_id)
            .await
            .expect("get deleted set")
            .is_none()
    );
    let repeat = db
        .delete_pattern_set(&second.pattern_set_id)
        .await
        .expect_err("repeat delete rejected");
    assert_eq!(repeat.code, "not_found");
    assert_eq!(repeat.field.as_deref(), Some("pattern_set_id"));
    let empty_delete = db
        .delete_pattern_set("  ")
        .await
        .expect_err("empty delete id rejected");
    assert_eq!(empty_delete.code, "validation_error");
    assert_eq!(empty_delete.field.as_deref(), Some("pattern_set_id"));
}

#[tokio::test]
async fn invalid_pattern_sets_return_field_errors_and_persist_nothing() {
    let temp = TempDir::new("pattern-sets-invalid");
    let db = AppDb::open(&temp.join("app.db")).expect("open db");

    type Mutator = Box<dyn Fn(&mut PatternSetInput)>;
    let cases: Vec<(Mutator, &str)> = vec![
        (Box::new(|input| input.name = String::new()), "name"),
        (Box::new(|input| input.name = "   ".to_owned()), "name"),
        (Box::new(|input| input.patterns = Vec::new()), "patterns"),
        (
            Box::new(|input| input.patterns = vec![literal("", false)]),
            "patterns[0].pattern",
        ),
        (
            Box::new(|input| {
                input.patterns = vec![literal("ok", false), regex("")];
            }),
            "patterns[1].pattern",
        ),
        (
            Box::new(|input| {
                input.patterns = vec![literal(&"a".repeat(2049), false)];
            }),
            "patterns[0].pattern",
        ),
        (
            Box::new(|input| input.patterns = vec![regex("(")]),
            "patterns[0].pattern",
        ),
        (
            Box::new(|input| input.patterns = vec![regex("(?=token)")]),
            "patterns[0].pattern",
        ),
        (
            Box::new(|input| input.patterns = vec![regex("(?<=token)")]),
            "patterns[0].pattern",
        ),
        (
            Box::new(|input| input.patterns = vec![regex(r"(a)\1")]),
            "patterns[0].pattern",
        ),
        (
            Box::new(|input| {
                input.patterns = vec![literal("ok", false), regex("(?<=token)")];
            }),
            "patterns[1].pattern",
        ),
    ];

    for (mutate, field) in cases {
        let mut input = set_input("Set", vec![literal("valid", false)]);
        mutate(&mut input);
        let error = db
            .save_pattern_set(input)
            .await
            .expect_err("invalid pattern set rejected");
        assert_eq!(error.code, "validation_error", "field {field}: {error:?}");
        assert_eq!(error.field.as_deref(), Some(field), "error: {error:?}");
        assert!(!error.message.trim().is_empty());
        let error_json = serde_json::to_value(&error).expect("serialize CmdError");
        assert_eq!(key_set(&error_json), strs(&["code", "message", "field"]));
    }
    assert!(
        db.list_pattern_sets().await.expect("list sets").is_empty(),
        "validation failures must not persist rows"
    );

    let boundary = db
        .save_pattern_set(set_input(
            "Boundary",
            vec![literal(&"a".repeat(2048), false)],
        ))
        .await
        .expect("2048-byte pattern accepted");
    let invalid_update = db
        .save_pattern_set(PatternSetInput {
            pattern_set_id: Some(boundary.pattern_set_id.clone()),
            name: "Broken update".to_owned(),
            patterns: vec![regex("(?=lookahead)")],
        })
        .await
        .expect_err("invalid update rejected");
    assert_eq!(invalid_update.code, "validation_error");
    assert_eq!(invalid_update.field.as_deref(), Some("patterns[0].pattern"));
    assert_eq!(
        db.get_pattern_set(&boundary.pattern_set_id)
            .await
            .expect("get set"),
        Some(boundary),
        "failed update must not modify the stored set"
    );

    assert!(
        serde_json::from_str::<Pattern>(r#"{"kind":"glob","pattern":"x","case_sensitive":false}"#)
            .is_err(),
        "unknown pattern kinds must be rejected by serde"
    );
    assert_eq!(
        serde_json::to_value(literal("x", false)).expect("serialize pattern"),
        json!({"kind": "literal", "pattern": "x", "case_sensitive": false})
    );
    let parsed_input: PatternSetInput = serde_json::from_value(json!({
        "name": "Serde input",
        "patterns": [{"kind": "regex", "pattern": "a+", "case_sensitive": false}]
    }))
    .expect("snake_case PatternSetInput deserializes with omitted id");
    assert_eq!(parsed_input.pattern_set_id, None);
    assert_eq!(parsed_input.name, "Serde input");
    assert_eq!(parsed_input.patterns, vec![regex("a+")]);
}

#[tokio::test]
async fn delete_pattern_set_rejects_referencing_site_until_reference_removed() {
    let temp = TempDir::new("pattern-sets-delete");
    let db = AppDb::open(&temp.join("app.db")).expect("open db");
    let referenced = db
        .save_pattern_set(set_input("Referenced", vec![literal("alpha", false)]))
        .await
        .expect("save referenced set");
    let unreferenced = db
        .save_pattern_set(set_input("Unreferenced", vec![literal("beta", false)]))
        .await
        .expect("save unreferenced set");

    let mut site = site_input("Site", "https://patterns.example/");
    site.pattern_set_ids = vec![referenced.pattern_set_id.clone()];
    let site = db.save_site(site).await.expect("save site");

    let error = db
        .delete_pattern_set(&referenced.pattern_set_id)
        .await
        .expect_err("referenced set cannot be deleted");
    assert_eq!(error.code, "pattern_set_in_use");
    assert_eq!(error.field.as_deref(), Some("pattern_set_id"));
    assert!(
        error.message.to_lowercase().contains("reference"),
        "message should be displayable: {}",
        error.message
    );
    assert_eq!(
        db.get_pattern_set(&referenced.pattern_set_id)
            .await
            .expect("get set"),
        Some(referenced.clone())
    );
    assert_eq!(
        db.get_site(&site.site_id)
            .await
            .expect("get site")
            .expect("site still saved"),
        site
    );

    db.delete_pattern_set(&unreferenced.pattern_set_id)
        .await
        .expect("unreferenced set deletes");

    let mut update = site_input("Site", "https://patterns.example/");
    update.site_id = Some(site.site_id.clone());
    update.pattern_set_ids = Vec::new();
    db.save_site(update).await.expect("remove site reference");
    db.delete_pattern_set(&referenced.pattern_set_id)
        .await
        .expect("set deletes after reference removal");
    assert!(
        db.get_pattern_set(&referenced.pattern_set_id)
            .await
            .expect("get deleted set")
            .is_none()
    );
}

#[tokio::test]
async fn save_site_validates_pattern_set_references_and_preserves_order() {
    let temp = TempDir::new("pattern-sets-site-refs");
    let db = AppDb::open(&temp.join("app.db")).expect("open db");
    let set_a = db
        .save_pattern_set(set_input("Set A", vec![literal("alpha", false)]))
        .await
        .expect("save A");
    let set_b = db
        .save_pattern_set(set_input("Set B", vec![regex("beta")]))
        .await
        .expect("save B");

    let mut create = site_input("Ordered Site", "https://order.example/");
    create.pattern_set_ids = vec![set_b.pattern_set_id.clone(), set_a.pattern_set_id.clone()];
    let saved = db
        .save_site(create.clone())
        .await
        .expect("save site with valid ordered references");
    assert_eq!(
        saved.pattern_set_ids,
        vec![set_b.pattern_set_id.clone(), set_a.pattern_set_id.clone()]
    );
    assert_eq!(
        db.list_sites().await.expect("list sites"),
        vec![saved.clone()]
    );
    let resolved = db
        .resolve_run_snapshot(&saved.site_id)
        .await
        .expect("resolve ordered snapshot");
    assert_eq!(
        resolved.config.pattern_sets,
        vec![set_b.clone(), set_a.clone()]
    );

    let missing_id = "01900000-0000-7000-8000-000000009999".to_owned();
    let mut duplicate = site_input("Duplicate Site", "https://duplicate.example/");
    duplicate.pattern_set_ids = vec![set_a.pattern_set_id.clone(), set_a.pattern_set_id.clone()];
    let duplicate_error = db
        .save_site(duplicate)
        .await
        .expect_err("duplicate references rejected");
    assert_eq!(duplicate_error.code, "validation_error");
    assert_eq!(duplicate_error.field.as_deref(), Some("pattern_set_ids"));
    assert!(
        duplicate_error.message.to_lowercase().contains("duplicate")
            && duplicate_error.message.contains(&set_a.pattern_set_id),
        "unexpected duplicate message: {}",
        duplicate_error.message
    );
    assert_eq!(
        db.list_sites().await.expect("list sites"),
        vec![saved.clone()]
    );

    let mut whitespace_duplicate =
        site_input("Whitespace Duplicate", "https://whitespace.example/");
    whitespace_duplicate.pattern_set_ids = vec![
        format!("  {}  ", set_a.pattern_set_id),
        set_a.pattern_set_id.clone(),
    ];
    let whitespace_error = db
        .save_site(whitespace_duplicate)
        .await
        .expect_err("trimmed duplicate references rejected");
    assert_eq!(whitespace_error.code, "validation_error");
    assert_eq!(whitespace_error.field.as_deref(), Some("pattern_set_ids"));
    assert_eq!(
        db.list_sites().await.expect("list sites"),
        vec![saved.clone()]
    );

    let mut unknown = site_input("Unknown Site", "https://unknown.example/");
    unknown.pattern_set_ids = vec![set_a.pattern_set_id.clone(), missing_id.clone()];
    let unknown_error = db
        .save_site(unknown)
        .await
        .expect_err("unknown reference rejected");
    assert_eq!(unknown_error.code, "validation_error");
    assert_eq!(unknown_error.field.as_deref(), Some("pattern_set_ids"));
    assert!(
        unknown_error.message.contains(&missing_id),
        "message must name the missing set: {}",
        unknown_error.message
    );
    assert_eq!(
        db.list_sites().await.expect("list sites"),
        vec![saved.clone()]
    );

    let mut empty_reference = site_input("Empty Site", "https://empty.example/");
    empty_reference.pattern_set_ids = vec!["   ".to_owned()];
    let empty_error = db
        .save_site(empty_reference)
        .await
        .expect_err("empty reference rejected");
    assert_eq!(empty_error.code, "validation_error");
    assert_eq!(empty_error.field.as_deref(), Some("pattern_set_ids"));
    assert_eq!(
        db.list_sites().await.expect("list sites"),
        vec![saved.clone()]
    );

    let saved_before_update = db
        .get_site(&saved.site_id)
        .await
        .expect("get site")
        .expect("site exists");
    let mut update = create;
    update.site_id = Some(saved.site_id.clone());
    update.name = "Changed But Invalid".to_owned();
    update.pattern_set_ids = vec![set_a.pattern_set_id.clone(), set_a.pattern_set_id.clone()];
    let update_duplicate = db
        .save_site(update.clone())
        .await
        .expect_err("update with duplicate references rejected");
    assert_eq!(update_duplicate.code, "validation_error");
    assert_eq!(update_duplicate.field.as_deref(), Some("pattern_set_ids"));
    assert_eq!(
        db.get_site(&saved.site_id)
            .await
            .expect("get site")
            .expect("site exists"),
        saved_before_update,
        "rejected duplicate update must not mutate the saved site"
    );

    update.pattern_set_ids = vec![set_b.pattern_set_id.clone(), missing_id.clone()];
    let update_unknown = db
        .save_site(update.clone())
        .await
        .expect_err("update with unknown reference rejected");
    assert_eq!(update_unknown.code, "validation_error");
    assert_eq!(update_unknown.field.as_deref(), Some("pattern_set_ids"));
    assert!(update_unknown.message.contains(&missing_id));
    assert_eq!(
        db.get_site(&saved.site_id)
            .await
            .expect("get site")
            .expect("site exists"),
        saved_before_update,
        "rejected unknown-reference update must not mutate the saved site"
    );

    tokio::time::sleep(Duration::from_millis(10)).await;
    update.name = "Reordered Site".to_owned();
    update.pattern_set_ids = vec![set_a.pattern_set_id.clone(), set_b.pattern_set_id.clone()];
    let updated = db
        .save_site(update)
        .await
        .expect("valid update with reordered references");
    assert_eq!(updated.site_id, saved.site_id);
    assert_eq!(updated.name, "Reordered Site");
    assert_eq!(
        updated.pattern_set_ids,
        vec![set_a.pattern_set_id.clone(), set_b.pattern_set_id.clone()]
    );
    assert_eq!(updated.created_at, saved.created_at);
    assert_ne!(updated.updated_at, saved_before_update.updated_at);
    assert_eq!(
        db.list_sites().await.expect("list sites"),
        vec![updated.clone()]
    );

    let mut padded = site_input("Whitespace Reference Site", "https://trimmed.example/");
    padded.pattern_set_ids = vec![format!("  {}  ", set_a.pattern_set_id)];
    let trimmed_saved = db
        .save_site(padded)
        .await
        .expect("whitespace-padded reference accepted");
    assert_eq!(
        trimmed_saved.pattern_set_ids,
        vec![set_a.pattern_set_id.clone()],
        "stored and returned references must be trimmed"
    );
    let stored_trimmed = db
        .get_site(&trimmed_saved.site_id)
        .await
        .expect("get trimmed site")
        .expect("trimmed site exists");
    assert_eq!(stored_trimmed, trimmed_saved);
    assert_eq!(
        stored_trimmed.pattern_set_ids,
        vec![set_a.pattern_set_id.clone()]
    );
    let trimmed_resolved = db
        .resolve_run_snapshot(&trimmed_saved.site_id)
        .await
        .expect("resolve trimmed reference");
    assert_eq!(trimmed_resolved.config.pattern_sets, vec![set_a]);
    assert_eq!(
        db.list_sites().await.expect("list sites"),
        vec![updated, trimmed_saved]
    );
}

#[tokio::test]
async fn start_and_resolution_reject_duplicate_references_in_saved_rows() {
    let temp = TempDir::new("pattern-sets-duplicate-row");
    let manager = setup_manager(&temp).await;
    let set = manager
        .db()
        .save_pattern_set(set_input("Duplicated", vec![literal("dup", false)]))
        .await
        .expect("save set");
    let mut site_form = site_input("Tampered Site", "https://duplicate-refs.test/");
    site_form.pattern_set_ids = vec![set.pattern_set_id.clone()];
    let site = manager.db().save_site(site_form).await.expect("save site");

    let mut tampered_config = site.config();
    tampered_config.pattern_set_ids = vec![
        set.pattern_set_id.clone(),
        format!("  {}  ", set.pattern_set_id),
    ];
    let config_json = serde_json::to_string(&tampered_config).expect("serialize config");
    let db_path = temp.join("app-data").join("app.db");
    {
        let raw = Connection::open(&db_path).expect("open raw app db");
        raw.execute_batch("PRAGMA busy_timeout = 5000;")
            .expect("set busy timeout");
        raw.execute(
            "UPDATE saved_sites SET config_json = ?2 WHERE site_id = ?1",
            params![site.site_id, config_json],
        )
        .expect("inject duplicate references");
    }

    let resolved_error = manager
        .db()
        .resolve_run_snapshot(&site.site_id)
        .await
        .expect_err("duplicate injected references rejected at resolution");
    assert_eq!(resolved_error.code, "validation_error");
    assert_eq!(resolved_error.field.as_deref(), Some("pattern_set_ids"));
    assert!(
        resolved_error.message.to_lowercase().contains("duplicate")
            && resolved_error.message.contains(&set.pattern_set_id),
        "unexpected duplicate error: {}",
        resolved_error.message
    );

    let start_error = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect_err("start_run rejects duplicate injected references");
    assert_eq!(start_error.code, "validation_error");
    assert_eq!(start_error.field.as_deref(), Some("pattern_set_ids"));
    assert!(start_error.message.to_lowercase().contains("duplicate"));

    let raw = Connection::open(&db_path).expect("open raw app db for run count");
    let run_count: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM runs WHERE site_id = ?1",
            params![site.site_id],
            |row| row.get(0),
        )
        .expect("count runs");
    assert_eq!(run_count, 0, "rejected start must not insert run rows");

    let error = manager
        .delete_pattern_set(&set.pattern_set_id)
        .await
        .expect_err("duplicate-injected legacy row still blocks set deletion");
    assert_eq!(error.code, "pattern_set_in_use");
}

#[tokio::test]
async fn delete_pattern_set_reports_offending_site_id_for_corrupt_saved_site_row() {
    let temp = TempDir::new("pattern-sets-corrupt-site");
    let db_path = temp.join("app.db");
    let db = AppDb::open(&db_path).expect("open db");
    let set = db
        .save_pattern_set(set_input("Delete candidate", vec![literal("gamma", false)]))
        .await
        .expect("save set");
    let site = db
        .save_site(site_input("Corrupt site", "https://corrupt.example/"))
        .await
        .expect("save site");
    {
        let raw = Connection::open(&db_path).expect("open raw app db");
        raw.execute_batch("PRAGMA busy_timeout = 5000;")
            .expect("set busy timeout");
        raw.execute(
            "UPDATE saved_sites SET config_json = '{not-valid-json' WHERE site_id = ?1",
            params![site.site_id],
        )
        .expect("corrupt saved site configuration");
    }

    let error = db
        .delete_pattern_set(&set.pattern_set_id)
        .await
        .expect_err("corrupt saved site row blocks deletion");
    assert_eq!(error.code, "storage_error");
    assert!(
        error.message.contains(&site.site_id),
        "corrupt-row error must identify the saved site: {}",
        error.message
    );
    assert!(
        error
            .message
            .contains("failed to read saved site configuration for site"),
        "unexpected storage error message: {}",
        error.message
    );
    assert_eq!(
        db.get_pattern_set(&set.pattern_set_id)
            .await
            .expect("get set"),
        Some(set),
        "failed deletion must keep the pattern set"
    );
}

#[tokio::test]
async fn snapshot_resolution_uses_reference_order_and_validates_loaded_sets() {
    let temp = TempDir::new("pattern-sets-snapshot");
    let db_path = temp.join("app.db");
    let db = AppDb::open(&db_path).expect("open db");
    let set_a = db
        .save_pattern_set(set_input("Set A", vec![literal("alpha", false)]))
        .await
        .expect("save A");
    let set_b = db
        .save_pattern_set(set_input("Set B", vec![regex(r"(?i)beta-[0-9]+")]))
        .await
        .expect("save B");
    let set_c = db
        .save_pattern_set(set_input("Set C", vec![literal("gamma", true)]))
        .await
        .expect("save C");
    assert_eq!(db.list_pattern_sets().await.expect("list sets").len(), 3);

    let mut site_form = site_input("Snapshot Site", "https://snapshot.example/");
    site_form.pattern_set_ids = vec![set_c.pattern_set_id.clone(), set_a.pattern_set_id.clone()];
    site_form.save_raw_responses = true;
    site_form.mirror_site = true;
    site_form.js_mode = JsMode::Never;
    let site = db.save_site(site_form.clone()).await.expect("save site");

    let resolved = db
        .resolve_run_snapshot(&site.site_id)
        .await
        .expect("resolve snapshot");
    assert_eq!(
        resolved.spec.pattern_sets,
        vec![set_c.clone(), set_a.clone()],
        "resolved sets must follow site.pattern_set_ids order"
    );
    assert_eq!(
        resolved.config.pattern_sets,
        vec![set_c.clone(), set_a.clone()]
    );
    assert!(resolved.config.save_raw_responses);
    assert!(resolved.config.mirror_site);
    assert_eq!(resolved.config.js_mode, JsMode::Never);
    assert_eq!(
        resolved.config.snapshot_hash,
        resolved.config.compute_snapshot_hash()
    );
    assert_eq!(resolved.config.snapshot_hash.len(), 64);

    tokio::time::sleep(Duration::from_millis(10)).await;
    let mut edited_c = set_input("Set C edited", vec![regex("gamma|delta")]);
    edited_c.pattern_set_id = Some(set_c.pattern_set_id.clone());
    let set_c_edited = db.save_pattern_set(edited_c).await.expect("edit C");
    assert_eq!(set_c_edited.created_at, set_c.created_at);
    assert_ne!(set_c_edited.updated_at, set_c.updated_at);

    let resolved_after_edit = db
        .resolve_run_snapshot(&site.site_id)
        .await
        .expect("resolve after edit");
    assert_eq!(
        resolved_after_edit.config.pattern_sets,
        vec![set_c_edited.clone(), set_a.clone()]
    );
    assert_ne!(
        resolved_after_edit.config.snapshot_hash, resolved.config.snapshot_hash,
        "snapshot hash must change when a resolved set changes"
    );
    assert_eq!(
        resolved.config.pattern_sets,
        vec![set_c.clone(), set_a.clone()],
        "previously resolved snapshot copy must not be mutated"
    );

    let mut update = site_form;
    update.site_id = Some(site.site_id.clone());
    update.pattern_set_ids = vec![set_a.pattern_set_id.clone()];
    db.save_site(update.clone())
        .await
        .expect("drop C reference");
    db.delete_pattern_set(&set_c.pattern_set_id)
        .await
        .expect("delete unreferenced edited set");
    assert_eq!(
        resolved.config.pattern_sets,
        vec![set_c, set_a.clone()],
        "deleting a set must not alter an existing resolved snapshot"
    );
    let resolved_without_c = db
        .resolve_run_snapshot(&site.site_id)
        .await
        .expect("resolve after delete");
    assert_eq!(resolved_without_c.config.pattern_sets, vec![set_a.clone()]);

    let current_site = db
        .get_site(&site.site_id)
        .await
        .expect("get site")
        .expect("site exists");
    let missing_id = "01900000-0000-7000-8000-000000009999".to_owned();
    update.pattern_set_ids = vec![missing_id.clone()];
    let rejected = db
        .save_site(update)
        .await
        .expect_err("save_site rejects unknown pattern set references");
    assert_eq!(rejected.code, "validation_error");
    assert_eq!(rejected.field.as_deref(), Some("pattern_set_ids"));
    assert!(rejected.message.contains(&missing_id));
    assert_eq!(
        db.get_site(&site.site_id)
            .await
            .expect("get site")
            .expect("site exists"),
        current_site,
        "rejected update must not mutate the saved site"
    );

    {
        let raw = Connection::open(&db_path).expect("open raw app db");
        raw.execute_batch("PRAGMA busy_timeout = 5000;")
            .expect("set busy timeout");
        let mut dangling_config = current_site.config();
        dangling_config.pattern_set_ids = vec![missing_id];
        let dangling_json =
            serde_json::to_string(&dangling_config).expect("serialize dangling site config");
        raw.execute(
            "UPDATE saved_sites SET config_json = ?2 WHERE site_id = ?1",
            params![site.site_id, dangling_json],
        )
        .expect("inject dangling site reference");
    }
    let missing = db
        .resolve_run_snapshot(&site.site_id)
        .await
        .expect_err("missing referenced set rejected at resolution");
    assert_eq!(missing.code, "not_found");
    assert_eq!(missing.field.as_deref(), Some("pattern_set_ids"));

    let mut restored = site_input("Snapshot Site", "https://snapshot.example/");
    restored.site_id = Some(site.site_id.clone());
    restored.pattern_set_ids = vec![set_a.pattern_set_id.clone()];
    db.save_site(restored).await.expect("restore reference");

    {
        let raw = Connection::open(&db_path).expect("open raw app db");
        raw.execute_batch("PRAGMA busy_timeout = 5000;")
            .expect("set busy timeout");
        let invalid_patterns = serde_json::to_string(&vec![regex("(")]).expect("serialize");
        raw.execute(
            "UPDATE pattern_sets SET patterns_json = ?2 WHERE pattern_set_id = ?1",
            params![set_a.pattern_set_id, invalid_patterns],
        )
        .expect("tamper stored pattern set");
    }
    let invalid = db
        .resolve_run_snapshot(&site.site_id)
        .await
        .expect_err("stored invalid set revalidated at resolution");
    assert_eq!(invalid.code, "validation_error");
    assert_eq!(
        invalid.field.as_deref(),
        Some("pattern_sets[0].patterns[0].pattern")
    );
    db.delete_pattern_set(&set_b.pattern_set_id)
        .await
        .expect("delete uninvolved set");
    assert!(!db.list_sites().await.expect("sites").is_empty());
}

#[tokio::test]
async fn start_run_embeds_resolved_pattern_sets_and_keeps_snapshot_immutable() {
    let server = TestServer::start().await;
    let port = server.addr().port();
    let host = "stage3-snapshot.test";
    register_test_host_override(host, server.addr());
    let root = format!("http://{host}:{port}/");
    server.set_page(
        host,
        "/",
        "<html><body>stage 3 snapshot fixture</body></html>",
    );

    let temp = TempDir::new("pattern-sets-run");
    let manager = setup_manager(&temp).await;
    let set_a = manager
        .db()
        .save_pattern_set(set_input("Set A", vec![literal("alpha", false)]))
        .await
        .expect("save A");
    let set_b = manager
        .db()
        .save_pattern_set(set_input("Set B", vec![regex(r"(?i)beta\{[0-9]+\}")]))
        .await
        .expect("save B");

    let mut site = site_input("Run Snapshot Site", &root);
    site.pattern_set_ids = vec![set_b.pattern_set_id.clone(), set_a.pattern_set_id.clone()];
    site.save_raw_responses = true;
    site.mirror_site = true;
    site.js_mode = JsMode::Never;
    let site = manager.db().save_site(site).await.expect("save site");

    let started = manager
        .start_run(StartRunRequest {
            site_id: site.site_id.clone(),
            ..StartRunRequest::default()
        })
        .await
        .expect("start run with pattern sets");
    let run_id = started.run.run_id.clone();
    let config_at_start = manager.get_run_config(&run_id).await.expect("run config");
    assert_eq!(
        config_at_start.pattern_sets,
        vec![set_b.clone(), set_a.clone()]
    );
    assert!(config_at_start.save_raw_responses);
    assert!(config_at_start.mirror_site);
    assert_eq!(config_at_start.js_mode, JsMode::Never);
    assert_eq!(
        config_at_start.snapshot_hash,
        config_at_start.compute_snapshot_hash()
    );

    let mut edited_b = set_input("Set B edited", vec![literal("beta", false)]);
    edited_b.pattern_set_id = Some(set_b.pattern_set_id.clone());
    manager
        .db()
        .save_pattern_set(edited_b)
        .await
        .expect("edit set after run start");

    let finished = wait_for_terminal(&manager, &run_id).await;
    assert_eq!(finished.state, RunState::Completed);
    let config_after_edit = manager
        .get_run_config(&run_id)
        .await
        .expect("config after set edit");
    assert_eq!(
        config_after_edit, config_at_start,
        "editing a pattern set must not change a started run snapshot"
    );

    let mut update_site = site_input("Run Snapshot Site", &root);
    update_site.site_id = Some(site.site_id.clone());
    update_site.pattern_set_ids = vec![set_a.pattern_set_id.clone()];
    update_site.save_raw_responses = true;
    update_site.mirror_site = true;
    update_site.js_mode = JsMode::Never;
    manager
        .db()
        .save_site(update_site)
        .await
        .expect("remove B from site");
    manager
        .delete_pattern_set(&set_b.pattern_set_id)
        .await
        .expect("delete set removed from site");
    assert_eq!(
        manager
            .get_run_config(&run_id)
            .await
            .expect("config after set delete"),
        config_at_start
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match manager.delete_site(&site.site_id).await {
            Ok(()) => break,
            Err(error) if error.code == "site_in_use" && tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("delete site after terminal failed: {error:?}"),
        }
    }
    assert_eq!(
        manager
            .get_run_config(&run_id)
            .await
            .expect("config after site delete"),
        config_at_start,
        "deleting the site must not alter past run snapshots"
    );
    let history = manager.get_run(&run_id).await.expect("run history");
    assert_eq!(history.site_name, "Run Snapshot Site");
}
