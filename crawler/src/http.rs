//! KTD4 HTTP client: manual redirects, retries, timeouts, header ceilings,
//! decompression, cookie jar, challenge signals, and a streamed body cap.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, Utc};
use reqwest::header::{HeaderMap, HeaderName, USER_AGENT as USER_AGENT_HEADER};
use url::Url;

use crate::config::{CrawlRunSpec, RunSecrets};
use crate::cookies::{RunCookieJar, build_cookie_jar};
use crate::error::CrawlError;
use crate::events::VerificationReason;
use crate::metrics::RunMetrics;
use crate::url_scope::normalize_root_url;

/// Fixed maximum decoded response body size (10 MiB).
pub const MAX_BODY_BYTES: usize = 10 * 1024 * 1024;
/// Maximum redirect hops followed for one page.
pub const MAX_REDIRECT_HOPS: usize = 10;
/// Maximum attempts for retryable failures.
pub const MAX_ATTEMPTS: u32 = 3;
/// Maximum honored `Retry-After` delay.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
/// Raised HTTP/1 header count limit.
pub const HTTP1_MAX_HEADERS: usize = 1024;
/// Default connect timeout.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default response headers timeout.
pub const DEFAULT_RESPONSE_HEADERS_TIMEOUT: Duration = Duration::from_secs(30);
/// Default idle timeout between body chunks.
pub const DEFAULT_BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Default total timeout for one HTTP attempt.
pub const DEFAULT_TOTAL_TIMEOUT: Duration = Duration::from_secs(120);

const CHALLENGE_PREFIX_LIMIT: usize = 64 * 1024;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

static TEST_HOST_OVERRIDES: OnceLock<RwLock<HashMap<String, SocketAddr>>> = OnceLock::new();

/// Register a loopback host override for fixture-server tests.
///
/// Only hosts explicitly registered here are overridden; production runs never
/// register any.
#[doc(hidden)]
pub fn register_test_host_override(host: &str, addr: SocketAddr) {
    let overrides = TEST_HOST_OVERRIDES.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(mut map) = overrides.write() {
        map.insert(host.trim().to_ascii_lowercase(), addr);
    }
}

/// Remove all fixture-server host overrides.
#[doc(hidden)]
pub fn clear_test_host_overrides() {
    if let Some(overrides) = TEST_HOST_OVERRIDES.get()
        && let Ok(mut map) = overrides.write()
    {
        map.clear();
    }
}

/// Build a no-proxy HTTP client honoring registered loopback fixture overrides.
#[doc(hidden)]
pub fn build_test_http_client() -> Result<reqwest::Client, CrawlError> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(USER_AGENT);
    if let Some(overrides) = TEST_HOST_OVERRIDES.get()
        && let Ok(map) = overrides.read()
    {
        for (host, addr) in map.iter() {
            builder = builder.resolve(host, *addr);
        }
    }
    builder.build().map_err(|error| CrawlError::Storage {
        path: None,
        message: format!("failed to build test HTTP client: {error}"),
    })
}

/// Per-attempt timeout configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpTimeouts {
    /// TCP/TLS connect timeout.
    pub connect: Duration,
    /// Time allowed until response headers arrive.
    pub response_headers: Duration,
    /// Idle time allowed between body chunks.
    pub body_idle: Duration,
    /// Total time allowed for one HTTP attempt.
    pub total: Duration,
}

impl Default for HttpTimeouts {
    fn default() -> Self {
        Self {
            connect: DEFAULT_CONNECT_TIMEOUT,
            response_headers: DEFAULT_RESPONSE_HEADERS_TIMEOUT,
            body_idle: DEFAULT_BODY_IDLE_TIMEOUT,
            total: DEFAULT_TOTAL_TIMEOUT,
        }
    }
}

/// Kind of timeout that ended an HTTP attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutKind {
    /// Connect phase timed out.
    Connect,
    /// Response headers timed out.
    ResponseHeaders,
    /// Body idle timeout elapsed between chunks.
    BodyIdle,
    /// Total request timeout elapsed.
    Total,
}

impl TimeoutKind {
    /// Short label for logs and errors.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect timeout",
            Self::ResponseHeaders => "response headers timeout",
            Self::BodyIdle => "body idle timeout",
            Self::Total => "total request timeout",
        }
    }
}

/// Classification of a retryable attempt failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryKind {
    /// Retryable HTTP status (408, 429, or 5xx).
    HttpStatus,
    /// Request timed out.
    Timeout(TimeoutKind),
    /// Network or transport error.
    Network,
    /// Response body was truncated.
    TruncatedBody,
}

impl RetryKind {
    /// Short label for logs and errors.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::HttpStatus => "retryable HTTP status".to_owned(),
            Self::Timeout(kind) => kind.as_str().to_owned(),
            Self::Network => "network error".to_owned(),
            Self::TruncatedBody => "truncated body".to_owned(),
        }
    }
}

/// Retryable attempt failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryableFailure {
    /// Failure classification.
    pub kind: RetryKind,
    /// HTTP status when a response was received.
    pub status: Option<u16>,
    /// Honored `Retry-After` delay when supplied and valid.
    pub retry_after: Option<Duration>,
    /// Secret-free error message.
    pub message: String,
}

impl RetryableFailure {
    /// Human-readable summary for logs and persisted errors.
    #[must_use]
    pub fn summary(&self) -> String {
        match self.status {
            Some(status) => format!("{} (HTTP {status})", self.kind.label()),
            None => self.kind.label(),
        }
    }
}

/// Non-retryable attempt failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchFailureKind {
    /// Decoded response body exceeded the 10 MiB cap.
    BodyTooLarge,
    /// Redirect Location could not be resolved.
    InvalidRedirect,
}

/// Non-retryable attempt failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchFailure {
    /// Failure classification.
    pub kind: FetchFailureKind,
    /// Secret-free error message.
    pub message: String,
}

/// Typed challenge signal for the session/verification flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChallengeSignal {
    /// HTTP status that triggered detection.
    pub status: u16,
    /// Challenge or login reason.
    pub reason: VerificationReason,
    /// Non-secret evidence description.
    pub evidence: String,
}

/// Final HTTP response captured for one hop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchResponse {
    /// Final status code.
    pub status: u16,
    /// Final URL for this response.
    pub url: Url,
    /// Response content type header.
    pub content_type: Option<String>,
    /// Decoded response body bytes.
    pub body: Vec<u8>,
}

impl FetchResponse {
    /// Decoded body size in bytes.
    #[must_use]
    pub fn body_size(&self) -> u64 {
        self.body.len() as u64
    }
}

/// Typed outcome of one HTTP request attempt (one redirect hop).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptOutcome {
    /// Final non-redirect HTTP response.
    Response(FetchResponse),
    /// Redirect response with a resolved target URL.
    Redirect {
        /// Redirect status code.
        status: u16,
        /// Resolved redirect target.
        target: Url,
    },
    /// Retryable failure (status, timeout, network, truncated body).
    Retryable(RetryableFailure),
    /// Challenge or login signal consumed by the session verification flow.
    Challenge(ChallengeSignal),
    /// Non-retryable failure.
    Failure(FetchFailure),
}

/// Per-run HTTP session with an isolated cookie jar.
pub struct HttpSession {
    client: reqwest::Client,
    timeouts: HttpTimeouts,
    max_body_bytes: usize,
    jar: Option<std::sync::Arc<RunCookieJar>>,
    metrics: std::sync::Arc<RunMetrics>,
}

impl HttpSession {
    /// Build a session with the contract default timeouts and body cap.
    pub fn new(spec: &CrawlRunSpec, secrets: &RunSecrets) -> Result<Self, CrawlError> {
        Self::new_with_metrics(spec, secrets, RunMetrics::new())
    }

    pub(crate) fn new_with_metrics(
        spec: &CrawlRunSpec,
        secrets: &RunSecrets,
        metrics: std::sync::Arc<RunMetrics>,
    ) -> Result<Self, CrawlError> {
        let start_url = normalize_root_url(&spec.root_url)?;
        Self::build(
            &start_url,
            secrets,
            HttpTimeouts::default(),
            MAX_BODY_BYTES,
            HTTP1_MAX_HEADERS,
            true,
            metrics,
        )
    }

    /// Build a session with custom timeouts (used by timeout tests).
    pub fn with_timeouts(
        spec: &CrawlRunSpec,
        secrets: &RunSecrets,
        timeouts: HttpTimeouts,
    ) -> Result<Self, CrawlError> {
        let start_url = normalize_root_url(&spec.root_url)?;
        Self::build(
            &start_url,
            secrets,
            timeouts,
            MAX_BODY_BYTES,
            HTTP1_MAX_HEADERS,
            true,
            RunMetrics::new(),
        )
    }

    /// Build a cookieless session for robots.txt fetches.
    pub fn for_robots(spec: &CrawlRunSpec) -> Result<Self, CrawlError> {
        Self::for_robots_with_timeouts(spec, HttpTimeouts::default())
    }

    /// Build a cookieless session for robots.txt fetches with custom timeouts.
    pub fn for_robots_with_timeouts(
        spec: &CrawlRunSpec,
        timeouts: HttpTimeouts,
    ) -> Result<Self, CrawlError> {
        Self::for_robots_with_metrics_and_timeouts(spec, timeouts, RunMetrics::new())
    }

    pub(crate) fn for_robots_with_metrics(
        spec: &CrawlRunSpec,
        metrics: std::sync::Arc<RunMetrics>,
    ) -> Result<Self, CrawlError> {
        Self::for_robots_with_metrics_and_timeouts(spec, HttpTimeouts::default(), metrics)
    }

    fn for_robots_with_metrics_and_timeouts(
        spec: &CrawlRunSpec,
        timeouts: HttpTimeouts,
        metrics: std::sync::Arc<RunMetrics>,
    ) -> Result<Self, CrawlError> {
        let start_url = normalize_root_url(&spec.root_url)?;
        Self::build(
            &start_url,
            &RunSecrets::default(),
            timeouts,
            MAX_BODY_BYTES,
            HTTP1_MAX_HEADERS,
            false,
            metrics,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        start_url: &Url,
        secrets: &RunSecrets,
        timeouts: HttpTimeouts,
        max_body_bytes: usize,
        http1_max_headers: usize,
        use_cookies: bool,
        metrics: std::sync::Arc<RunMetrics>,
    ) -> Result<Self, CrawlError> {
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .http1_max_headers(http1_max_headers)
            .connect_timeout(timeouts.connect);
        let jar = if use_cookies {
            let jar = build_cookie_jar(start_url, secrets);
            builder = builder.cookie_provider(std::sync::Arc::clone(&jar));
            Some(jar)
        } else {
            None
        };
        if let Some(overrides) = TEST_HOST_OVERRIDES.get()
            && let Ok(map) = overrides.read()
        {
            for (host, addr) in map.iter() {
                builder = builder.resolve(host, *addr);
            }
        }
        let client = builder.build().map_err(|error| CrawlError::Storage {
            path: None,
            message: format!("failed to build HTTP client: {error}"),
        })?;
        Ok(Self {
            client,
            timeouts,
            max_body_bytes,
            jar,
            metrics,
        })
    }

    /// Shared live telemetry for this session's run.
    pub(crate) fn metrics(&self) -> std::sync::Arc<RunMetrics> {
        std::sync::Arc::clone(&self.metrics)
    }

    /// Shared per-run cookie jar, when this session uses cookies.
    pub(crate) fn jar(&self) -> Option<&std::sync::Arc<RunCookieJar>> {
        self.jar.as_ref()
    }

    /// Restore the persisted browser user agent after resume.
    pub(crate) fn restore_user_agent(&self, user_agent: Option<&str>) {
        if let Some(jar) = &self.jar {
            jar.restore_user_agent(user_agent);
        }
    }

    /// Execute one HTTP request attempt without following redirects.
    pub async fn fetch_once(&self, url: &Url) -> AttemptOutcome {
        match tokio::time::timeout(
            self.timeouts.total,
            self.fetch_once_inner(url, BodyLimit::Cap),
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(_) => retry_timeout(TimeoutKind::Total, None, self.timeouts.total),
        }
    }

    /// Execute one request and keep at most `max_bytes` of the decoded body.
    ///
    /// Used for robots.txt, where RFC 9309 requires parsing at least the first
    /// 500 KiB rather than discarding oversized 2xx files as failures.
    pub async fn fetch_once_truncated(&self, url: &Url, max_bytes: usize) -> AttemptOutcome {
        match tokio::time::timeout(
            self.timeouts.total,
            self.fetch_once_inner(url, BodyLimit::Truncate(max_bytes)),
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(_) => retry_timeout(TimeoutKind::Total, None, self.timeouts.total),
        }
    }

    async fn fetch_once_inner(&self, url: &Url, body_limit: BodyLimit) -> AttemptOutcome {
        let mut request = self.client.get(url.clone());
        let user_agent = self
            .jar
            .as_ref()
            .and_then(|jar| jar.replay_user_agent())
            .unwrap_or_else(|| USER_AGENT.to_owned());
        let client_hints = self
            .jar
            .as_ref()
            .map(|jar| jar.client_hints())
            .unwrap_or_default();
        request = request.header(USER_AGENT_HEADER, user_agent.clone());
        for (name, value) in &client_hints {
            if let Ok(header_name) = HeaderName::from_bytes(name.as_bytes()) {
                request = request.header(header_name, value.as_str());
            }
        }
        let cookie_header_len = self
            .jar
            .as_ref()
            .and_then(|jar| reqwest::cookie::CookieStore::cookies(jar.as_ref(), url))
            .and_then(|value| value.to_str().ok().map(|text| text.len() as u64))
            .unwrap_or(0);
        self.metrics.add_uploaded(approximate_request_bytes(
            url,
            "GET",
            0,
            &user_agent,
            &client_hints,
            cookie_header_len,
        ));
        let _in_flight_guard = self.metrics.track_in_flight();
        let response =
            match tokio::time::timeout(self.timeouts.response_headers, request.send()).await {
                Err(_) => {
                    return retry_timeout(
                        TimeoutKind::ResponseHeaders,
                        None,
                        self.timeouts.response_headers,
                    );
                }
                Ok(Err(error)) => return classify_send_error(error),
                Ok(Ok(response)) => response,
            };

        let status = response.status().as_u16();
        let final_url = response.url().clone();
        let headers = response.headers().clone();
        let content_type = header_string(&headers, "content-type");
        let retry_after = header_string(&headers, "retry-after")
            .as_deref()
            .and_then(parse_retry_after);

        if status == 401 {
            let evidence = match self.read_prefix(response).await {
                PrefixRead::Prefix(bytes) => {
                    let text = String::from_utf8_lossy(&bytes);
                    match page_challenge_signal(&text) {
                        Some((_, marker)) => format!("status 401; page marker: {marker}"),
                        None => "status 401".to_owned(),
                    }
                }
                PrefixRead::Outcome(_) => "status 401".to_owned(),
            };
            return AttemptOutcome::Challenge(ChallengeSignal {
                status,
                reason: VerificationReason::Login,
                evidence,
            });
        }

        if is_redirect_status(status)
            && let Some(location) = header_string(&headers, "location")
        {
            return match final_url.join(&location) {
                Ok(target) => AttemptOutcome::Redirect { status, target },
                Err(_) => AttemptOutcome::Failure(FetchFailure {
                    kind: FetchFailureKind::InvalidRedirect,
                    message: format!("invalid redirect location from {final_url}"),
                }),
            };
        }

        if matches!(status, 403 | 429 | 503) {
            if let Some(evidence) = challenge_header_evidence(&headers) {
                return AttemptOutcome::Challenge(ChallengeSignal {
                    status,
                    reason: VerificationReason::Challenge,
                    evidence,
                });
            }
            if status == 403 {
                return match self.read_body(response, status, body_limit).await {
                    BodyRead::Complete(body) => {
                        let text = String::from_utf8_lossy(&body);
                        if let Some((reason, marker)) = page_challenge_signal(&text) {
                            AttemptOutcome::Challenge(ChallengeSignal {
                                status,
                                reason,
                                evidence: format!("body marker: {marker}"),
                            })
                        } else {
                            AttemptOutcome::Response(FetchResponse {
                                status,
                                url: final_url,
                                content_type,
                                body,
                            })
                        }
                    }
                    BodyRead::Outcome(outcome) => outcome,
                };
            }
            return match self.read_prefix(response).await {
                PrefixRead::Prefix(bytes) => {
                    let text = String::from_utf8_lossy(&bytes);
                    if let Some((reason, marker)) = page_challenge_signal(&text) {
                        AttemptOutcome::Challenge(ChallengeSignal {
                            status,
                            reason,
                            evidence: format!("body marker: {marker}"),
                        })
                    } else {
                        AttemptOutcome::Retryable(RetryableFailure {
                            kind: RetryKind::HttpStatus,
                            status: Some(status),
                            retry_after,
                            message: format!("HTTP {status}"),
                        })
                    }
                }
                PrefixRead::Outcome(outcome) => outcome,
            };
        }

        if is_retryable_status(status) {
            return AttemptOutcome::Retryable(RetryableFailure {
                kind: RetryKind::HttpStatus,
                status: Some(status),
                retry_after,
                message: format!("HTTP {status}"),
            });
        }

        match self.read_body(response, status, body_limit).await {
            BodyRead::Complete(body) => AttemptOutcome::Response(FetchResponse {
                status,
                url: final_url,
                content_type,
                body,
            }),
            BodyRead::Outcome(outcome) => outcome,
        }
    }

    async fn read_body(
        &self,
        mut response: reqwest::Response,
        status: u16,
        body_limit: BodyLimit,
    ) -> BodyRead {
        if matches!(body_limit, BodyLimit::Cap)
            && let Some(length) = response.content_length()
            && length > self.max_body_bytes as u64
        {
            return BodyRead::Outcome(AttemptOutcome::Failure(FetchFailure {
                kind: FetchFailureKind::BodyTooLarge,
                message: format!("response body exceeds {} bytes", self.max_body_bytes),
            }));
        }
        let mut body = Vec::new();
        loop {
            match tokio::time::timeout(self.timeouts.body_idle, response.chunk()).await {
                Err(_) => {
                    return BodyRead::Outcome(retry_timeout(
                        TimeoutKind::BodyIdle,
                        Some(status),
                        self.timeouts.body_idle,
                    ));
                }
                Ok(Err(error)) => {
                    return BodyRead::Outcome(classify_body_error(error, Some(status)));
                }
                Ok(Ok(None)) => break,
                Ok(Ok(Some(chunk))) => {
                    self.metrics.add_downloaded(chunk.len() as u64);
                    match body_limit {
                        BodyLimit::Cap => {
                            if body.len().saturating_add(chunk.len()) > self.max_body_bytes {
                                return BodyRead::Outcome(AttemptOutcome::Failure(FetchFailure {
                                    kind: FetchFailureKind::BodyTooLarge,
                                    message: format!(
                                        "response body exceeds {} bytes",
                                        self.max_body_bytes
                                    ),
                                }));
                            }
                            body.extend_from_slice(&chunk);
                        }
                        BodyLimit::Truncate(limit) => {
                            let limit = limit.min(self.max_body_bytes);
                            let remaining = limit.saturating_sub(body.len());
                            if remaining == 0 {
                                break;
                            }
                            let take = chunk.len().min(remaining);
                            body.extend_from_slice(&chunk[..take]);
                            if take < chunk.len() || body.len() >= limit {
                                break;
                            }
                        }
                    }
                }
            }
        }
        BodyRead::Complete(body)
    }

    async fn read_prefix(&self, mut response: reqwest::Response) -> PrefixRead {
        let mut prefix = Vec::new();
        while prefix.len() < CHALLENGE_PREFIX_LIMIT {
            match tokio::time::timeout(self.timeouts.body_idle, response.chunk()).await {
                Err(_) => {
                    return PrefixRead::Outcome(retry_timeout(
                        TimeoutKind::BodyIdle,
                        Some(response.status().as_u16()),
                        self.timeouts.body_idle,
                    ));
                }
                Ok(Err(error)) => {
                    return PrefixRead::Outcome(classify_body_error(
                        error,
                        Some(response.status().as_u16()),
                    ));
                }
                Ok(Ok(None)) => break,
                Ok(Ok(Some(chunk))) => {
                    self.metrics.add_downloaded(chunk.len() as u64);
                    let remaining = CHALLENGE_PREFIX_LIMIT - prefix.len();
                    let take = chunk.len().min(remaining);
                    prefix.extend_from_slice(&chunk[..take]);
                    if take < chunk.len() {
                        break;
                    }
                }
            }
        }
        PrefixRead::Prefix(prefix)
    }
}

#[derive(Debug, Clone, Copy)]
enum BodyLimit {
    Cap,
    Truncate(usize),
}

enum BodyRead {
    Complete(Vec<u8>),
    Outcome(AttemptOutcome),
}

enum PrefixRead {
    Prefix(Vec<u8>),
    Outcome(AttemptOutcome),
}

/// Whether a status is a redirect status with standard Location semantics.
#[must_use]
pub fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Whether a status is retryable according to KTD4.
#[must_use]
pub fn is_retryable_status(status: u16) -> bool {
    status == 408 || status == 429 || (500..=599).contains(&status)
}

/// Parse a `Retry-After` header value (seconds or HTTP-date), capped at 60 seconds.
#[must_use]
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let parsed = if let Ok(seconds) = value.parse::<u64>() {
        Duration::from_secs(seconds)
    } else {
        let target: Option<DateTime<Utc>> = DateTime::parse_from_rfc2822(value)
            .ok()
            .map(|date| date.with_timezone(&Utc))
            .or_else(|| {
                NaiveDateTime::parse_from_str(value, "%a, %d %b %Y %H:%M:%S GMT")
                    .ok()
                    .map(|naive| naive.and_utc())
            });
        let target = target?;
        let now = Utc::now();
        if target <= now {
            Duration::ZERO
        } else {
            (target - now).to_std().unwrap_or(Duration::ZERO)
        }
    };
    Some(parsed.min(MAX_RETRY_AFTER))
}

/// Jittered exponential backoff used when no `Retry-After` is supplied.
#[must_use]
pub fn jittered_backoff(attempt: u32, seed: u64) -> Duration {
    let exponent = attempt.saturating_sub(1).min(4);
    let base_ms = 100_u64.saturating_mul(1_u64 << exponent);
    let jitter_span = (base_ms / 2).max(1);
    let jitter = seed % jitter_span;
    Duration::from_millis(base_ms + jitter)
}

/// Approximate HTTP/1.1 request bytes for one outbound attempt: request line,
/// explicit User-Agent/client-hint/cookie headers, common default headers
/// (Host, Accept, Accept-Encoding, Connection), final CRLF, and body bytes.
/// HTTP/1.1 header name formatting uses lowercase approximate lengths; no
/// HTTP/2 header compression is modeled.
fn approximate_request_bytes(
    url: &Url,
    method: &str,
    body_len: usize,
    user_agent: &str,
    client_hints: &[(String, String)],
    cookie_header_len: u64,
) -> u64 {
    let path = url.path();
    let path = if path.is_empty() { "/" } else { path };
    let mut bytes = method.len()
        + 1
        + path.len()
        + url.query().map_or(0, |query| query.len() + 1)
        + " HTTP/1.1\r\n".len();
    bytes += "host: \r\n".len()
        + url.host_str().map_or(0, str::len)
        + url.port().map_or(0, |port| port.to_string().len() + 1);
    bytes += "user-agent: \r\n".len() + user_agent.len();
    for (name, value) in client_hints {
        bytes += name.len() + ": \r\n".len() + value.len();
    }
    if cookie_header_len > 0 {
        bytes += "cookie: \r\n".len() + cookie_header_len as usize;
    }
    bytes +=
        "accept: */*\r\naccept-encoding: gzip, br, deflate, zstd\r\nconnection: keep-alive\r\n"
            .len();
    bytes += 2 + body_len;
    bytes as u64
}

fn retry_timeout(kind: TimeoutKind, status: Option<u16>, timeout: Duration) -> AttemptOutcome {
    AttemptOutcome::Retryable(RetryableFailure {
        kind: RetryKind::Timeout(kind),
        status,
        retry_after: None,
        message: format!("{} after {} ms", kind.as_str(), timeout.as_millis()),
    })
}

fn classify_send_error(error: reqwest::Error) -> AttemptOutcome {
    let chain = error_chain_text(&error).to_ascii_lowercase();
    let kind = if error.is_timeout() {
        if error.is_connect() {
            RetryKind::Timeout(TimeoutKind::Connect)
        } else {
            RetryKind::Timeout(TimeoutKind::ResponseHeaders)
        }
    } else if looks_truncated(&error, &chain) {
        RetryKind::TruncatedBody
    } else {
        RetryKind::Network
    };
    AttemptOutcome::Retryable(RetryableFailure {
        kind,
        status: None,
        retry_after: None,
        message: error.to_string(),
    })
}

fn classify_body_error(error: reqwest::Error, status: Option<u16>) -> AttemptOutcome {
    let message = error.to_string();
    let chain = error_chain_text(&error).to_ascii_lowercase();
    let kind = if error.is_timeout() {
        RetryKind::Timeout(TimeoutKind::BodyIdle)
    } else if looks_truncated(&error, &chain) {
        RetryKind::TruncatedBody
    } else {
        RetryKind::Network
    };
    AttemptOutcome::Retryable(RetryableFailure {
        kind,
        status,
        retry_after: None,
        message,
    })
}

fn error_chain_text(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(current) = source {
        text.push(' ');
        text.push_str(&current.to_string());
        source = current.source();
    }
    text
}

fn looks_truncated(error: &reqwest::Error, chain_lower: &str) -> bool {
    error.is_body()
        || chain_lower.contains("end of file")
        || chain_lower.contains("unexpected eof")
        || chain_lower.contains("incomplete")
        || chain_lower.contains("early eof")
}

fn header_string(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn challenge_header_evidence(headers: &HeaderMap) -> Option<String> {
    if let Some(value) = headers.get("cf-mitigated") {
        let text = value.to_str().unwrap_or_default().to_ascii_lowercase();
        if text.contains("challenge") || text.contains("block") {
            return Some("challenge header: cf-mitigated".to_owned());
        }
    }
    for name in [
        "cf-challenge",
        "x-challenge",
        "cf-chl-bypass",
        "x-cf-challenge",
    ] {
        if headers.contains_key(name) {
            return Some(format!("challenge header: {name}"));
        }
    }
    None
}

const CHALLENGE_MARKERS: &[&str] = &[
    "just a moment",
    "checking your browser",
    "cf-chl",
    "challenge-platform",
    "captcha",
    "verify you are human",
    "__cf_chl",
    "attention required! | cloudflare",
    "cf-browser-verification",
    "enable javascript and cookies to continue",
    "please wait while we verify",
];

const LOGIN_MARKERS: &[&str] = &[
    "<title>sign in",
    "<title>log in",
    "<title>login",
    "type=\"password\"",
    "type='password'",
    "name=\"password\"",
    "name='password'",
    "id=\"password\"",
    "id='password'",
    "login required",
    "sign in to continue",
    "please sign in",
    "please log in",
    "authentication required",
    "enter your password",
];

/// Detect a page title/body challenge or login signal without status context.
pub(crate) fn page_challenge_signal(text: &str) -> Option<(VerificationReason, &'static str)> {
    let lower = text.to_ascii_lowercase();
    if let Some(marker) = CHALLENGE_MARKERS
        .iter()
        .copied()
        .find(|marker| lower.contains(marker))
    {
        return Some((VerificationReason::Challenge, marker));
    }
    LOGIN_MARKERS
        .iter()
        .copied()
        .find(|marker| lower.contains(marker))
        .map(|marker| (VerificationReason::Login, marker))
}

const STRONG_VISIBLE_CHALLENGE_MARKERS: &[&str] = &[
    "just a moment",
    "checking your browser",
    "checking if the site connection is secure",
    "cf-chl",
    "challenge-platform",
    "verify you are human",
    "__cf_chl",
    "attention required! | cloudflare",
    "cf-browser-verification",
    "enable javascript and cookies to continue",
    "please wait while we verify",
];

fn rendered_title(html: &str) -> String {
    let document = scraper::Html::parse_document(html);
    scraper::Selector::parse("title")
        .ok()
        .and_then(|selector| document.select(&selector).next())
        .map(|element| element.text().collect::<String>())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn sanitized_visible_challenge_marker(html: &str) -> Option<&'static str> {
    let title = rendered_title(html);
    let visible = crate::extract::html_visible_text(html).to_ascii_lowercase();
    STRONG_VISIBLE_CHALLENGE_MARKERS
        .iter()
        .copied()
        .find(|marker| title.contains(marker) || visible.contains(marker))
}

/// Detect a challenge/login response from a browser-only top-level navigation.
///
/// Status/mitigation headers guard challenge and login detection. Without a
/// challenge status or mitigation header, only sanitized visible text/title is
/// scanned for strong challenge signals; scripts, hidden forms, and ordinary
/// login modals on 2xx pages are not challenges.
pub(crate) fn detect_rendered_challenge(
    outcome: &crate::browser::RenderOutcome,
) -> Option<(VerificationReason, String)> {
    if let Some(header) = outcome
        .mitigation_header
        .as_deref()
        .map(str::trim)
        .filter(|header| !header.is_empty())
    {
        return Some((
            VerificationReason::Challenge,
            format!("challenge header: {header}"),
        ));
    }
    match outcome.http_status {
        Some(401) => return Some((VerificationReason::Login, "status 401".to_owned())),
        Some(status @ (403 | 429 | 503)) => {
            let evidence = sanitized_visible_challenge_marker(&outcome.dom)
                .map(|marker| format!("status {status}; visible page marker: {marker}"))
                .unwrap_or_else(|| format!("status {status}"));
            return Some((VerificationReason::Challenge, evidence));
        }
        _ => {}
    }
    sanitized_visible_challenge_marker(&outcome.dom).map(|marker| {
        (
            VerificationReason::Challenge,
            format!("visible page marker: {marker}"),
        )
    })
}

#[cfg(test)]
fn challenge_body_evidence(body: &[u8]) -> Option<&'static str> {
    let text = String::from_utf8_lossy(body);
    page_challenge_signal(&text).map(|(_, marker)| marker)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_seconds_are_capped_at_sixty() {
        assert_eq!(parse_retry_after("2"), Some(Duration::from_secs(2)));
        assert_eq!(parse_retry_after("120"), Some(Duration::from_secs(60)));
        assert_eq!(parse_retry_after("not a delay"), None);
        assert_eq!(parse_retry_after(""), None);
    }

    #[test]
    fn jittered_backoff_is_bounded_and_deterministic() {
        for attempt in 1..=3 {
            let first = jittered_backoff(attempt, 7);
            let second = jittered_backoff(attempt, 7);
            assert_eq!(first, second);
            let base = 100_u64 << (attempt - 1);
            assert!(first >= Duration::from_millis(base));
            assert!(first <= Duration::from_millis(base + base / 2));
        }
    }

    #[test]
    fn body_challenge_markers_are_detected() {
        assert_eq!(
            challenge_body_evidence(b"<title>Just a moment...</title>"),
            Some("just a moment")
        );
        assert_eq!(challenge_body_evidence(b"<html>normal</html>"), None);
    }

    fn rendered_outcome(dom: &str, status: Option<u16>) -> crate::browser::RenderOutcome {
        crate::browser::RenderOutcome {
            dom: dom.to_owned(),
            final_url: Url::parse("https://challenge.example.test/").expect("url"),
            top_level_blocked: false,
            http_status: status,
            mitigation_header: None,
        }
    }

    #[test]
    fn rendered_200_cloudflare_markers_are_detected_without_script_or_form_false_positives() {
        for dom in [
            "<html><head><title>Just a moment...</title></head><body></body></html>",
            "<html><head><title>Attention Required! | Cloudflare</title></head><body></body></html>",
            "<html><body><p>Verify you are human</p></body></html>",
            "<html><body><p>Checking if the site connection is secure</p></body></html>",
            "<html><body><p>__cf_chl_tk</p></body></html>",
            "<html><body><span>cf-chl</span></body></html>",
        ] {
            let outcome = rendered_outcome(dom, Some(200));
            let detected = detect_rendered_challenge(&outcome)
                .unwrap_or_else(|| panic!("expected rendered challenge for {dom}"));
            assert_eq!(detected.0, VerificationReason::Challenge, "{dom}");
            assert!(detected.1.contains("marker"), "{dom}: {}", detected.1);
        }

        for dom in [
            "<html><head><title>Welcome</title></head><body><p>Loaded normal content</p></body></html>",
            "<html><head><title>Sign in</title></head><body><form><input type=\"password\" name=\"password\"><button>Sign in to continue</button></form></body></html>",
            "<html><body><p>Normal page with inline login modal</p><div class=\"login-modal\"><form><input type=\"password\"></form></div><script>window.__cf_chl_tk = 'token'; grecaptcha.execute(); captchaChallenge();</script></body></html>",
        ] {
            let outcome = rendered_outcome(dom, Some(200));
            assert_eq!(
                detect_rendered_challenge(&outcome),
                None,
                "normal 200 page must not be treated as challenge: {dom}"
            );
        }
    }

    #[test]
    fn retryable_status_classifier_matches_contract() {
        assert!(is_retryable_status(408));
        assert!(is_retryable_status(429));
        assert!(is_retryable_status(500));
        assert!(is_retryable_status(503));
        assert!(!is_retryable_status(404));
        assert!(!is_retryable_status(200));
    }

    async fn spawn_stalled_server(response: Option<&'static str>) -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind local listener");
        let addr = listener.local_addr().expect("listener addr");
        tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut buffer = [0_u8; 1024];
            let _ = stream.read(&mut buffer).await;
            if let Some(response) = response {
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.flush().await;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        addr
    }

    #[tokio::test]
    async fn timeout_attempts_release_in_flight_and_keep_counted_bytes() {
        let addr = spawn_stalled_server(None).await;
        let root = format!("http://{addr}/");
        let spec: CrawlRunSpec = serde_json::from_value(serde_json::json!({
            "root_url": root,
            "js_mode": "never"
        }))
        .expect("spec");
        let metrics = RunMetrics::new();
        let session = HttpSession::new_with_metrics(
            &spec,
            &RunSecrets::default(),
            std::sync::Arc::clone(&metrics),
        )
        .expect("session");
        let session = HttpSession {
            timeouts: HttpTimeouts {
                connect: Duration::from_millis(500),
                response_headers: Duration::from_millis(100),
                body_idle: Duration::from_millis(500),
                total: Duration::from_secs(2),
            },
            ..session
        };
        let url = Url::parse(&root).expect("url");
        let outcome = session.fetch_once(&url).await;
        assert!(matches!(
            outcome,
            AttemptOutcome::Retryable(failure)
                if matches!(failure.kind, RetryKind::Timeout(TimeoutKind::ResponseHeaders))
        ));
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight_requests, 0);
        assert!(snapshot.uploaded_bytes > 0);
        assert_eq!(snapshot.downloaded_bytes, 0);

        let addr = spawn_stalled_server(Some(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n",
        ))
        .await;
        let root = format!("http://{addr}/stream");
        let spec: CrawlRunSpec = serde_json::from_value(serde_json::json!({
            "root_url": root,
            "js_mode": "never"
        }))
        .expect("stream spec");
        let metrics = RunMetrics::new();
        let session = HttpSession::new_with_metrics(
            &spec,
            &RunSecrets::default(),
            std::sync::Arc::clone(&metrics),
        )
        .expect("stream session");
        let session = HttpSession {
            timeouts: HttpTimeouts {
                connect: Duration::from_millis(500),
                response_headers: Duration::from_millis(500),
                body_idle: Duration::from_millis(500),
                total: Duration::from_millis(120),
            },
            ..session
        };
        let url = Url::parse(&root).expect("stream url");
        let outcome = session.fetch_once(&url).await;
        assert!(matches!(
            outcome,
            AttemptOutcome::Retryable(failure)
                if matches!(failure.kind, RetryKind::Timeout(TimeoutKind::Total))
        ));
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.in_flight_requests, 0);
        assert!(snapshot.uploaded_bytes > 0);
        assert!(
            snapshot.downloaded_bytes <= 5,
            "only chunks actually received before cancellation are counted, got {}",
            snapshot.downloaded_bytes
        );
    }
}
