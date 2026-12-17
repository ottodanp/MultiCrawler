const MAX_SLUG_CHARS: usize = 64;

const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Build a safe, bounded slug from a normalized registrable domain.
#[must_use]
pub fn slugify_domain(domain: &str) -> String {
    sanitize_slug(domain)
}

/// Sanitize a path component for use as a run-directory slug.
///
/// The result is lowercase ASCII alphanumerics joined by single hyphens, has
/// no trailing dot or space, avoids Windows reserved device names, and is
/// length-bounded.
#[must_use]
pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut pending_separator = false;

    for character in raw.trim().chars() {
        if character.is_ascii_alphanumeric() {
            if pending_separator && !out.is_empty() {
                out.push('-');
            }
            pending_separator = false;
            out.push(character.to_ascii_lowercase());
        } else {
            pending_separator = true;
        }
    }

    trim_to_limit(&mut out);
    if out.is_empty() {
        out.push_str("site");
    }
    if is_windows_reserved(&out) {
        out.insert_str(0, "site-");
        trim_to_limit(&mut out);
    }
    out
}

fn trim_to_limit(slug: &mut String) {
    if slug.chars().count() > MAX_SLUG_CHARS {
        let truncated: String = slug.chars().take(MAX_SLUG_CHARS).collect();
        *slug = truncated;
    }
    while slug.ends_with(['-', '.', ' ']) {
        slug.pop();
    }
}

fn is_windows_reserved(slug: &str) -> bool {
    let base = slug
        .split('.')
        .next()
        .unwrap_or(slug)
        .trim_end_matches(['.', ' ']);
    WINDOWS_RESERVED_NAMES
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(base))
}
