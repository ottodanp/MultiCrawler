//! Deterministic generated property coverage for URL canonicalization/scope and
//! hostile mirror-path mapping (U12).

use std::collections::HashSet;
use std::path::{Component, Path};

use multicrawler_crawler::paths::{
    MAX_RELATIVE_PATH_LEN, MirrorPathRole, collision_suffixed_path, is_safe_relative_path,
    mirror_path_for_url,
};
use multicrawler_crawler::url_scope::{
    Scope, ScopeClassification, ScopeInfo, canonicalize_url, canonicalize_url_string,
    classify_scope, normalize_percent_encoding, resolve_scope_for_url,
};
use url::Url;

/// Small deterministic SplitMix64 generator; no external crate or OS entropy.
struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn below(&mut self, upper: usize) -> usize {
        assert!(upper > 0);
        (self.next_u64() % upper as u64) as usize
    }

    fn pick<'a, T>(&mut self, values: &'a [T]) -> &'a T {
        &values[self.below(values.len())]
    }

    fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }
}

const HOSTS: &[&str] = &[
    "Example.TEST",
    "www.example.test",
    "SHOP.Example.CO.UK",
    "foo.github.io",
    "bar.github.io",
    "localhost",
    "127.0.0.1",
    "[::1]",
    "bücher.example",
    "sub.domain.test.",
    "intranet",
];

const PATH_PIECES: &[&str] = &[
    "",
    "a",
    "Foo",
    "b.b",
    ".",
    "..",
    "%2E",
    "%2e%2e",
    "%7euser",
    "%7Euser",
    "%2Fkeep",
    "%2fkeep",
    "%2Bplus",
    "%2bplus",
    "%41A",
    "caf%C3%A9",
    "%E2%9C%93",
    "a%20b",
    "%3Ctag%3E",
];

const QUERY_PIECES: &[&str] = &[
    "a=1&a=1",
    "b=2&a=1&b=2",
    "x=%7e&y=%2F&z=%2b",
    "q=%E2%9C%93",
    "flag&dup=1&dup=1",
    "empty=",
    "k=a+b",
];

fn expected_host_key(host: &str) -> String {
    let trimmed = host.trim();
    let lowered = trimmed.to_ascii_lowercase();
    lowered.strip_suffix('.').unwrap_or(&lowered).to_owned()
}

#[test]
fn generated_urls_canonicalize_idempotently_and_preserve_identity() {
    let mut rng = Rng::new(0xC0DE_1205_0001);
    let mut seen_queries = 0_usize;
    let mut seen_fragments = 0_usize;
    let mut seen_nondefault_ports = 0_usize;
    let mut seen_encoded_paths = 0_usize;

    for index in 0..1_600 {
        let scheme = *rng.pick(&["http", "https"]);
        let host = *rng.pick(HOSTS);
        let default_port = if scheme == "http" { 80 } else { 443 };
        let port_suffix = match rng.below(5) {
            0 => String::new(),
            1 => format!(":{default_port}"),
            _ => {
                seen_nondefault_ports += 1;
                let port = if scheme == "http" { 8443 } else { 8080 };
                format!(":{port}")
            }
        };
        let piece_count = 1 + rng.below(4);
        let pieces: Vec<&str> = (0..piece_count).map(|_| *rng.pick(PATH_PIECES)).collect();
        for piece in &pieces {
            if piece.contains('%') {
                seen_encoded_paths += 1;
            }
        }
        let mut path = format!("/{}", pieces.join("/"));
        if rng.chance(4) {
            path.push('/');
        }
        if rng.chance(5) {
            path.push_str(&format!("unique{index}"));
        }
        let query = if rng.chance(2) {
            seen_queries += 1;
            format!("?{}", rng.pick(QUERY_PIECES))
        } else {
            String::new()
        };
        let fragment = if rng.chance(3) {
            seen_fragments += 1;
            *rng.pick(&["#frag", "#section-1", "#"])
        } else {
            ""
        };
        let raw = format!("{scheme}://{host}{port_suffix}{path}{query}{fragment}");

        let parsed = Url::parse(&raw).unwrap_or_else(|error| panic!("parse {raw}: {error}"));
        let canonical =
            canonicalize_url(&raw).unwrap_or_else(|error| panic!("canonicalize {raw}: {error}"));
        let canon_text = canonical.as_str().to_owned();
        let idempotent = canonicalize_url_string(&canon_text)
            .unwrap_or_else(|error| panic!("canonicalize canonical {canon_text}: {error}"));
        assert_eq!(
            idempotent, canon_text,
            "canonicalization must be idempotent for {raw}"
        );

        assert_eq!(canonical.scheme(), parsed.scheme(), "{raw}");
        assert!(canonical.username().is_empty(), "{raw}");
        assert!(canonical.password().is_none(), "{raw}");
        assert!(
            canonical.fragment().is_none(),
            "fragments must be dropped for {raw}"
        );
        let expected_port = if Some(default_port) == parsed.port() {
            None
        } else {
            parsed.port()
        };
        assert_eq!(canonical.port(), expected_port, "{raw}");
        if expected_port.is_none() {
            assert!(
                !canon_text.contains(&format!(":{default_port}")),
                "default port must be removed for {raw}: {canon_text}"
            );
        }
        assert_eq!(
            canonical.host_str(),
            parsed.host_str(),
            "host identity must stabilize for {raw}"
        );
        assert!(
            canonical
                .host_str()
                .is_some_and(|host_text| !host_text.contains(' ') && !host_text.contains('@')),
            "host shape for {raw}: {canon_text}"
        );
        assert!(!canon_text.contains('@'), "credentials leaked for {raw}");

        let parsed_path = if parsed.path().is_empty() {
            "/"
        } else {
            parsed.path()
        };
        let expected_path = normalize_percent_encoding(parsed_path);
        assert_eq!(
            canonical.path(),
            expected_path.as_str(),
            "dot segments/default path/percent encoding for {raw}"
        );
        assert!(canonical.path().starts_with('/'), "{raw}");
        for segment in canonical.path().split('/') {
            assert_ne!(segment, ".", "dot segment survived in {raw}");
            assert_ne!(segment, "..", "dot-dot segment survived in {raw}");
        }
        let expected_query = parsed.query().map(normalize_percent_encoding);
        assert_eq!(
            canonical.query().map(str::to_owned),
            expected_query,
            "query order/duplicates and percent normalization for {raw}"
        );
        if let Some(query) = canonical.query() {
            assert!(!query.contains(' '), "{raw}");
        }
        if let (Some(raw_query), Some(query)) = (query.strip_prefix('?'), canonical.query()) {
            let expected = normalize_percent_encoding(raw_query);
            assert_eq!(
                query, expected,
                "query preservation from raw input for {raw}"
            );
        }
    }

    assert!(seen_queries > 500);
    assert!(seen_fragments > 300);
    assert!(seen_nondefault_ports > 300);
    assert!(seen_encoded_paths > 500);
}

#[test]
fn generated_scope_classification_is_stable_across_canonicalization() {
    let domain_scope = resolve_scope_for_url(&Url::parse("https://example.co.uk/").unwrap())
        .expect("domain scope");
    assert_eq!(
        domain_scope,
        ScopeInfo {
            registrable_domain: "example.co.uk".to_owned(),
            scope: Scope::RegistrableDomain,
        }
    );
    let private_scope = resolve_scope_for_url(&Url::parse("https://foo.github.io/").unwrap())
        .expect("private suffix scope");
    assert_eq!(private_scope.registrable_domain, "foo.github.io");
    assert_eq!(private_scope.scope, Scope::RegistrableDomain);
    let localhost_scope =
        resolve_scope_for_url(&Url::parse("http://localhost:8080/").unwrap()).expect("localhost");
    assert_eq!(localhost_scope.scope, Scope::HostExact);
    let ipv4_scope =
        resolve_scope_for_url(&Url::parse("http://127.0.0.1:8080/").unwrap()).expect("ipv4");
    assert_eq!(ipv4_scope.scope, Scope::HostExact);
    let ipv6_scope =
        resolve_scope_for_url(&Url::parse("http://[::1]:8080/").unwrap()).expect("ipv6");
    assert_eq!(ipv6_scope.scope, Scope::HostExact);

    let scopes = [
        (domain_scope, "example.co.uk", true),
        (private_scope, "foo.github.io", true),
        (localhost_scope, "localhost", false),
        (ipv4_scope, "127.0.0.1", false),
        (ipv6_scope, "[::1]", false),
    ];
    let paths = [
        "/",
        "/a",
        "/a/",
        "/a/b/../c",
        "/%7Euser",
        "/a%2Fb",
        "/a%2fb/",
        "/caf%C3%A9?b=2&a=1&a=1",
        "?x=%7E&y=%2F",
        "/trailing./",
        "",
    ];
    let mut rng = Rng::new(0xC0DE_1205_0002);
    let mut counts = [0_u64; 3];

    for _ in 0..1_800 {
        let (scope_info, kind, is_domain) = {
            let index = rng.below(scopes.len());
            let (scope_ref, host_kind, is_domain) = &scopes[index];
            (scope_ref.clone(), *host_kind, *is_domain)
        };
        let host = if rng.chance(3) {
            // Uppercase/trailing-dot variants must classify like the normalized host.
            match rng.below(6) {
                0 => kind.to_uppercase(),
                1 => format!("{kind}."),
                2 => format!("WWW.{kind}"),
                3 => format!("www.{kind}."),
                4 => format!("sub.{kind}"),
                _ => kind.to_string(),
            }
        } else if is_domain && scope_info.registrable_domain == "example.co.uk" {
            rng.pick(&[
                "example.co.uk",
                "www.example.co.uk",
                "shop.example.co.uk",
                "deep.shop.example.co.uk",
                "evil-example.co.uk",
                "example.co.uk.evil.test",
                "other.test",
                "foo.github.io",
                "127.0.0.1",
                "localhost",
            ])
            .to_string()
        } else if is_domain {
            rng.pick(&[
                "foo.github.io",
                "www.foo.github.io",
                "api.www.foo.github.io",
                "bar.github.io",
                "github.io",
                "foo.github.io.evil.test",
                "other.test",
                "localhost",
            ])
            .to_string()
        } else if scope_info.registrable_domain == "localhost" {
            rng.pick(&[
                "localhost",
                "LOCALHOST",
                "sub.localhost",
                "localhost.evil.test",
                "127.0.0.1",
            ])
            .to_string()
        } else if scope_info.registrable_domain == "127.0.0.1" {
            rng.pick(&["127.0.0.1", "127.0.0.2", "127.0.0.1.evil.test", "localhost"])
                .to_string()
        } else {
            rng.pick(&["[::1]", "[::2]", "::1", "localhost"])
                .to_string()
        };
        let scheme = if rng.chance(8) {
            *rng.pick(&["http", "https", "ftp"])
        } else {
            *rng.pick(&["http", "https"])
        };
        let path = *rng.pick(&paths);
        let mut raw = if host.contains(':') && !host.starts_with('[') {
            format!("{scheme}://[{host}]{path}")
        } else {
            format!("{scheme}://{host}{path}")
        };
        if scheme == "http" && rng.chance(3) {
            raw.push_str("#fragment");
        }
        let parsed = match Url::parse(&raw) {
            Ok(url) => url,
            Err(_) => continue,
        };
        let canonical = if matches!(parsed.scheme(), "http" | "https") {
            Some(
                canonicalize_url(&raw)
                    .unwrap_or_else(|error| panic!("canonicalize {raw}: {error}")),
            )
        } else {
            assert!(
                canonicalize_url(&raw).is_err(),
                "non-http scheme must be rejected by canonicalizer: {raw}"
            );
            None
        };
        let excluded: HashSet<String> = if rng.chance(4) {
            let choose = if is_domain {
                format!("sub.{}", scope_info.registrable_domain)
            } else {
                scope_info.registrable_domain.clone()
            };
            HashSet::from([choose])
        } else {
            HashSet::new()
        };

        let expected_in_scope = matches!(parsed.scheme(), "http" | "https")
            && parsed.host_str().is_some_and(|parsed_host| {
                let normalized = expected_host_key(parsed_host);
                if is_domain {
                    normalized == scope_info.registrable_domain
                        || normalized
                            .strip_suffix(&scope_info.registrable_domain)
                            .is_some_and(|prefix| prefix.ends_with('.'))
                } else {
                    normalized == scope_info.registrable_domain
                }
            });
        let expected = if !expected_in_scope {
            ScopeClassification::External
        } else {
            let normalized_host = expected_host_key(parsed.host_str().unwrap_or_default());
            if excluded.contains(&normalized_host) {
                ScopeClassification::InternalExcludedHost
            } else {
                ScopeClassification::Internal
            }
        };
        let actual = classify_scope(&scope_info, &excluded, &parsed);
        assert_eq!(actual, expected, "classification mismatch for {raw}");
        if let Some(canonical) = canonical {
            assert_eq!(
                classify_scope(&scope_info, &excluded, &canonical),
                actual,
                "classification must survive canonicalization for {raw}"
            );
        }
        match actual {
            ScopeClassification::Internal => counts[0] += 1,
            ScopeClassification::InternalExcludedHost => counts[1] += 1,
            ScopeClassification::External => counts[2] += 1,
        }
    }

    assert!(counts[0] > 200, "internal samples: {}", counts[0]);
    assert!(counts[1] > 50, "excluded samples: {}", counts[1]);
    assert!(counts[2] > 200, "external samples: {}", counts[2]);

    // Private suffixes and exact-host starts are host-exact on subdomains.
    let private_excluded = HashSet::new();
    assert_eq!(
        classify_scope(
            &resolve_scope_for_url(&Url::parse("https://foo.github.io/").unwrap()).unwrap(),
            &private_excluded,
            &Url::parse("https://bar.github.io/").unwrap()
        ),
        ScopeClassification::External
    );
    for (root, internal, external) in [
        (
            "http://localhost:8080/",
            "http://localhost:9999/x%2Fy",
            "http://sub.localhost:8080/",
        ),
        (
            "http://127.0.0.1:8080/",
            "https://127.0.0.1/x",
            "http://127.0.0.2/",
        ),
    ] {
        let scope = resolve_scope_for_url(&Url::parse(root).unwrap()).unwrap();
        assert_eq!(
            classify_scope(&scope, &HashSet::new(), &Url::parse(internal).unwrap()),
            ScopeClassification::Internal,
            "{internal} should be internal for {root}"
        );
        assert_eq!(
            classify_scope(&scope, &HashSet::new(), &Url::parse(external).unwrap()),
            ScopeClassification::External,
            "{external} should be external for {root}"
        );
    }
}

const HOSTILE_TOKENS: &[&str] = &[
    "ok",
    "index.html",
    "style.css",
    "foo.bar.baz",
    "CON",
    "con",
    "NUL.txt",
    "COM1",
    "LPT9.html",
    "aux",
    "PRN",
    "COM0",
    "LPT0",
    "trailing.",
    "trailing%2E",
    "trailing%20",
    "space%20name",
    "%2E",
    "%2E%2E",
    ".%2E",
    "%2e%2e",
    "%2E%2E%2Fsecret",
    "%2e%2e%5csecret",
    "a%2Fb",
    "a%2fb",
    "a%5Cb",
    "a%2Bb",
    "%3Ctag%3E",
    "%22quote%22",
    "%7Cpipe",
    "%3Fquery",
    "%2Astar",
    "%3Acolon",
    "%00nul",
    "%01ctrl",
    "%1Funit",
    "caf%C3%A9",
    "%E2%9C%93",
    "~tilde",
    "..",
    ".",
    "",
];

const MIRROR_HOSTS: &[&str] = &[
    "example.test",
    "sub.example.test",
    "localhost",
    "127.0.0.1",
    "[::1]",
    "con",
    "bücher.example",
    "example.test.",
];

fn assert_safe_committed_mirror_path(path: &str) {
    assert!(
        is_safe_relative_path(path),
        "unsafe relative path accepted: {path}"
    );
    assert!(
        path.starts_with("mirror/"),
        "path outside mirror root: {path}"
    );
    assert!(
        path.len() <= MAX_RELATIVE_PATH_LEN,
        "path length {} exceeds budget: {path}",
        path.len()
    );
    assert!(!path.contains('\\'), "backslash in path: {path}");
    assert!(!path.contains(':'), "drive/colon in path: {path}");
    assert!(!path.contains("//"), "empty component in path: {path}");
    assert!(
        !path.ends_with('.') && !path.ends_with(' '),
        "trailing dot/space in path: {path}"
    );
    let root = Path::new("mirror-root");
    let joined = root.join(path);
    assert!(joined.starts_with(root), "lexical escape: {path}");
    let mut normal_components = 0_usize;
    for component in joined.components() {
        match component {
            Component::Normal(_) => normal_components += 1,
            Component::CurDir
            | Component::ParentDir
            | Component::RootDir
            | Component::Prefix(_) => panic!("unsafe path component in {path}: {component:?}"),
        }
    }
    assert!(
        normal_components >= 3,
        "expected root/mirror/host/file: {path}"
    );

    for component in path.split('/') {
        assert!(
            !component.is_empty() && component != "." && component != "..",
            "dot/empty component in {path}"
        );
        assert!(
            !component.ends_with('.') && !component.ends_with(' '),
            "trailing dot/space component in {path}: {component}"
        );
        assert!(
            !component.chars().any(|character| {
                character.is_control()
                    || matches!(character, '<' | '>' | '"' | '|' | '?' | '*' | ':' | '\\')
            }),
            "Windows-unsafe character in {path}"
        );
        let base = component
            .split('.')
            .next()
            .unwrap_or(component)
            .trim_end_matches([' ', '.'])
            .to_ascii_uppercase();
        let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (base.starts_with("COM")
                && base.len() == 4
                && base.as_bytes()[3].is_ascii_digit()
                && base != "COM0")
            || (base.starts_with("LPT")
                && base.len() == 4
                && base.as_bytes()[3].is_ascii_digit()
                && base != "LPT0");
        assert!(!reserved, "reserved device name in {path}: {component}");
    }
}

#[test]
fn generated_hostile_mirror_paths_stay_contained_safe_and_collision_free() {
    let mut rng = Rng::new(0xC0DE_1205_0003);
    let roles = [MirrorPathRole::Page, MirrorPathRole::Asset];
    let content_types = [
        None,
        Some("text/html"),
        Some("text/css"),
        Some("image/png"),
        Some("application/octet-stream"),
    ];
    let mut ledger: HashSet<String> = HashSet::new();
    let mut mapped_ok = 0_usize;
    let mut rejected = 0_usize;
    let mut collision_suffixes = 0_usize;
    let mut saw_encoded_traversal_reject = 0_usize;

    for index in 0..1_600 {
        let host = *rng.pick(MIRROR_HOSTS);
        let role = roles[rng.below(roles.len())];
        let content_type = *rng.pick(&content_types);
        let piece_count = 1 + rng.below(4);
        let mut raw_path = String::new();
        let mut used_traversal = false;
        for _ in 0..piece_count {
            let token = *rng.pick(HOSTILE_TOKENS);
            if token.contains("%2E") || token.contains("%2e") {
                used_traversal = true;
            }
            raw_path.push('/');
            raw_path.push_str(token);
        }
        if rng.chance(3) {
            raw_path.push('/');
        }
        if rng.chance(4) {
            raw_path.push_str(&format!("unique{index}"));
        }
        if raw_path == "/" {
            raw_path.push_str(&format!("unique{index}"));
        }
        let query = if rng.chance(3) {
            rng.pick(&["?a=1&b=2", "?x=%2F", "?dup=1&dup=1"])
        } else {
            ""
        };
        let raw = format!("http://{host}{raw_path}{query}");
        let url = Url::parse(&raw).unwrap_or_else(|error| panic!("parse {raw}: {error}"));

        match mirror_path_for_url(&url, role, content_type) {
            Ok(base) => {
                mapped_ok += 1;
                assert_safe_committed_mirror_path(&base);
                let base_key = base.to_lowercase();
                let final_path = if ledger.contains(&base_key) {
                    collision_suffixes += 1;
                    let mut chosen = String::new();
                    for attempt in 0..64_u32 {
                        let candidate = collision_suffixed_path(
                            &base,
                            format!("seed-{index}:{attempt}").as_bytes(),
                        );
                        assert_safe_committed_mirror_path(&candidate);
                        let candidate_key = candidate.to_lowercase();
                        if !ledger.contains(&candidate_key) {
                            chosen = candidate;
                            break;
                        }
                    }
                    assert!(
                        !chosen.is_empty(),
                        "collision ledger could not resolve suffix for {base}"
                    );
                    chosen
                } else {
                    base
                };
                let final_key = final_path.to_lowercase();
                assert!(
                    ledger.insert(final_key),
                    "case-insensitive collision escaped ledger for {raw}: {final_path}"
                );
                assert_safe_committed_mirror_path(&final_path);
                // Long inputs must be bounded, not silently truncated outside the budget.
                assert!(final_path.len() <= MAX_RELATIVE_PATH_LEN);
            }
            Err(error) => {
                rejected += 1;
                assert_eq!(
                    error.field(),
                    Some("mirror_path"),
                    "rejection should carry mirror_path field for {raw}: {error}"
                );
                if used_traversal {
                    saw_encoded_traversal_reject += 1;
                }
            }
        }
    }

    assert_eq!(mapped_ok + rejected, 1_600);
    assert!(mapped_ok > 400, "mapped paths: {mapped_ok}");
    assert!(rejected > 100, "rejected hostile paths: {rejected}");
    assert!(saw_encoded_traversal_reject > 50);
    assert!(
        collision_suffixes > 0,
        "deterministic inputs should hit collisions"
    );
    assert_eq!(ledger.len(), mapped_ok);
}

#[test]
fn encoded_traversal_and_dot_segments_are_rejected_or_contained() {
    for raw in [
        "http://example.test/..%2Fsecret",
        "http://example.test/%2E%2E%2Fsecret",
        "http://example.test/%2e%2e%5csecret",
        "http://example.test/a/..%5c..%5csecret",
    ] {
        let url = Url::parse(raw).expect("valid raw URL");
        let error = mirror_path_for_url(&url, MirrorPathRole::Page, Some("text/html"))
            .expect_err(&format!("{raw} must be rejected"));
        assert_eq!(error.field(), Some("mirror_path"), "{raw}: {error}");
    }
    // The WHATWG parser resolves raw/encoded dot segments before mapping; the
    // result must remain inside the mirror root and safe even when normalized.
    for raw in [
        "http://example.test/%2E",
        "http://example.test/%2E%2E",
        "http://example.test/%2e%2e",
        "http://example.test/a/%2E%2E/secret",
        "http://example.test/a/%2E/",
    ] {
        let url = Url::parse(raw).expect("valid raw URL");
        match mirror_path_for_url(&url, MirrorPathRole::Page, Some("text/html")) {
            Ok(mapped) => assert_safe_committed_mirror_path(&mapped),
            Err(error) => assert_eq!(error.field(), Some("mirror_path"), "{raw}: {error}"),
        }
    }

    // Percent-encoded separators are kept encoded as literal filename text.
    let encoded = Url::parse("http://example.test/a%2Fb%2Bc").expect("url");
    let mapped = mirror_path_for_url(&encoded, MirrorPathRole::Page, Some("text/html"))
        .expect("encoded non-traversal segment allowed");
    assert!(mapped.contains("a%2Fb%2Bc"), "{mapped}");
    assert_safe_committed_mirror_path(&mapped);

    // Case-insensitive collision ledger separates /Foo and /foo without overwriting.
    let upper = Url::parse("http://example.test/Foo").expect("upper");
    let lower = Url::parse("http://example.test/foo").expect("lower");
    let upper_base =
        mirror_path_for_url(&upper, MirrorPathRole::Page, Some("text/html")).expect("upper path");
    let lower_base =
        mirror_path_for_url(&lower, MirrorPathRole::Page, Some("text/html")).expect("lower path");
    assert_eq!(
        upper_base.to_lowercase(),
        lower_base.to_lowercase(),
        "expected a case-insensitive base collision"
    );
    let resolved = collision_suffixed_path(&lower_base, b"lower-url");
    assert_ne!(resolved.to_lowercase(), upper_base.to_lowercase());
    assert_safe_committed_mirror_path(&upper_base);
    assert_safe_committed_mirror_path(&resolved);

    // Long hostile segments are shortened with a hash suffix and stay in budget.
    let long = format!("http://example.test/{}", "A".repeat(320));
    let long_url = Url::parse(&long).expect("long url");
    let long_mapped = mirror_path_for_url(&long_url, MirrorPathRole::Page, Some("text/html"))
        .expect("long path maps within budget");
    assert!(long_mapped.contains("~h"), "{long_mapped}");
    assert_safe_committed_mirror_path(&long_mapped);
    assert!(long_mapped.len() <= MAX_RELATIVE_PATH_LEN);
}
