//! Run configuration snapshot types and validation.

use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Timestamp;
use crate::error::CrawlError;
use crate::url_scope::{PSL_SNAPSHOT_DATE, Scope, normalize_root_url, resolve_scope_for_url};

/// Maximum `per_site_concurrency` value from the configuration contract.
pub const MAX_PER_SITE_CONCURRENCY: u32 = 32;
/// Maximum `request_delay_ms` value from the configuration contract.
pub const MAX_REQUEST_DELAY_MS: u64 = 60_000;
/// Maximum `max_depth` value from the configuration contract.
pub const MAX_DEPTH: u32 = 50;
/// Maximum `max_pages` value from the configuration contract.
pub const MAX_PAGES: u32 = 1_000_000;
/// Maximum pattern length in bytes for flag pattern sets.
pub const MAX_PATTERN_BYTES: usize = 2048;
/// Maximum literal patterns in one pattern set.
pub const MAX_LITERAL_PATTERNS_PER_SET: usize = 250;
/// Maximum regex patterns in one pattern set.
pub const MAX_REGEX_PATTERNS_PER_SET: usize = 100;
/// Compiled regex size limit in bytes; bounds regex NFA/DFA memory.
pub(crate) const MAX_REGEX_COMPILED_BYTES: usize = 1024 * 1024;

/// Compile a Rust regex with the crate's bounded compiled-size limit.
pub(crate) fn compile_bounded_regex(
    field: &str,
    pattern: &str,
) -> Result<regex::Regex, CrawlError> {
    regex::RegexBuilder::new(pattern)
        .size_limit(MAX_REGEX_COMPILED_BYTES)
        .dfa_size_limit(MAX_REGEX_COMPILED_BYTES)
        .build()
        .map_err(|error| {
            invalid_config(field, format!("pattern is not a valid Rust regex: {error}"))
        })
}

/// JavaScript rendering mode for a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum JsMode {
    /// Detect empty JavaScript app shells and render them in a browser.
    #[default]
    Auto,
    /// Use HTTP only.
    Never,
    /// Render every HTML page in a browser.
    Always,
}

impl JsMode {
    /// Snake-case mode name matching the contract wire format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Never => "never",
            Self::Always => "always",
        }
    }
}

/// Kind of a flag pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PatternKind {
    /// Literal text match.
    #[default]
    Literal,
    /// Rust `regex` pattern match.
    Regex,
}

impl PatternKind {
    /// Snake-case kind name matching the contract wire format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Literal => "literal",
            Self::Regex => "regex",
        }
    }

    /// Parse a snake-case pattern kind.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "literal" => Some(Self::Literal),
            "regex" => Some(Self::Regex),
            _ => None,
        }
    }
}

/// One flag pattern in a pattern set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Pattern {
    /// Pattern kind.
    #[serde(default)]
    pub kind: PatternKind,
    /// Literal text or Rust regex string.
    pub pattern: String,
    /// Case sensitivity flag honored for literal patterns.
    #[serde(default)]
    pub case_sensitive: bool,
}

impl Pattern {
    /// Validate this pattern.
    pub fn validate(&self) -> Result<(), CrawlError> {
        self.validate_with_field("pattern")
    }

    fn validate_with_field(&self, field: &str) -> Result<(), CrawlError> {
        if self.pattern.is_empty() {
            return Err(invalid_config(field, "pattern must not be empty"));
        }
        if self.pattern.len() > MAX_PATTERN_BYTES {
            return Err(invalid_config(
                field,
                format!("pattern must not exceed {MAX_PATTERN_BYTES} bytes"),
            ));
        }
        if self.kind == PatternKind::Regex {
            compile_bounded_regex(field, &self.pattern)?;
        }
        Ok(())
    }
}

/// A named set of literal and regex flag patterns frozen into a run snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PatternSet {
    /// Client-generated UUIDv7 string.
    pub pattern_set_id: String,
    /// Display name.
    pub name: String,
    /// Patterns in the set.
    pub patterns: Vec<Pattern>,
    /// ISO-8601 UTC creation timestamp.
    pub created_at: Timestamp,
    /// ISO-8601 UTC update timestamp.
    pub updated_at: Timestamp,
}

impl PatternSet {
    /// Validate the pattern set structure and each pattern.
    pub fn validate(&self) -> Result<(), CrawlError> {
        self.validate_with_prefix("")
    }

    pub(crate) fn validate_with_prefix(&self, prefix: &str) -> Result<(), CrawlError> {
        let field = |suffix: &str| join_field(prefix, suffix);
        if self.name.trim().is_empty() {
            return Err(invalid_config(
                &field("name"),
                "pattern set name must not be empty",
            ));
        }
        if self.patterns.is_empty() {
            return Err(invalid_config(
                &field("patterns"),
                "pattern set must contain at least one pattern",
            ));
        }
        let literal_count = self
            .patterns
            .iter()
            .filter(|pattern| pattern.kind == PatternKind::Literal)
            .count();
        if literal_count > MAX_LITERAL_PATTERNS_PER_SET {
            return Err(invalid_config(
                &field("patterns"),
                format!(
                    "pattern set must not exceed {MAX_LITERAL_PATTERNS_PER_SET} literal patterns"
                ),
            ));
        }
        let regex_count = self.patterns.len() - literal_count;
        if regex_count > MAX_REGEX_PATTERNS_PER_SET {
            return Err(invalid_config(
                &field("patterns"),
                format!("pattern set must not exceed {MAX_REGEX_PATTERNS_PER_SET} regex patterns"),
            ));
        }
        for (index, pattern) in self.patterns.iter().enumerate() {
            let pattern_field = field(&format!("patterns[{index}].pattern"));
            pattern.validate_with_field(&pattern_field)?;
        }
        Ok(())
    }
}

/// Per-run configuration snapshot input consumed by `CrawlRun::start` and
/// `CrawlRun::resume`.
///
/// Contains no app-wide `global_concurrency` and no secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CrawlRunSpec {
    /// Client-generated UUIDv7 run identifier, when provided by the caller.
    ///
    /// The engine falls back to a generated UUIDv7 when this is absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<crate::RunId>,
    /// Client-generated UUIDv7 site identifier, carried into the manifest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_id: Option<String>,
    /// Client-generated UUIDv7 batch identifier, carried into the manifest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    /// Start URL, `http` or `https` only.
    pub root_url: String,
    /// Maximum in-flight HTTP requests for this run, 1-32.
    pub per_site_concurrency: u32,
    /// Minimum spacing between request starts to the same origin, 0-60000 ms.
    pub request_delay_ms: u64,
    /// Maximum link depth to follow from the root, 0-50; 0 means unlimited.
    pub max_depth: u32,
    /// Maximum unique in-scope page URLs, 0-1000000; 0 means unlimited.
    pub max_pages: u32,
    /// Rust-regex strings tested against normalized URLs; empty includes all.
    pub url_include_patterns: Vec<String>,
    /// Rust-regex strings tested against normalized URLs; matching URLs are skipped.
    pub url_exclude_patterns: Vec<String>,
    /// Whether robots.txt rules and Crawl-delay are honored.
    pub respect_robots_txt: bool,
    /// JavaScript rendering mode.
    pub js_mode: JsMode,
    /// Save raw HTTP response bodies independently of mirroring.
    pub save_raw_responses: bool,
    /// Save URL-path page and asset mirrors independently of raw saving.
    pub mirror_site: bool,
    /// Allow challenge detection and visible-browser verification.
    pub browser_fallback_enabled: bool,
    /// Pattern sets resolved from the site's references at run start.
    pub pattern_sets: Vec<PatternSet>,
}

impl Default for CrawlRunSpec {
    fn default() -> Self {
        Self {
            run_id: None,
            site_id: None,
            batch_id: None,
            root_url: String::new(),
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
            pattern_sets: Vec::new(),
        }
    }
}

impl CrawlRunSpec {
    /// Validate the root URL, numeric ranges, URL regexes, and pattern sets.
    pub fn validate(&self) -> Result<(), CrawlError> {
        let _root_url = normalize_root_url(&self.root_url)?;
        if self.per_site_concurrency == 0 || self.per_site_concurrency > MAX_PER_SITE_CONCURRENCY {
            return Err(invalid_config(
                "per_site_concurrency",
                format!("per_site_concurrency must be between 1 and {MAX_PER_SITE_CONCURRENCY}"),
            ));
        }
        if self.request_delay_ms > MAX_REQUEST_DELAY_MS {
            return Err(invalid_config(
                "request_delay_ms",
                format!("request_delay_ms must be between 0 and {MAX_REQUEST_DELAY_MS}"),
            ));
        }
        if self.max_depth > MAX_DEPTH {
            return Err(invalid_config(
                "max_depth",
                format!("max_depth must be between 0 and {MAX_DEPTH}"),
            ));
        }
        if self.max_pages > MAX_PAGES {
            return Err(invalid_config(
                "max_pages",
                format!("max_pages must be between 0 and {MAX_PAGES}"),
            ));
        }
        validate_url_patterns("url_include_patterns", &self.url_include_patterns)?;
        validate_url_patterns("url_exclude_patterns", &self.url_exclude_patterns)?;
        for (index, pattern_set) in self.pattern_sets.iter().enumerate() {
            pattern_set.validate_with_prefix(&format!("pattern_sets[{index}]"))?;
        }
        Ok(())
    }

    /// Parse and validate the root URL, returning its normalized form.
    pub fn normalized_root_url(&self) -> Result<url::Url, CrawlError> {
        normalize_root_url(&self.root_url)
    }

    /// Build the normalized, hashed configuration snapshot for this spec.
    pub fn snapshot(&self) -> Result<RunConfigSnapshot, CrawlError> {
        self.validate()?;
        let root_url = normalize_root_url(&self.root_url)?;
        let scope_info = resolve_scope_for_url(&root_url)?;
        let mut snapshot = RunConfigSnapshot {
            root_url: root_url.to_string(),
            registrable_domain: scope_info.registrable_domain,
            scope: scope_info.scope,
            per_site_concurrency: self.per_site_concurrency,
            request_delay_ms: self.request_delay_ms,
            max_depth: self.max_depth,
            max_pages: self.max_pages,
            url_include_patterns: self.url_include_patterns.clone(),
            url_exclude_patterns: self.url_exclude_patterns.clone(),
            respect_robots_txt: self.respect_robots_txt,
            js_mode: self.js_mode,
            save_raw_responses: self.save_raw_responses,
            mirror_site: self.mirror_site,
            browser_fallback_enabled: self.browser_fallback_enabled,
            pattern_sets: self.pattern_sets.clone(),
            psl_snapshot_date: PSL_SNAPSHOT_DATE.to_owned(),
            snapshot_hash: String::new(),
        };
        snapshot.snapshot_hash = snapshot.compute_snapshot_hash();
        Ok(snapshot)
    }
}

/// Resolved, hashed run configuration snapshot stored in `run.json` and served
/// by `config()` queries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunConfigSnapshot {
    /// Normalized root URL.
    pub root_url: String,
    /// Registrable domain of the root URL, or the exact host for exact-host scope.
    pub registrable_domain: String,
    /// Scope rule applied to the run.
    pub scope: Scope,
    /// Maximum in-flight HTTP requests for this run.
    pub per_site_concurrency: u32,
    /// Minimum spacing between request starts to the same origin, in milliseconds.
    pub request_delay_ms: u64,
    /// Maximum link depth to follow from the root.
    pub max_depth: u32,
    /// Maximum unique in-scope page URLs.
    pub max_pages: u32,
    /// Normalized URL include patterns.
    pub url_include_patterns: Vec<String>,
    /// Normalized URL exclude patterns.
    pub url_exclude_patterns: Vec<String>,
    /// Whether robots.txt rules and Crawl-delay are honored.
    pub respect_robots_txt: bool,
    /// JavaScript rendering mode.
    pub js_mode: JsMode,
    /// Whether raw responses are saved.
    pub save_raw_responses: bool,
    /// Whether URL-path mirroring is enabled.
    pub mirror_site: bool,
    /// Whether browser fallback verification is enabled.
    pub browser_fallback_enabled: bool,
    /// Pattern sets resolved for the run.
    pub pattern_sets: Vec<PatternSet>,
    /// Snapshot date of the pinned Public Suffix List.
    pub psl_snapshot_date: String,
    /// Lowercase hex SHA-256 of the snapshot with this field empty.
    pub snapshot_hash: String,
}

impl RunConfigSnapshot {
    /// Compute the lowercase hex SHA-256 hash of this snapshot with
    /// `snapshot_hash` cleared.
    #[must_use]
    pub fn compute_snapshot_hash(&self) -> String {
        let mut canonical = self.clone();
        canonical.snapshot_hash.clear();
        // Serialization of this struct cannot fail; hash empty bytes rather
        // than panicking if serde_json behavior changes.
        let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
        sha256_hex(&bytes)
    }
}

/// In-memory secret inputs for a run.
///
/// Never serialized. Debug output redacts the imported Cookie header value.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RunSecrets {
    /// Optional imported Cookie header, host-only for the start host.
    pub imported_cookie_header: Option<String>,
}

impl fmt::Debug for RunSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunSecrets")
            .field(
                "imported_cookie_header",
                &self.imported_cookie_header.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

fn validate_url_patterns(field: &str, patterns: &[String]) -> Result<(), CrawlError> {
    for (index, pattern) in patterns.iter().enumerate() {
        regex::RegexBuilder::new(pattern)
            .size_limit(MAX_REGEX_COMPILED_BYTES)
            .dfa_size_limit(MAX_REGEX_COMPILED_BYTES)
            .build()
            .map_err(|error| {
                invalid_config(
                    field,
                    format!("pattern at index {index} is not a valid Rust regex: {error}"),
                )
            })?;
    }
    Ok(())
}

fn invalid_config(field: &str, message: impl Into<String>) -> CrawlError {
    CrawlError::InvalidConfig {
        field: field.to_owned(),
        message: message.into(),
    }
}

fn join_field(prefix: &str, suffix: &str) -> String {
    match (prefix.is_empty(), suffix.is_empty()) {
        (true, _) => suffix.to_owned(),
        (false, true) => prefix.to_owned(),
        (false, false) => format!("{prefix}.{suffix}"),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push(char::from(HEX[(byte >> 4) as usize]));
        output.push(char::from(HEX[(byte & 0x0f) as usize]));
    }
    output
}
