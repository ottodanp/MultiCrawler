//! Frontier URL filtering rules for depth, page cap, and URL patterns.

use regex::Regex;

use crate::config::CrawlRunSpec;
use crate::error::CrawlError;

/// Pre-check decision for a discovered URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precheck {
    /// URL passed depth and pattern filters.
    Eligible,
    /// URL is filtered with a recorded skip reason.
    Skip(&'static str),
}

/// Compiled run filters applied before enqueueing URLs.
#[derive(Debug, Clone)]
pub struct FrontierPolicy {
    include: Vec<Regex>,
    exclude: Vec<Regex>,
    max_depth: u32,
    max_pages: u32,
}

impl FrontierPolicy {
    /// Compile URL include/exclude regexes from the frozen spec.
    pub fn new(spec: &CrawlRunSpec) -> Result<Self, CrawlError> {
        let include = compile_regexes("url_include_patterns", &spec.url_include_patterns)?;
        let exclude = compile_regexes("url_exclude_patterns", &spec.url_exclude_patterns)?;
        Ok(Self {
            include,
            exclude,
            max_depth: spec.max_depth,
            max_pages: spec.max_pages,
        })
    }

    /// Validate that the seed URL matches the include patterns when configured.
    pub fn validate_seed(&self, canonical_root_url: &str) -> Result<(), CrawlError> {
        if !self.include.is_empty()
            && !self
                .include
                .iter()
                .any(|regex| regex.is_match(canonical_root_url))
        {
            return Err(CrawlError::InvalidConfig {
                field: "url_include_patterns".to_owned(),
                message: "root URL must match at least one url_include_patterns value".to_owned(),
            });
        }
        Ok(())
    }

    /// Configured page cap (0 means unlimited).
    #[must_use]
    pub const fn max_pages(&self) -> u32 {
        self.max_pages
    }

    /// Whether URL include/exclude patterns allow this URL.
    #[must_use]
    pub fn url_pattern_allows(&self, canonical_url: &str) -> bool {
        if self
            .exclude
            .iter()
            .any(|regex| regex.is_match(canonical_url))
        {
            return false;
        }
        self.include.is_empty()
            || self
                .include
                .iter()
                .any(|regex| regex.is_match(canonical_url))
    }

    /// Apply only URL include/exclude patterns to a discovered URL.
    #[must_use]
    pub fn pattern_precheck(&self, canonical_url: &str) -> Option<&'static str> {
        if self
            .exclude
            .iter()
            .any(|regex| regex.is_match(canonical_url))
        {
            return Some("url_exclude_pattern");
        }
        if !self.include.is_empty()
            && !self
                .include
                .iter()
                .any(|regex| regex.is_match(canonical_url))
        {
            return Some("url_include_pattern");
        }
        None
    }

    /// Apply depth and pattern filters to a discovered page URL.
    #[must_use]
    pub fn precheck_page(&self, canonical_url: &str, depth: u32) -> Precheck {
        if self.max_depth > 0 && depth > self.max_depth {
            return Precheck::Skip("max_depth");
        }
        if let Some(reason) = self.pattern_precheck(canonical_url) {
            return Precheck::Skip(reason);
        }
        Precheck::Eligible
    }
}

fn compile_regexes(field: &str, patterns: &[String]) -> Result<Vec<Regex>, CrawlError> {
    patterns
        .iter()
        .map(|pattern| {
            Regex::new(pattern).map_err(|error| CrawlError::InvalidConfig {
                field: field.to_owned(),
                message: format!("invalid URL regex: {error}"),
            })
        })
        .collect()
}
