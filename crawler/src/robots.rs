//! RFC 9309 robots.txt policy backed by the pinned `robotxt` parser.
//!
//! Evaluation of maintained crates against the U4 parser table selected
//! `robotxt 0.7.0`: `fast-robots 0.1.6` failed BOM handling and percent
//! normalization, and `texting_robots 0.2.2` failed percent normalization.

use std::time::Duration;

use url::Url;

use crate::clock::now_timestamp;
use crate::config::CrawlRunSpec;
use crate::error::CrawlError;
use crate::gate::RequestGate;
use crate::http::{AttemptOutcome, HttpSession, MAX_RETRY_AFTER, jittered_backoff};
use crate::metrics::RunMetrics;
use crate::run::OriginPacer;
use crate::store::Store;
use crate::store::queries::{CachedRobots, RobotsOutcome};
use crate::url_scope::{ScopeInfo, is_in_scope, normalize_root_url, resolve_scope_for_url};

/// Product token used to select named robots groups.
pub const PRODUCT_TOKEN: &str = "MultiCrawler";
/// Maximum robots.txt redirect hops followed.
pub const MAX_ROBOTS_REDIRECTS: usize = 5;
/// Maximum attempts for a retryable robots.txt failure.
pub const MAX_ROBOTS_ATTEMPTS: u32 = 3;
/// Maximum robots.txt body prefix parsed; RFC 9309 requires at least 500 KiB.
pub const ROBOTS_BODY_LIMIT: usize = 512 * 1024;

/// Parsed robots policy for one origin.
#[derive(Debug, Clone)]
pub struct RobotsRules {
    robots: robotxt::Robots,
    outcome: RobotsOutcome,
    crawl_delay: Option<Duration>,
    raw_body: Option<String>,
}

impl RobotsRules {
    /// Parse rules from a UTF-8 robots.txt body for the `MultiCrawler` token.
    #[must_use]
    pub fn from_body(body: &str) -> Self {
        Self::from_body_bytes(body.as_bytes())
    }

    /// Parse rules from raw robots.txt bytes for the `MultiCrawler` token.
    #[must_use]
    pub fn from_body_bytes(body: &[u8]) -> Self {
        let robots = robotxt::Robots::parse(body, robotxt::Agent::Exact(PRODUCT_TOKEN));
        let crawl_delay = robots.crawl_delay();
        Self {
            robots,
            outcome: RobotsOutcome::Rules,
            crawl_delay,
            raw_body: Some(String::from_utf8_lossy(body).into_owned()),
        }
    }

    /// Rules that allow every URL.
    #[must_use]
    pub fn allow_all() -> Self {
        Self {
            robots: robotxt::Robots::allow_all(),
            outcome: RobotsOutcome::AllowAll,
            crawl_delay: None,
            raw_body: None,
        }
    }

    /// Rules that disallow every URL except `/robots.txt`.
    #[must_use]
    pub fn disallow_all() -> Self {
        Self {
            robots: robotxt::Robots::disallow_all(),
            outcome: RobotsOutcome::DisallowAll,
            crawl_delay: None,
            raw_body: None,
        }
    }

    /// Reconstruct rules from a cached database row.
    #[must_use]
    pub fn from_cached(cached: &CachedRobots) -> Self {
        match cached.outcome {
            RobotsOutcome::Rules => {
                let mut rules = Self::from_body(cached.body.as_deref().unwrap_or(""));
                if let Some(delay_ms) = cached.crawl_delay_ms
                    && rules.crawl_delay.is_none()
                {
                    rules.crawl_delay = Some(Duration::from_millis(delay_ms));
                }
                rules
            }
            RobotsOutcome::AllowAll => Self::allow_all(),
            RobotsOutcome::DisallowAll => Self::disallow_all(),
        }
    }

    /// Convert to a cache row for `origin`.
    #[must_use]
    pub fn to_cached(&self, origin: &str, fetched_at: String) -> CachedRobots {
        CachedRobots {
            origin: origin.to_owned(),
            outcome: self.outcome,
            body: self.raw_body.clone(),
            crawl_delay_ms: self
                .crawl_delay
                .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64),
            fetched_at,
        }
    }

    /// Whether the URL (path plus query) may be fetched.
    #[must_use]
    pub fn is_allowed(&self, url: &Url) -> bool {
        self.robots.is_url_allowed(url)
    }

    /// Whether a relative path (including an optional query) may be fetched.
    #[must_use]
    pub fn is_allowed_path(&self, path: &str) -> bool {
        self.robots.is_allowed(path)
    }

    /// Effective Crawl-delay from the matching groups, unclamped.
    #[must_use]
    pub fn crawl_delay(&self) -> Option<Duration> {
        self.crawl_delay
    }

    /// Cached outcome kind.
    #[must_use]
    pub fn outcome(&self) -> RobotsOutcome {
        self.outcome
    }
}

/// Rules cache and cookieless fetcher for one run.
pub struct RobotsLoader {
    session: HttpSession,
    scope_info: Option<ScopeInfo>,
}

impl RobotsLoader {
    /// Construct a loader with default timeouts, no browser cookies, and the
    /// run's scope so robots redirects cannot leave the registrable domain.
    pub fn new(spec: &CrawlRunSpec) -> Result<Self, CrawlError> {
        Self::new_with_metrics(spec, RunMetrics::new())
    }

    /// Construct a loader whose robots fetches contribute to `metrics`.
    pub(crate) fn new_with_metrics(
        spec: &CrawlRunSpec,
        metrics: std::sync::Arc<RunMetrics>,
    ) -> Result<Self, CrawlError> {
        let root = normalize_root_url(&spec.root_url)?;
        let scope_info = resolve_scope_for_url(&root)?;
        Ok(Self {
            session: HttpSession::for_robots_with_metrics(spec, metrics)?,
            scope_info: Some(scope_info),
        })
    }

    /// Construct a loader around an existing cookieless HTTP session.
    pub fn with_session(session: HttpSession) -> Self {
        Self {
            session,
            scope_info: None,
        }
    }

    /// Return rules for the URL's origin, fetching and caching them when absent.
    pub async fn rules_for(
        &self,
        url: &Url,
        store: &Store,
        gate: &RequestGate,
    ) -> Result<RobotsRules, CrawlError> {
        self.rules_for_inner(url, store, Some(gate), None).await
    }

    /// Fetch rules while honoring the run's per-origin pacing clock.
    pub(crate) async fn rules_for_paced(
        &self,
        url: &Url,
        store: &Store,
        gate: &RequestGate,
        pacer: &OriginPacer,
        request_delay_ms: u64,
    ) -> Result<RobotsRules, CrawlError> {
        self.rules_for_inner(
            url,
            store,
            Some(gate),
            Some((pacer, Duration::from_millis(request_delay_ms))),
        )
        .await
    }

    /// Fetch rules during an active browser render that already holds one
    /// global request slot; skips acquiring a second global permit while
    /// preserving per-origin pacing.
    pub(crate) async fn rules_for_render_paced(
        &self,
        url: &Url,
        store: &Store,
        pacer: &OriginPacer,
        request_delay_ms: u64,
    ) -> Result<RobotsRules, CrawlError> {
        self.rules_for_inner(
            url,
            store,
            None,
            Some((pacer, Duration::from_millis(request_delay_ms))),
        )
        .await
    }

    async fn rules_for_inner(
        &self,
        url: &Url,
        store: &Store,
        gate: Option<&RequestGate>,
        pacing: Option<(&OriginPacer, Duration)>,
    ) -> Result<RobotsRules, CrawlError> {
        let origin = origin_key(url);
        if let Some(cached) = store.cached_robots(&origin)? {
            return Ok(RobotsRules::from_cached(&cached));
        }
        let robots_url = Url::parse(&format!("{origin}/robots.txt")).map_err(|error| {
            CrawlError::InvalidConfig {
                field: "url".to_owned(),
                message: format!("invalid robots.txt URL for origin {origin}: {error}"),
            }
        })?;
        let mut current_url = robots_url;
        let mut redirects_followed = 0_usize;
        let rules = loop {
            match self.fetch_hop(&current_url, gate, pacing).await? {
                HopOutcome::Redirect(target) => {
                    if redirects_followed >= MAX_ROBOTS_REDIRECTS {
                        break RobotsRules::allow_all();
                    }
                    if let Some(scope_info) = &self.scope_info
                        && !is_in_scope(scope_info, &target)
                    {
                        // External targets are never fetched; treat the
                        // out-of-scope robots redirect as unavailable.
                        break RobotsRules::allow_all();
                    }
                    redirects_followed += 1;
                    current_url = target;
                }
                HopOutcome::Rules(body) => break RobotsRules::from_body_bytes(&body),
                HopOutcome::Unavailable => break RobotsRules::allow_all(),
                HopOutcome::Unreachable => break RobotsRules::disallow_all(),
            }
        };
        let cached = rules.to_cached(&origin, now_timestamp());
        store.cache_robots(cached).await?;
        Ok(rules)
    }

    async fn fetch_hop(
        &self,
        url: &Url,
        gate: Option<&RequestGate>,
        pacing: Option<(&OriginPacer, Duration)>,
    ) -> Result<HopOutcome, CrawlError> {
        let mut attempts = 0_u32;
        loop {
            attempts += 1;
            let origin = origin_key(url);
            let permit = loop {
                if let Some((pacer, delay)) = pacing {
                    pacer.wait_until_due_uncontrolled(&origin, delay).await;
                }
                let permit = match gate {
                    Some(gate) => Some(gate.acquire().await),
                    None => None,
                };
                if let Some((pacer, delay)) = pacing
                    && let Some(remaining) = pacer.try_reserve(&origin, delay)
                {
                    drop(permit);
                    let sleep_for = remaining
                        .min(Duration::from_millis(25))
                        .max(Duration::from_millis(1));
                    tokio::time::sleep(sleep_for).await;
                    continue;
                }
                break permit;
            };
            let outcome = self
                .session
                .fetch_once_truncated(url, ROBOTS_BODY_LIMIT)
                .await;
            drop(permit);
            match outcome {
                AttemptOutcome::Response(response) => {
                    if (200..300).contains(&response.status) {
                        return Ok(HopOutcome::Rules(response.body));
                    }
                    if response.status == 429 || (500..600).contains(&response.status) {
                        if attempts >= MAX_ROBOTS_ATTEMPTS {
                            return Ok(HopOutcome::Unreachable);
                        }
                        let delay = jittered_backoff(attempts, seed(url, attempts));
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    return Ok(HopOutcome::Unavailable);
                }
                AttemptOutcome::Redirect { target, .. } => return Ok(HopOutcome::Redirect(target)),
                AttemptOutcome::Retryable(failure) => {
                    // RFC 9309/KTD8: 4xx except 429 is unavailable (allow all);
                    // 408 in particular must not be retried into unreachable.
                    if failure
                        .status
                        .is_some_and(|status| (400..500).contains(&status) && status != 429)
                    {
                        return Ok(HopOutcome::Unavailable);
                    }
                    if attempts >= MAX_ROBOTS_ATTEMPTS {
                        return Ok(HopOutcome::Unreachable);
                    }
                    let delay = failure
                        .retry_after
                        .unwrap_or_else(|| jittered_backoff(attempts, seed(url, attempts)))
                        .min(MAX_RETRY_AFTER);
                    tokio::time::sleep(delay).await;
                }
                AttemptOutcome::Challenge(signal) => {
                    if signal.status == 429 || (500..600).contains(&signal.status) {
                        if attempts >= MAX_ROBOTS_ATTEMPTS {
                            return Ok(HopOutcome::Unreachable);
                        }
                        let delay = jittered_backoff(attempts, seed(url, attempts));
                        tokio::time::sleep(delay).await;
                    } else {
                        return Ok(HopOutcome::Unavailable);
                    }
                }
                AttemptOutcome::Failure(_) => return Ok(HopOutcome::Unavailable),
            }
        }
    }
}

/// Origin key `scheme://host[:port]` used for robots caching and pacing.
#[must_use]
pub fn origin_key(url: &Url) -> String {
    url.origin().ascii_serialization()
}

enum HopOutcome {
    Rules(Vec<u8>),
    Redirect(Url),
    Unavailable,
    Unreachable,
}

fn seed(url: &Url, attempt: u32) -> u64 {
    let mut seed = 0xcbf2_9ce4_8422_2325_u64;
    for byte in url.as_str().bytes() {
        seed ^= u64::from(byte);
        seed = seed.wrapping_mul(0x0000_0100_0000_01b3);
    }
    seed ^ u64::from(attempt)
}
