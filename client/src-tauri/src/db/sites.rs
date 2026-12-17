use multicrawler_crawler::{
    CrawlRunSpec, JsMode, PatternSet, RunConfigSnapshot, normalize_root_url, resolve_scope_for_url,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::pattern_sets::validate_site_references;
use crate::db::runs::has_non_terminal_run_for_site;
use crate::db::storage_error;
use crate::error::{CmdError, validation_from_crawl};
use crate::slug::slugify_domain;

/// Per-run configuration stored in a saved site row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteConfig {
    pub per_site_concurrency: u32,
    pub request_delay_ms: u64,
    pub max_depth: u32,
    pub max_pages: u32,
    pub url_include_patterns: Vec<String>,
    pub url_exclude_patterns: Vec<String>,
    pub respect_robots_txt: bool,
    pub js_mode: JsMode,
    pub save_raw_responses: bool,
    pub mirror_site: bool,
    pub browser_fallback_enabled: bool,
    pub pattern_set_ids: Vec<String>,
}

/// Site configuration input accepted by `save_site`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteInput {
    #[serde(default)]
    pub site_id: Option<String>,
    pub name: String,
    pub root_url: String,
    pub per_site_concurrency: u32,
    pub request_delay_ms: u64,
    pub max_depth: u32,
    pub max_pages: u32,
    pub url_include_patterns: Vec<String>,
    pub url_exclude_patterns: Vec<String>,
    pub respect_robots_txt: bool,
    pub js_mode: JsMode,
    pub save_raw_responses: bool,
    pub mirror_site: bool,
    pub browser_fallback_enabled: bool,
    pub pattern_set_ids: Vec<String>,
}

/// Saved site record returned by site commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteSummary {
    pub site_id: String,
    pub name: String,
    pub root_url: String,
    pub registrable_domain: String,
    pub slug: String,
    pub per_site_concurrency: u32,
    pub request_delay_ms: u64,
    pub max_depth: u32,
    pub max_pages: u32,
    pub url_include_patterns: Vec<String>,
    pub url_exclude_patterns: Vec<String>,
    pub respect_robots_txt: bool,
    pub js_mode: JsMode,
    pub save_raw_responses: bool,
    pub mirror_site: bool,
    pub browser_fallback_enabled: bool,
    pub pattern_set_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl SiteSummary {
    /// Extract the per-run configuration fields of this saved site.
    #[must_use]
    pub fn config(&self) -> SiteConfig {
        SiteConfig {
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
            pattern_set_ids: self.pattern_set_ids.clone(),
        }
    }

    /// Build a validated crawl spec from the saved defaults and resolved pattern sets.
    pub fn to_crawl_spec(&self, pattern_sets: Vec<PatternSet>) -> CrawlRunSpec {
        spec_from_parts(&self.root_url, &self.config(), pattern_sets)
    }
}

/// Validated run snapshot resolved from stored site defaults without mutating them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRunSnapshot {
    pub site: SiteSummary,
    pub spec: CrawlRunSpec,
    pub config: RunConfigSnapshot,
}

struct ValidatedSite {
    name: String,
    root_url: String,
    registrable_domain: String,
    slug: String,
    config: SiteConfig,
}

/// Resolve a saved site's stored defaults and referenced pattern sets into a
/// validated crawl spec and immutable config snapshot.
pub(crate) fn resolve_snapshot(
    site: SiteSummary,
    pattern_sets: Vec<PatternSet>,
) -> Result<ResolvedRunSnapshot, CmdError> {
    let spec = site.to_crawl_spec(pattern_sets);
    spec.validate().map_err(validation_from_crawl)?;
    let config = spec.snapshot().map_err(validation_from_crawl)?;
    Ok(ResolvedRunSnapshot { site, spec, config })
}

fn spec_from_parts(
    root_url: &str,
    config: &SiteConfig,
    pattern_sets: Vec<PatternSet>,
) -> CrawlRunSpec {
    CrawlRunSpec {
        root_url: root_url.to_owned(),
        per_site_concurrency: config.per_site_concurrency,
        request_delay_ms: config.request_delay_ms,
        max_depth: config.max_depth,
        max_pages: config.max_pages,
        url_include_patterns: config.url_include_patterns.clone(),
        url_exclude_patterns: config.url_exclude_patterns.clone(),
        respect_robots_txt: config.respect_robots_txt,
        js_mode: config.js_mode,
        save_raw_responses: config.save_raw_responses,
        mirror_site: config.mirror_site,
        browser_fallback_enabled: config.browser_fallback_enabled,
        pattern_sets,
        ..CrawlRunSpec::default()
    }
}

fn validate_site_input(input: &SiteInput) -> Result<ValidatedSite, CmdError> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(CmdError::validation("name", "Site name is required"));
    }

    let root_url = normalize_root_url(&input.root_url).map_err(validation_from_crawl)?;
    let scope_info = resolve_scope_for_url(&root_url).map_err(validation_from_crawl)?;
    let normalized_root_url = root_url.to_string();

    let config = SiteConfig {
        per_site_concurrency: input.per_site_concurrency,
        request_delay_ms: input.request_delay_ms,
        max_depth: input.max_depth,
        max_pages: input.max_pages,
        url_include_patterns: input.url_include_patterns.clone(),
        url_exclude_patterns: input.url_exclude_patterns.clone(),
        respect_robots_txt: input.respect_robots_txt,
        js_mode: input.js_mode,
        save_raw_responses: input.save_raw_responses,
        mirror_site: input.mirror_site,
        browser_fallback_enabled: input.browser_fallback_enabled,
        pattern_set_ids: input
            .pattern_set_ids
            .iter()
            .map(|pattern_set_id| pattern_set_id.trim().to_owned())
            .collect(),
    };

    let spec = spec_from_parts(&normalized_root_url, &config, Vec::new());
    spec.validate().map_err(validation_from_crawl)?;

    Ok(ValidatedSite {
        name: name.to_owned(),
        root_url: normalized_root_url,
        slug: slugify_domain(&scope_info.registrable_domain),
        registrable_domain: scope_info.registrable_domain,
        config,
    })
}

pub(crate) fn site_not_found(site_id: &str) -> CmdError {
    CmdError::not_found(Some("site_id"), format!("Site not found: {site_id}"))
}

const SITE_COLUMNS: &str =
    "site_id, name, root_url, registrable_domain, slug, config_json, created_at, updated_at";

fn site_from_row(row: &Row<'_>) -> rusqlite::Result<SiteSummary> {
    let site_id: String = row.get(0)?;
    let name: String = row.get(1)?;
    let root_url: String = row.get(2)?;
    let registrable_domain: String = row.get(3)?;
    let slug: String = row.get(4)?;
    let config_json: String = row.get(5)?;
    let created_at: String = row.get(6)?;
    let updated_at: String = row.get(7)?;

    let config: SiteConfig = serde_json::from_str(&config_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(error))
    })?;

    Ok(SiteSummary {
        site_id,
        name,
        root_url,
        registrable_domain,
        slug,
        per_site_concurrency: config.per_site_concurrency,
        request_delay_ms: config.request_delay_ms,
        max_depth: config.max_depth,
        max_pages: config.max_pages,
        url_include_patterns: config.url_include_patterns,
        url_exclude_patterns: config.url_exclude_patterns,
        respect_robots_txt: config.respect_robots_txt,
        js_mode: config.js_mode,
        save_raw_responses: config.save_raw_responses,
        mirror_site: config.mirror_site,
        browser_fallback_enabled: config.browser_fallback_enabled,
        pattern_set_ids: config.pattern_set_ids,
        created_at,
        updated_at,
    })
}

pub(crate) fn list_sites(conn: &Connection) -> Result<Vec<SiteSummary>, CmdError> {
    let mut statement = conn
        .prepare(&format!(
            "SELECT {SITE_COLUMNS} FROM saved_sites ORDER BY created_at ASC, site_id ASC"
        ))
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], site_from_row)
        .map_err(storage_error)?;
    let mut sites = Vec::new();
    for row in rows {
        sites.push(row.map_err(storage_error)?);
    }
    Ok(sites)
}

pub(crate) fn get_site(conn: &Connection, site_id: &str) -> Result<Option<SiteSummary>, CmdError> {
    conn.query_row(
        &format!("SELECT {SITE_COLUMNS} FROM saved_sites WHERE site_id = ?1"),
        params![site_id],
        site_from_row,
    )
    .optional()
    .map_err(storage_error)
}

pub(crate) fn save_site(
    conn: &Connection,
    input: &SiteInput,
    now: &str,
) -> Result<SiteSummary, CmdError> {
    let validated = validate_site_input(input)?;
    validate_site_references(conn, &validated.config.pattern_set_ids)?;
    let config_json = serde_json::to_string(&validated.config)
        .map_err(|error| storage_error(format!("failed to serialize site config: {error}")))?;

    let existing_id = input
        .site_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if input
        .site_id
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return Err(CmdError::validation("site_id", "site_id must not be empty"));
    }

    let (site_id, created_at) = match existing_id {
        Some(site_id) => {
            let created_at: Option<String> = conn
                .query_row(
                    "SELECT created_at FROM saved_sites WHERE site_id = ?1",
                    params![site_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage_error)?;
            let Some(created_at) = created_at else {
                return Err(site_not_found(&site_id));
            };
            conn.execute(
                "UPDATE saved_sites
                 SET name = ?2, root_url = ?3, registrable_domain = ?4, slug = ?5,
                     config_json = ?6, updated_at = ?7
                 WHERE site_id = ?1",
                params![
                    site_id,
                    validated.name,
                    validated.root_url,
                    validated.registrable_domain,
                    validated.slug,
                    config_json,
                    now
                ],
            )
            .map_err(storage_error)?;
            (site_id, created_at)
        }
        None => {
            let site_id = Uuid::now_v7().to_string();
            conn.execute(
                "INSERT INTO saved_sites
                     (site_id, name, root_url, registrable_domain, slug, config_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    site_id,
                    validated.name,
                    validated.root_url,
                    validated.registrable_domain,
                    validated.slug,
                    config_json,
                    now,
                    now
                ],
            )
            .map_err(storage_error)?;
            (site_id, now.to_owned())
        }
    };

    Ok(SiteSummary {
        site_id,
        name: validated.name,
        root_url: validated.root_url,
        registrable_domain: validated.registrable_domain,
        slug: validated.slug,
        per_site_concurrency: validated.config.per_site_concurrency,
        request_delay_ms: validated.config.request_delay_ms,
        max_depth: validated.config.max_depth,
        max_pages: validated.config.max_pages,
        url_include_patterns: validated.config.url_include_patterns,
        url_exclude_patterns: validated.config.url_exclude_patterns,
        respect_robots_txt: validated.config.respect_robots_txt,
        js_mode: validated.config.js_mode,
        save_raw_responses: validated.config.save_raw_responses,
        mirror_site: validated.config.mirror_site,
        browser_fallback_enabled: validated.config.browser_fallback_enabled,
        pattern_set_ids: validated.config.pattern_set_ids,
        created_at,
        updated_at: now.to_owned(),
    })
}

pub(crate) fn delete_site(conn: &Connection, site_id: &str) -> Result<(), CmdError> {
    let site_id = site_id.trim();
    if site_id.is_empty() {
        return Err(CmdError::validation("site_id", "site_id is required"));
    }
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM saved_sites WHERE site_id = ?1)",
            params![site_id],
            |row| row.get::<_, i64>(0),
        )
        .map(|value| value != 0)
        .map_err(storage_error)?;
    if !exists {
        return Err(site_not_found(site_id));
    }
    if has_non_terminal_run_for_site(conn, site_id)? {
        return Err(CmdError {
            code: "site_in_use".to_owned(),
            message: "Site cannot be deleted while a non-terminal run uses it".to_owned(),
            field: Some("site_id".to_owned()),
        });
    }
    conn.execute(
        "DELETE FROM saved_sites WHERE site_id = ?1",
        params![site_id],
    )
    .map_err(storage_error)?;
    Ok(())
}
