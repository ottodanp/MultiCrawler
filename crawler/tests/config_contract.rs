use multicrawler_crawler::{
    CrawlError, CrawlRunSpec, DataKind, JsMode, LogEntry, LogLevel, PSL_SNAPSHOT_DATE, Pattern,
    PatternKind, PatternSet, PauseReason, PendingVerification, RunConfigSnapshot, RunEvent,
    RunProgress, RunSecrets, RunState, Scope, UrlState, VerificationOutcome, VerificationReason,
    is_in_scope, normalize_root_url, registrable_domain, resolve_scope_for_url,
};
use serde_json::{Value, json};
use url::Url;

fn valid_spec() -> CrawlRunSpec {
    CrawlRunSpec {
        root_url: "https://example.com/".to_owned(),
        ..CrawlRunSpec::default()
    }
}

fn validation_field(spec: &CrawlRunSpec) -> String {
    let error = spec.validate().expect_err("spec should be rejected");
    assert!(
        matches!(error, CrawlError::InvalidConfig { .. }),
        "unexpected error: {error:?}"
    );
    error
        .field()
        .expect("invalid config error has field")
        .to_owned()
}

fn pattern_set(patterns: Vec<Pattern>) -> PatternSet {
    PatternSet {
        pattern_set_id: "01900000-0000-7000-8000-000000000001".to_owned(),
        name: "Flags".to_owned(),
        patterns,
        created_at: "2026-12-16T00:00:00Z".to_owned(),
        updated_at: "2026-12-16T00:00:00Z".to_owned(),
    }
}

#[test]
fn default_spec_serialization_matches_contract_defaults() {
    let value = serde_json::to_value(CrawlRunSpec::default()).expect("serialize default spec");
    assert_eq!(value["per_site_concurrency"], 4);
    assert_eq!(value["request_delay_ms"], 0);
    assert_eq!(value["max_depth"], 5);
    assert_eq!(value["max_pages"], 10_000);
    assert_eq!(value["url_include_patterns"], json!([]));
    assert_eq!(value["url_exclude_patterns"], json!([]));
    assert_eq!(value["respect_robots_txt"], false);
    assert_eq!(value["js_mode"], "auto");
    assert_eq!(value["save_raw_responses"], false);
    assert_eq!(value["mirror_site"], false);
    assert_eq!(value["browser_fallback_enabled"], true);
    assert_eq!(value["pattern_sets"], json!([]));
    assert_eq!(value["root_url"], "");
    assert!(
        value.get("global_concurrency").is_none(),
        "global_concurrency is app-wide and must not be in a run spec"
    );
    assert!(value.get("imported_cookie_header").is_none());
    let object = value.as_object().expect("spec serializes as object");
    assert_eq!(object.len(), 13);
}

#[test]
fn partial_spec_deserialization_uses_contract_defaults() {
    let spec: CrawlRunSpec =
        serde_json::from_value(json!({ "root_url": "https://example.com/" })).expect("deserialize");
    assert_eq!(spec.per_site_concurrency, 4);
    assert_eq!(spec.request_delay_ms, 0);
    assert_eq!(spec.max_depth, 5);
    assert_eq!(spec.max_pages, 10_000);
    assert_eq!(spec.js_mode, JsMode::Auto);
    assert!(!spec.respect_robots_txt);
    assert!(!spec.save_raw_responses);
    assert!(!spec.mirror_site);
    assert!(spec.browser_fallback_enabled);
    assert!(spec.pattern_sets.is_empty());
    assert!(spec.validate().is_ok());
}

#[test]
fn run_secrets_and_spec_never_emit_secret_values() {
    let canary = "cookie-canary-9f3a7c";
    let secrets = RunSecrets {
        imported_cookie_header: Some(format!("session={canary}; other=1")),
    };
    let debug = format!("{secrets:?}");
    assert!(!debug.contains(canary));
    assert!(debug.contains("redacted"));
    let pretty = format!("{secrets:#?}");
    assert!(!pretty.contains(canary));

    let spec = valid_spec();
    let spec_json = serde_json::to_string(&spec).expect("serialize spec");
    let spec_debug = format!("{spec:?}");
    assert!(!spec_json.contains(canary));
    assert!(!spec_debug.contains(canary));

    let credentialed = CrawlRunSpec {
        root_url: format!("https://user:{canary}@example.com/"),
        ..valid_spec()
    };
    let error = credentialed.validate().expect_err("credentials rejected");
    let rendered = format!("{error} {error:?}");
    assert!(!rendered.contains(canary));
    assert_eq!(error.field(), Some("root_url"));
}

#[test]
fn psl_scope_table_resolves_registrable_domains() {
    let scope = resolve_scope_for_url(&normalize_root_url("https://example.co.uk/").expect("root"))
        .expect("scope");
    assert_eq!(scope.registrable_domain, "example.co.uk");
    assert_eq!(scope.scope, Scope::RegistrableDomain);
    let shop = Url::parse("https://shop.example.co.uk/catalog").expect("url");
    assert!(is_in_scope(&scope, &shop));
    assert_eq!(registrable_domain(&shop).as_deref(), Some("example.co.uk"));
    assert!(!is_in_scope(
        &scope,
        &Url::parse("https://example.com/").expect("url")
    ));
    assert!(!is_in_scope(
        &scope,
        &Url::parse("https://notexample.co.uk/").expect("url")
    ));

    let github =
        resolve_scope_for_url(&normalize_root_url("https://foo.github.io/").expect("root"))
            .expect("scope");
    assert_eq!(github.registrable_domain, "foo.github.io");
    assert_eq!(github.scope, Scope::RegistrableDomain);
    assert!(is_in_scope(
        &github,
        &Url::parse("https://foo.github.io/").expect("url")
    ));
    assert!(is_in_scope(
        &github,
        &Url::parse("https://deep.sub.foo.github.io/page").expect("url")
    ));
    assert!(!is_in_scope(
        &github,
        &Url::parse("https://bar.github.io/").expect("url")
    ));
    assert_eq!(
        registrable_domain(&Url::parse("https://bar.github.io/").expect("url")).as_deref(),
        Some("bar.github.io")
    );
    assert_eq!(
        normalize_root_url("https://github.io/")
            .expect_err("bare private suffix rejected")
            .field(),
        Some("root_url")
    );
}

#[test]
fn psl_wildcard_and_exception_rules_resolve_correctly() {
    // `!www.ck` exception rule makes `www.ck` registrable rather than a suffix.
    let www_ck = resolve_scope_for_url(&normalize_root_url("https://www.ck/").expect("root"))
        .expect("scope");
    assert_eq!(www_ck.registrable_domain, "www.ck");
    assert_eq!(www_ck.scope, Scope::RegistrableDomain);
    assert!(is_in_scope(
        &www_ck,
        &Url::parse("https://sub.www.ck/").expect("url")
    ));
    assert!(!is_in_scope(
        &www_ck,
        &Url::parse("https://other.ck/").expect("url")
    ));
    assert_eq!(
        registrable_domain(&Url::parse("https://www.ck/").expect("url")).as_deref(),
        Some("www.ck")
    );

    // `*.ck` wildcard rule makes `foo.ck` itself a public suffix.
    assert_eq!(
        normalize_root_url("https://foo.ck/")
            .expect_err("bare wildcard suffix rejected")
            .field(),
        Some("root_url")
    );
    let under_wildcard =
        resolve_scope_for_url(&normalize_root_url("https://a.foo.ck/").expect("root"))
            .expect("scope");
    assert_eq!(under_wildcard.registrable_domain, "a.foo.ck");
    assert!(is_in_scope(
        &under_wildcard,
        &Url::parse("https://b.a.foo.ck/").expect("url")
    ));
}

#[test]
fn ip_localhost_and_single_label_hosts_use_exact_host_scope() {
    for raw in [
        "http://localhost:8080/",
        "http://127.0.0.1:8080/",
        "http://intranet/",
    ] {
        let scope = resolve_scope_for_url(&normalize_root_url(raw).expect("root")).expect("scope");
        assert_eq!(scope.scope, Scope::HostExact, "{raw}");
    }

    let localhost =
        resolve_scope_for_url(&normalize_root_url("http://localhost:8080/").expect("root"))
            .expect("scope");
    assert_eq!(localhost.registrable_domain, "localhost");
    assert!(is_in_scope(
        &localhost,
        &Url::parse("http://localhost:8080/page").expect("url")
    ));
    assert!(!is_in_scope(
        &localhost,
        &Url::parse("http://sub.localhost:8080/page").expect("url")
    ));
    assert!(!is_in_scope(
        &localhost,
        &Url::parse("http://127.0.0.1:8080/page").expect("url")
    ));

    let ip = resolve_scope_for_url(&normalize_root_url("http://127.0.0.1:8080/").expect("root"))
        .expect("scope");
    assert_eq!(ip.registrable_domain, "127.0.0.1");
    assert!(is_in_scope(
        &ip,
        &Url::parse("http://127.0.0.1:8080/page").expect("url")
    ));
    assert!(!is_in_scope(
        &ip,
        &Url::parse("http://127.0.0.2:8080/page").expect("url")
    ));

    let intranet = resolve_scope_for_url(&normalize_root_url("http://intranet/").expect("root"))
        .expect("scope");
    assert_eq!(intranet.registrable_domain, "intranet");
    assert!(is_in_scope(
        &intranet,
        &Url::parse("http://intranet/path").expect("url")
    ));
    assert!(!is_in_scope(
        &intranet,
        &Url::parse("http://sub.intranet/path").expect("url")
    ));
}

#[test]
fn snapshot_includes_scope_psl_date_and_hash() {
    assert!(!PSL_SNAPSHOT_DATE.is_empty());
    let spec = valid_spec();
    let snapshot = spec.snapshot().expect("snapshot");
    let value = serde_json::to_value(&snapshot).expect("serialize snapshot");
    for key in [
        "root_url",
        "registrable_domain",
        "scope",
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
        "pattern_sets",
        "psl_snapshot_date",
        "snapshot_hash",
    ] {
        assert!(value.get(key).is_some(), "missing snapshot field {key}");
    }
    assert_eq!(value["root_url"], "https://example.com/");
    assert_eq!(value["registrable_domain"], "example.com");
    assert_eq!(value["scope"], "registrable_domain");
    assert_eq!(value["psl_snapshot_date"], PSL_SNAPSHOT_DATE);
    assert!(value.get("global_concurrency").is_none());

    let hash = snapshot.snapshot_hash.clone();
    assert_eq!(hash.len(), 64);
    assert!(
        hash.bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "snapshot_hash must be lowercase hex: {hash}"
    );
    assert_eq!(snapshot.compute_snapshot_hash(), hash);
    assert_eq!(snapshot.snapshot_hash, snapshot.compute_snapshot_hash());

    let mut changed = spec.clone();
    changed.max_depth = 6;
    let other = changed.snapshot().expect("snapshot");
    assert_ne!(other.snapshot_hash, snapshot.snapshot_hash);

    let exact = CrawlRunSpec {
        root_url: "http://localhost:8080/".to_owned(),
        ..valid_spec()
    }
    .snapshot()
    .expect("snapshot");
    assert_eq!(exact.registrable_domain, "localhost");
    assert_eq!(exact.scope, Scope::HostExact);
    assert_eq!(
        serde_json::to_value(&exact).expect("serialize")["scope"],
        "host_exact"
    );
    let round_trip: RunConfigSnapshot =
        serde_json::from_value(value).expect("deserialize snapshot");
    assert_eq!(round_trip, snapshot);
}

#[test]
fn invalid_root_urls_are_rejected_with_field_errors() {
    for root in [
        "",
        "not a url",
        "ftp://example.com/",
        "file:///C:/tmp/page.html",
        "mailto:user@example.com",
        "javascript:alert(1)",
        "https://co.uk/",
        "https://github.io/",
        "https://com/",
        "https://user:pass@example.com/",
        "https://user@example.com/",
        "https://example.com/path#fragment",
    ] {
        let spec = CrawlRunSpec {
            root_url: root.to_owned(),
            ..valid_spec()
        };
        assert_eq!(validation_field(&spec), "root_url", "root_url={root:?}");
    }

    let query = CrawlRunSpec {
        root_url: "https://Example.COM:443/page?b=2&a=1".to_owned(),
        ..valid_spec()
    };
    query.validate().expect("valid root with query");
    let snapshot = query.snapshot().expect("snapshot");
    assert_eq!(snapshot.root_url, "https://example.com/page?b=2&a=1");
}

#[test]
fn out_of_range_numeric_fields_are_rejected_with_field_errors() {
    for value in [0, 33] {
        let spec = CrawlRunSpec {
            per_site_concurrency: value,
            ..valid_spec()
        };
        assert_eq!(validation_field(&spec), "per_site_concurrency");
    }
    for value in [1, 32] {
        let spec = CrawlRunSpec {
            per_site_concurrency: value,
            ..valid_spec()
        };
        spec.validate().expect("valid concurrency");
    }

    let spec = CrawlRunSpec {
        request_delay_ms: 60_001,
        ..valid_spec()
    };
    assert_eq!(validation_field(&spec), "request_delay_ms");
    for value in [0, 60_000] {
        let spec = CrawlRunSpec {
            request_delay_ms: value,
            ..valid_spec()
        };
        spec.validate().expect("valid delay");
    }

    let spec = CrawlRunSpec {
        max_depth: 51,
        ..valid_spec()
    };
    assert_eq!(validation_field(&spec), "max_depth");
    let spec = CrawlRunSpec {
        max_pages: 1_000_001,
        ..valid_spec()
    };
    assert_eq!(validation_field(&spec), "max_pages");
    let spec = CrawlRunSpec {
        max_depth: 0,
        max_pages: 0,
        ..valid_spec()
    };
    spec.validate().expect("zero means unlimited");
}

#[test]
fn url_patterns_and_pattern_sets_validate_with_field_errors() {
    let mut spec = valid_spec();
    spec.url_include_patterns = vec!["(?=lookahead)".to_owned()];
    assert_eq!(validation_field(&spec), "url_include_patterns");

    let mut spec = valid_spec();
    spec.url_exclude_patterns = vec!["(".to_owned()];
    assert_eq!(validation_field(&spec), "url_exclude_patterns");

    let mut valid = valid_spec();
    valid.url_include_patterns = vec![r"^/docs/".to_owned()];
    valid.url_exclude_patterns = vec![r"\.pdf$".to_owned()];
    valid.pattern_sets = vec![pattern_set(vec![
        Pattern {
            kind: PatternKind::Literal,
            pattern: "flag{".to_owned(),
            case_sensitive: false,
        },
        Pattern {
            kind: PatternKind::Regex,
            pattern: r"(?i)flag\{[a-z0-9_]+\}".to_owned(),
            case_sensitive: false,
        },
    ])];
    valid.validate().expect("valid patterns");
    valid.pattern_sets[0].validate().expect("valid set");

    let mut empty_name = valid.clone();
    empty_name.pattern_sets[0].name = "   ".to_owned();
    assert_eq!(validation_field(&empty_name), "pattern_sets[0].name");

    let mut empty_patterns = valid.clone();
    empty_patterns.pattern_sets[0].patterns.clear();
    assert_eq!(
        validation_field(&empty_patterns),
        "pattern_sets[0].patterns"
    );

    let mut bad_regex = valid.clone();
    bad_regex.pattern_sets[0].patterns[1].pattern = r"(?=x)".to_owned();
    let error = bad_regex.validate().expect_err("look-around rejected");
    assert_eq!(error.field(), Some("pattern_sets[0].patterns[1].pattern"));
    assert_eq!(
        bad_regex.pattern_sets[0]
            .validate()
            .expect_err("set reject")
            .field(),
        Some("patterns[1].pattern")
    );

    let mut backreference = valid.clone();
    backreference.pattern_sets[0].patterns[1].pattern = r"(a)\1".to_owned();
    assert_eq!(
        validation_field(&backreference),
        "pattern_sets[0].patterns[1].pattern"
    );

    let mut too_long = valid.clone();
    too_long.pattern_sets[0].patterns[0].pattern = "a".repeat(2049);
    assert_eq!(
        validation_field(&too_long),
        "pattern_sets[0].patterns[0].pattern"
    );

    let mut empty_literal = valid.clone();
    empty_literal.pattern_sets[0].patterns[0].pattern = String::new();
    assert_eq!(
        validation_field(&empty_literal),
        "pattern_sets[0].patterns[0].pattern"
    );
}

#[test]
fn js_mode_and_robots_enums_serialize_and_reject_unknown_values() {
    for (mode, wire) in [
        (JsMode::Auto, "\"auto\""),
        (JsMode::Never, "\"never\""),
        (JsMode::Always, "\"always\""),
    ] {
        assert_eq!(serde_json::to_string(&mode).expect("serialize"), wire);
        assert_eq!(
            serde_json::from_str::<JsMode>(wire).expect("deserialize"),
            mode
        );
    }
    assert!(serde_json::from_str::<JsMode>("\"sometimes\"").is_err());
    assert!(
        serde_json::from_value::<CrawlRunSpec>(json!({
            "root_url": "https://example.com/",
            "respect_robots_txt": "yes"
        }))
        .is_err()
    );
    let parsed: CrawlRunSpec = serde_json::from_value(json!({
        "root_url": "https://example.com/",
        "js_mode": "never",
        "respect_robots_txt": true
    }))
    .expect("valid enums");
    assert_eq!(parsed.js_mode, JsMode::Never);
    assert!(parsed.respect_robots_txt);
}

#[test]
fn run_event_variants_serialize_with_contract_field_names() {
    let progress = RunProgress {
        queued: 3,
        in_flight: 2,
        done: 1,
        failed: 0,
        skipped: 4,
        excluded: 5,
        pages_per_second: Some(1.5),
        active_hosts: 2,
        in_flight_requests: 7,
        downloaded_bytes: 4096,
        uploaded_bytes: 1024,
    };
    let run_id = "01900000-0000-7000-8000-000000000010".to_owned();

    let state_changed = serde_json::to_value(RunEvent::RunStateChanged {
        run_id: run_id.clone(),
        seq: 1,
        state: RunState::Paused,
        pause_reason: Some(PauseReason::StorageError),
        error_summary: Some("disk full".to_owned()),
        at: "2026-12-16T00:00:00Z".to_owned(),
    })
    .expect("serialize state changed");
    assert_eq!(state_changed["type"], "run_state_changed");
    assert_eq!(state_changed["run_id"], run_id);
    assert_eq!(state_changed["seq"], 1);
    assert_eq!(state_changed["state"], "paused");
    assert_eq!(state_changed["pause_reason"], "storage_error");
    assert_eq!(state_changed["error_summary"], "disk full");
    assert_eq!(state_changed["at"], "2026-12-16T00:00:00Z");

    let progress_event = serde_json::to_value(RunEvent::RunProgress {
        run_id: run_id.clone(),
        seq: 2,
        state: RunState::Running,
        progress: progress.clone(),
    })
    .expect("serialize progress");
    assert_eq!(progress_event["type"], "run_progress");
    assert_eq!(progress_event["seq"], 2);
    assert_eq!(progress_event["state"], "running");
    assert_eq!(progress_event["progress"]["queued"], 3);
    assert_eq!(progress_event["progress"]["in_flight"], 2);
    assert_eq!(progress_event["progress"]["done"], 1);
    assert_eq!(progress_event["progress"]["failed"], 0);
    assert_eq!(progress_event["progress"]["skipped"], 4);
    assert_eq!(progress_event["progress"]["excluded"], 5);
    assert_eq!(progress_event["progress"]["pages_per_second"], 1.5);
    assert_eq!(progress_event["progress"]["active_hosts"], 2);
    assert_eq!(progress_event["progress"]["in_flight_requests"], 7);
    assert_eq!(progress_event["progress"]["downloaded_bytes"], 4096);
    assert_eq!(progress_event["progress"]["uploaded_bytes"], 1024);
    let mut legacy_progress = progress_event["progress"].clone();
    let object = legacy_progress.as_object_mut().expect("progress object");
    object.remove("in_flight_requests");
    object.remove("downloaded_bytes");
    object.remove("uploaded_bytes");
    let parsed_legacy: RunProgress =
        serde_json::from_value(legacy_progress).expect("legacy progress without telemetry");
    assert_eq!(parsed_legacy.in_flight_requests, 0);
    assert_eq!(parsed_legacy.downloaded_bytes, 0);
    assert_eq!(parsed_legacy.uploaded_bytes, 0);

    let log_event = serde_json::to_value(RunEvent::RunLog {
        run_id: run_id.clone(),
        seq: 3,
        entries: vec![LogEntry {
            seq: 3,
            at: "2026-12-16T00:00:01Z".to_owned(),
            level: LogLevel::Warn,
            message: "warning".to_owned(),
        }],
    })
    .expect("serialize log");
    assert_eq!(log_event["type"], "run_log");
    assert_eq!(log_event["seq"], 3);
    assert_eq!(log_event["entries"][0]["seq"], 3);
    assert_eq!(log_event["entries"][0]["at"], "2026-12-16T00:00:01Z");
    assert_eq!(log_event["entries"][0]["level"], "warn");
    assert_eq!(log_event["entries"][0]["message"], "warning");

    let data_event = serde_json::to_value(RunEvent::RunDataChanged {
        run_id: run_id.clone(),
        seq: 4,
        kinds: vec![
            DataKind::Subdomains,
            DataKind::Links,
            DataKind::Matches,
            DataKind::Files,
        ],
    })
    .expect("serialize data changed");
    assert_eq!(data_event["type"], "run_data_changed");
    assert_eq!(data_event["seq"], 4);
    assert_eq!(
        data_event["kinds"],
        json!(["subdomains", "links", "matches", "files"])
    );

    let finished = serde_json::to_value(RunEvent::RunFinished {
        run_id: run_id.clone(),
        seq: 5,
        state: RunState::CompletedWithErrors,
        output_dir: "C:\\runs\\r1".into(),
        progress: progress.clone(),
    })
    .expect("serialize finished");
    assert_eq!(finished["type"], "run_finished");
    assert_eq!(finished["seq"], 5);
    assert_eq!(finished["state"], "completed_with_errors");
    assert!(finished["output_dir"].is_string());
    assert_eq!(finished["progress"]["done"], 1);

    let required = serde_json::to_value(RunEvent::VerificationRequired {
        run_id: run_id.clone(),
        seq: 6,
        pending: PendingVerification {
            host: "shop.example.com".to_owned(),
            origin: "https://shop.example.com".to_owned(),
            attempt: 2,
            reason: VerificationReason::Login,
        },
    })
    .expect("serialize verification required");
    assert_eq!(required["type"], "verification_required");
    assert_eq!(required["seq"], 6);
    assert_eq!(required["pending"]["host"], "shop.example.com");
    assert_eq!(required["pending"]["origin"], "https://shop.example.com");
    assert_eq!(required["pending"]["attempt"], 2);
    assert_eq!(required["pending"]["reason"], "login");

    let resolved = serde_json::to_value(RunEvent::VerificationResolved {
        run_id,
        seq: 7,
        host: "shop.example.com".to_owned(),
        outcome: VerificationOutcome::BrowserOnly,
    })
    .expect("serialize verification resolved");
    assert_eq!(resolved["type"], "verification_resolved");
    assert_eq!(resolved["seq"], 7);
    assert_eq!(resolved["host"], "shop.example.com");
    assert_eq!(resolved["outcome"], "browser_only");
}

#[test]
fn lifecycle_enums_use_contract_wire_names() {
    let states = [
        (RunState::Queued, "queued"),
        (RunState::Running, "running"),
        (RunState::AwaitingVerification, "awaiting_verification"),
        (RunState::Paused, "paused"),
        (RunState::Interrupted, "interrupted"),
        (RunState::Cancelled, "cancelled"),
        (RunState::Completed, "completed"),
        (RunState::CompletedWithErrors, "completed_with_errors"),
        (RunState::Failed, "failed"),
    ];
    for (state, wire) in states {
        assert_eq!(serde_json::to_value(state).expect("serialize"), json!(wire));
    }
    let url_states = [
        (UrlState::Queued, "queued"),
        (UrlState::InFlight, "in_flight"),
        (UrlState::Done, "done"),
        (UrlState::Failed, "failed"),
        (UrlState::Skipped, "skipped"),
        (UrlState::Excluded, "excluded"),
    ];
    for (state, wire) in url_states {
        assert_eq!(serde_json::to_value(state).expect("serialize"), json!(wire));
    }
    for (reason, wire) in [
        (PauseReason::User, "user"),
        (PauseReason::StorageError, "storage_error"),
        (PauseReason::AppClose, "app_close"),
    ] {
        assert_eq!(
            serde_json::to_value(reason).expect("serialize"),
            json!(wire)
        );
    }
    for (outcome, wire) in [
        (VerificationOutcome::Resumed, "resumed"),
        (VerificationOutcome::BrowserOnly, "browser_only"),
        (VerificationOutcome::Blocked, "blocked"),
        (VerificationOutcome::Skipped, "skipped"),
        (VerificationOutcome::Failed, "failed"),
    ] {
        assert_eq!(
            serde_json::to_value(outcome).expect("serialize"),
            json!(wire)
        );
    }
    let _: Value = serde_json::to_value(LogLevel::Error).expect("serialize");
    assert_eq!(
        serde_json::to_value(LogLevel::Debug).expect("serialize"),
        json!("debug")
    );
    assert_eq!(
        serde_json::to_value(LogLevel::Info).expect("serialize"),
        json!("info")
    );
    assert_eq!(
        serde_json::to_value(LogLevel::Error).expect("serialize"),
        json!("error")
    );
}
