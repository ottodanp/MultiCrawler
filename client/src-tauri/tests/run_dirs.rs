mod support;

use std::fs;

use chrono::{Local, TimeZone};
use multicrawler_client_lib::manager::dirs::{
    allocate_run_dir, allocate_run_dir_at, local_run_timestamp, validate_subpath,
};
use multicrawler_client_lib::slug::{sanitize_slug, slugify_domain};
use support::TempDir;

const RUN_ID_A: &str = "01900000-0000-7000-8000-0000000002ab";
const RUN_ID_B: &str = "01900000-0000-7000-8000-0000000002cd";

#[test]
fn allocation_creates_exact_name_exclusively_and_uses_hex_collision_suffix() {
    let temp = TempDir::new("run-dirs-collision");
    let root = temp.join("outputs");
    let dir = allocate_run_dir_at(&root, "example-test", RUN_ID_A, "20261217-120000")
        .expect("allocate first run directory");
    assert_eq!(
        dir.file_name().and_then(|name| name.to_str()),
        Some("example-test_20261217-120000_01900000")
    );
    assert!(dir.is_dir());

    let collided = allocate_run_dir_at(&root, "example-test", RUN_ID_A, "20261217-120000")
        .expect("allocate collision retry");
    assert_eq!(
        collided.file_name().and_then(|name| name.to_str()),
        Some("example-test_20261217-120000_01900000_1")
    );
    assert_ne!(dir, collided);

    for suffix in 2..=9 {
        fs::create_dir(root.join(format!("example-test_20261217-120000_01900000_{suffix}")))
            .expect("precreate colliding directory");
    }
    let next = allocate_run_dir_at(&root, "example-test", RUN_ID_A, "20261217-120000")
        .expect("allocate next hex suffix");
    assert_eq!(
        next.file_name().and_then(|name| name.to_str()),
        Some("example-test_20261217-120000_01900000_a")
    );
    assert!(next.is_dir());
}

#[test]
fn slugs_sanitize_reserved_names_trailing_dots_and_length() {
    assert_eq!(slugify_domain("example.test"), "example-test");
    assert_eq!(slugify_domain("EXAMPLE.COM."), "example-com");
    assert_eq!(sanitize_slug("CON"), "site-con");
    assert_eq!(sanitize_slug("nul."), "site-nul");
    assert_eq!(sanitize_slug("com1."), "site-com1");
    assert_eq!(sanitize_slug("  ..  "), "site");
    assert_eq!(sanitize_slug("evil...   "), "evil");

    let long = "A".repeat(200);
    let slug = sanitize_slug(&long);
    assert!(slug.chars().count() <= 64);
    assert!(!slug.ends_with('-') && !slug.ends_with('.') && !slug.ends_with(' '));
    assert!(
        slug.chars()
            .all(|character| character.is_ascii_lowercase() || character == '-')
    );

    let temp = TempDir::new("run-dirs-slug");
    let root = temp.join("outputs");
    let reserved = allocate_run_dir_at(&root, "CON", RUN_ID_A, "20261217-120000")
        .expect("allocate reserved host slug");
    assert_eq!(
        reserved.file_name().and_then(|name| name.to_str()),
        Some("site-con_20261217-120000_01900000")
    );
    let trailing = allocate_run_dir_at(&root, "example.com.", RUN_ID_B, "20261217-120000")
        .expect("allocate trailing-dot host slug");
    assert_eq!(
        trailing.file_name().and_then(|name| name.to_str()),
        Some("example-com_20261217-120000_01900000")
    );
    for dir in [reserved, trailing] {
        let name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .expect("utf-8 dir name");
        assert!(!name.ends_with('.') && !name.ends_with(' '));
    }
}

#[test]
fn two_rapid_allocations_get_distinct_directories() {
    let temp = TempDir::new("run-dirs-rapid");
    let root = temp.join("outputs");
    let now = Local
        .with_ymd_and_hms(2026, 12, 17, 12, 0, 0)
        .single()
        .expect("local timestamp");
    assert_eq!(local_run_timestamp(now), "20261217-120000");

    let first = allocate_run_dir(&root, "example-test", RUN_ID_A).expect("first rapid allocation");
    let second =
        allocate_run_dir(&root, "example-test", RUN_ID_B).expect("second rapid allocation");
    assert_ne!(first, second);
    assert!(first.is_dir());
    assert!(second.is_dir());

    let retry =
        allocate_run_dir(&root, "example-test", RUN_ID_A).expect("same-id rapid allocation");
    assert_ne!(first, retry);
    assert!(retry.is_dir());
    let retry_name = retry
        .file_name()
        .and_then(|name| name.to_str())
        .expect("utf-8 dir name");
    assert!(retry_name.starts_with("example-test_"));
}

#[test]
fn run_subpaths_are_whitelisted() {
    assert!(validate_subpath(None).is_ok());
    for allowed in ["links", "flags", "saved", "mirror", "logs"] {
        assert!(
            validate_subpath(Some(allowed)).is_ok(),
            "{allowed} must be allowed"
        );
    }
    for rejected in [
        "..", "../other", "links/..", "C:\\temp", "/etc", "secret", "", "LINKS",
    ] {
        let error =
            validate_subpath(Some(rejected)).expect_err("non-whitelisted subpath must fail");
        assert_eq!(error.code, "validation_error", "{rejected}: {error:?}");
        assert_eq!(error.field.as_deref(), Some("subpath"));
    }
}
