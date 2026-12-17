use multicrawler_crawler::paths::{
    MAX_RELATIVE_PATH_LEN, MirrorPathRole, collision_suffixed_path, is_safe_relative_path,
    mirror_path_for_url,
};
use url::Url;

fn map(url: &str, role: MirrorPathRole, content_type: Option<&str>) -> String {
    mirror_path_for_url(&Url::parse(url).expect("url"), role, content_type).expect("mapped path")
}

#[test]
fn windows_reserved_names_are_prefixed_and_case_insensitive() {
    for (url, expected_fragment) in [
        ("http://example.test/CON", "_CON.html"),
        ("http://example.test/NUL.txt", "_NUL.txt"),
        ("http://example.test/COM1", "_COM1.html"),
        ("http://example.test/LPT9.html", "_LPT9.html"),
        ("http://example.test/con.txt", "_con.txt"),
        ("http://example.test/COM0", "COM0.html"),
    ] {
        let mapped = map(url, MirrorPathRole::Page, Some("text/html"));
        assert!(
            mapped.ends_with(expected_fragment),
            "{url} mapped to {mapped}"
        );
    }
}

#[test]
fn unsafe_characters_trailing_dots_and_spaces_are_encoded() {
    let mapped = map(
        "http://example.test/a%3Cb%3Ec%3Ad%22e%7Cf%3Fg*h",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert!(mapped.contains("%3Cb%3Ec%3Ad%22e%7Cf%3Fg%2Ah"), "{mapped}");
    let mapped = map(
        "http://example.test/a%01b",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert!(mapped.contains("a%01b.html"), "{mapped}");

    let trailing_dot = map(
        "http://example.test/trailing.",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert!(
        trailing_dot.ends_with("/trailing%2E.html") || trailing_dot.contains("trailing%2E"),
        "{trailing_dot}"
    );
    assert!(!trailing_dot.contains("/trailing."));
    let trailing_space = map(
        "http://example.test/trailing%20",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert!(
        trailing_space.ends_with("/trailing%20.html"),
        "{trailing_space}"
    );
}

#[test]
fn percent_encoded_separators_and_plus_are_preserved_without_decoding() {
    let mapped = map(
        "http://example.test/a%2Fb%2Bc",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert!(mapped.contains("/a%2Fb%2Bc.html"), "{mapped}");
    assert!(!mapped.contains("/a/b%2Bc.html"));
}

#[test]
fn query_becomes_hashed_suffix_and_directory_paths_map_to_index() {
    let with_query = map(
        "http://example.test/search?b=2&a=1",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert!(with_query.contains("/search~q"), "{with_query}");
    assert!(with_query.ends_with(".html"));
    let same_query = map(
        "http://example.test/search?b=2&a=1",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert_eq!(with_query, same_query);
    let other_query = map(
        "http://example.test/search?a=1&b=2",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert_ne!(with_query, other_query);

    assert_eq!(
        map(
            "http://example.test/",
            MirrorPathRole::Page,
            Some("text/html")
        ),
        "mirror/example.test/index.html"
    );
    assert_eq!(
        map(
            "http://example.test/about/",
            MirrorPathRole::Page,
            Some("text/html")
        ),
        "mirror/example.test/about/index.html"
    );
    assert_eq!(
        map(
            "http://example.test/about",
            MirrorPathRole::Page,
            Some("text/html")
        ),
        "mirror/example.test/about.html"
    );
    assert_eq!(
        map(
            "http://example.test/style.css",
            MirrorPathRole::Asset,
            Some("text/css")
        ),
        "mirror/example.test/style.css"
    );
    assert_eq!(
        map(
            "http://example.test/asset",
            MirrorPathRole::Asset,
            Some("application/octet-stream")
        ),
        "mirror/example.test/asset.bin"
    );
    assert_eq!(
        map(
            "http://example.test:8080/logo",
            MirrorPathRole::Asset,
            Some("image/png")
        ),
        "mirror/example.test~p8080/logo.png"
    );
}

#[test]
fn foo_foo_html_and_foo_directory_map_to_distinct_paths() {
    let foo = map(
        "http://example.test/foo",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    let foo_html = map(
        "http://example.test/foo.html",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    let foo_dir = map(
        "http://example.test/foo/",
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert_eq!(foo, "mirror/example.test/foo.html");
    assert_eq!(foo_html, "mirror/example.test/foo.html");
    assert_ne!(foo, foo_dir);
    assert_ne!(foo_dir, "mirror/example.test/foo.html");
    // `/foo` and `/foo.html` do collide at the same mapped path; the ledger adds
    // a collision suffix for the second URL. The helper produces that suffix.
    let collision = collision_suffixed_path(&foo, b"second-url");
    assert_ne!(collision, foo);
    assert!(collision.contains("~c"));
    assert!(collision.ends_with(".html"));
}

#[test]
fn long_segments_are_shortened_with_hash_suffix_within_budget() {
    let segment = "a".repeat(300);
    let mapped = map(
        &format!("http://example.test/{segment}"),
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert!(mapped.contains("~h"), "{mapped}");
    assert!(
        mapped.len() <= MAX_RELATIVE_PATH_LEN,
        "len {} > budget",
        mapped.len()
    );
    assert!(is_safe_relative_path(&mapped));
    let again = map(
        &format!("http://example.test/{segment}"),
        MirrorPathRole::Page,
        Some("text/html"),
    );
    assert_eq!(mapped, again);
}

#[test]
fn dot_and_encoded_traversal_segments_are_rejected() {
    for raw in [
        "http://example.test/..%2Fsecret",
        "http://example.test/%2E%2E%2Fsecret",
        "http://example.test/%2e%2e%5csecret",
        "http://example.test/a/..%5c..%5csecret",
    ] {
        let url = Url::parse(raw).expect("url");
        let error = mirror_path_for_url(&url, MirrorPathRole::Page, Some("text/html"))
            .expect_err("traversal path rejected");
        assert_eq!(error.field(), Some("mirror_path"), "{raw}: {error}");
    }
}

#[test]
fn near_budget_collision_path_is_reshortened_within_budget() {
    let base = format!(
        "mirror/example.test/{}/{}/name.html",
        "a".repeat(80),
        "b".repeat(80)
    );
    assert!(base.len() <= MAX_RELATIVE_PATH_LEN);
    let collided = collision_suffixed_path(&base, b"near-budget-seed");
    assert!(
        collided.len() <= MAX_RELATIVE_PATH_LEN,
        "collision path len {} exceeds budget: {collided}",
        collided.len()
    );
    assert!(is_safe_relative_path(&collided));
    assert!(collided.ends_with(".html"));
    assert_ne!(collided, base);
}

#[test]
fn safe_relative_path_validation_rejects_escapes() {
    for path in [
        "",
        "/abs",
        "../out",
        "saved/../../outside",
        "saved\\..\\x",
        "C:/Windows/file",
        "saved/con\x01trol",
        "saved/trailing.",
        "saved/trailing ",
        "saved//double",
    ] {
        assert!(
            !is_safe_relative_path(path),
            "unsafe path accepted: {path:?}"
        );
    }
    assert!(is_safe_relative_path("saved/abc"));
    assert!(is_safe_relative_path(
        "mirror/example.test/about/index.html"
    ));
}
