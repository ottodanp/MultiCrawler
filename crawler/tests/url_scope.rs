use std::collections::HashSet;

use multicrawler_crawler::url_scope::{
    Scope, ScopeClassification, canonical_url_key, canonical_url_key_for_url, canonicalize_url,
    canonicalize_url_string, classify_scope, normalize_percent_encoding, normalize_root_url,
    resolve_scope_for_url, scope_host_key,
};
use url::Url;

#[test]
fn canonicalization_table_matches_contract_rules() {
    let cases = [
        ("https://EXAMPLE.COM/Path", "https://example.com/Path"),
        ("http://example.com:80/a", "http://example.com/a"),
        ("https://example.com:443/a", "https://example.com/a"),
        ("https://example.com:8443/a", "https://example.com:8443/a"),
        ("https://example.com", "https://example.com/"),
        ("https://example.com/a#frag", "https://example.com/a"),
        (
            "https://example.com/a/b/../c/./d",
            "https://example.com/a/c/d",
        ),
        ("https://example.com/%7Euser", "https://example.com/~user"),
        ("https://example.com/%7euser", "https://example.com/~user"),
        ("https://example.com/a%2Fb", "https://example.com/a%2Fb"),
        ("https://example.com/a%2fb", "https://example.com/a%2Fb"),
        ("https://example.com/a%2Bb", "https://example.com/a%2Bb"),
        ("https://example.com/a%2bb", "https://example.com/a%2Bb"),
        ("https://example.com/a%20b", "https://example.com/a%20b"),
        (
            "https://example.com/?b=2&a=1&b=2",
            "https://example.com/?b=2&a=1&b=2",
        ),
        (
            "https://example.com/?q=%7E&x=%2F&y=a+b",
            "https://example.com/?q=~&x=%2F&y=a+b",
        ),
        ("https://example.com/a", "https://example.com/a"),
        ("https://example.com/a/", "https://example.com/a/"),
        ("https://example.com./a", "https://example.com./a"),
        ("https://bücher.example/", "https://xn--bcher-kva.example/"),
    ];
    for (input, expected) in cases {
        let canonical = canonicalize_url_string(input)
            .unwrap_or_else(|error| panic!("{input} should canonicalize: {error}"));
        assert_eq!(canonical, expected, "input={input}");
        let idempotent = canonicalize_url_string(&canonical).expect("re-canonicalize");
        assert_eq!(idempotent, canonical, "idempotence for {input}");
    }
}

#[test]
fn scheme_trailing_slash_and_trailing_dot_host_identity_are_distinct() {
    let http = canonicalize_url_string("http://example.com/a").expect("http");
    let https = canonicalize_url_string("https://example.com/a").expect("https");
    assert_ne!(http, https);
    assert_ne!(canonical_url_key(&http), canonical_url_key(&https));

    let no_slash = canonicalize_url_string("https://example.com/a").expect("no slash");
    let slash = canonicalize_url_string("https://example.com/a/").expect("slash");
    assert_ne!(no_slash, slash);
    assert_ne!(canonical_url_key(&no_slash), canonical_url_key(&slash));

    let dotted = canonicalize_url_string("https://example.com./a").expect("dotted");
    let plain = canonicalize_url_string("https://example.com/a").expect("plain");
    assert_ne!(dotted, plain);
    assert_eq!(scope_host_key("example.com."), "example.com");
    let dotted_url = canonicalize_url(&dotted).expect("url");
    assert_eq!(dotted_url.host_str(), Some("example.com."));
}

#[test]
fn credentials_and_non_http_schemes_are_rejected() {
    for input in [
        "https://user:pass@example.com/",
        "https://user@example.com/",
        "ftp://example.com/",
        "mailto:user@example.com",
        "javascript:alert(1)",
        "data:text/plain,hello",
    ] {
        let error = canonicalize_url(input).expect_err(input);
        assert_eq!(error.field(), Some("url"), "input={input}");
    }
}

#[test]
fn canonical_url_keys_are_stable_lowercase_sha256() {
    let url = Url::parse("https://example.com/a").expect("url");
    let canonical = canonicalize_url_string(url.as_str()).expect("canonical");
    let by_string = canonical_url_key(&canonical);
    let by_url = canonical_url_key_for_url(&url);
    assert_eq!(by_string, by_url);
    assert_eq!(by_string.len(), 64);
    assert!(
        by_string
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
}

#[test]
fn percent_normalization_only_decodes_unreserved_characters() {
    assert_eq!(
        normalize_percent_encoding("/%7Ea%2Fb%2Bc%41"),
        "/~a%2Fb%2BcA"
    );
    assert_eq!(normalize_percent_encoding("/%2f%2b%20"), "/%2F%2B%20");
}

#[test]
fn scope_classification_distinguishes_internal_excluded_and_external() {
    let scope = resolve_scope_for_url(&normalize_root_url("https://example.co.uk/").expect("root"))
        .expect("scope");
    assert_eq!(scope.registrable_domain, "example.co.uk");
    assert_eq!(scope.scope, Scope::RegistrableDomain);
    let mut excluded = HashSet::new();
    let shop = Url::parse("https://shop.example.co.uk/page").expect("url");
    assert_eq!(
        classify_scope(&scope, &excluded, &shop),
        ScopeClassification::Internal
    );
    let dotted = Url::parse("https://shop.example.co.uk./page").expect("url");
    assert_eq!(
        classify_scope(&scope, &excluded, &dotted),
        ScopeClassification::Internal
    );
    let blog = Url::parse("https://blog.example.co.uk/page").expect("url");
    excluded.insert("blog.example.co.uk".to_owned());
    assert_eq!(
        classify_scope(&scope, &excluded, &blog),
        ScopeClassification::InternalExcludedHost
    );
    assert_eq!(
        classify_scope(&scope, &excluded, &shop),
        ScopeClassification::Internal
    );
    let external = Url::parse("https://github.io/page").expect("url");
    assert_eq!(
        classify_scope(&scope, &excluded, &external),
        ScopeClassification::External
    );

    let local = resolve_scope_for_url(&normalize_root_url("http://localhost:8080/").expect("root"))
        .expect("scope");
    assert_eq!(local.scope, Scope::HostExact);
    assert_eq!(
        classify_scope(
            &local,
            &excluded,
            &Url::parse("http://localhost:8080/a").expect("url")
        ),
        ScopeClassification::Internal
    );
    assert_eq!(
        classify_scope(
            &local,
            &excluded,
            &Url::parse("http://sub.localhost:8080/a").expect("url")
        ),
        ScopeClassification::External
    );
}

#[test]
fn normalized_root_url_uses_canonical_form() {
    let normalized =
        normalize_root_url("https://Example.COM:443/a/%7Euser?b=2&a=1#frag").expect_err("fragment");
    assert_eq!(normalized.field(), Some("root_url"));
    let url = normalize_root_url("https://Example.COM:443/a/%7Euser?b=2&a=1").expect("root");
    assert_eq!(url.as_str(), "https://example.com/a/~user?b=2&a=1");
}
