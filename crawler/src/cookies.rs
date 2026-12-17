//! Per-run cookie bridge, RFC 6265 matching helpers, harvested-session TTL,
//! and secret-safe log redaction.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use reqwest::header::HeaderValue;
use reqwest_cookie_store::CookieStoreRwLock;
use url::Url;

use crate::browser::session::{BrowserCookie, SessionSnapshot};
use crate::config::RunSecrets;
use crate::url_scope::scope_host_key;

const REDACTED: &str = "[REDACTED]";

/// Harvested browser sessions are trusted for HTTP replay for at most 15 minutes.
pub const SESSION_SNAPSHOT_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Clone)]
struct ImportedCookie {
    host: String,
    secure_only: bool,
    pairs: Vec<(String, String)>,
    raw_fallback: Option<String>,
}

impl fmt::Debug for ImportedCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImportedCookie")
            .field("host", &self.host)
            .field("secure_only", &self.secure_only)
            .field("cookie_count", &self.pairs.len())
            .field("has_raw_fallback", &self.raw_fallback.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, Default)]
struct SessionProfile {
    user_agent: Option<String>,
    client_hints: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HarvestedCookieStamp {
    name: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
}

impl HarvestedCookieStamp {
    fn from_cookie(cookie: &BrowserCookie) -> Self {
        let path = if cookie.path.starts_with('/') {
            cookie.path.clone()
        } else {
            "/".to_owned()
        };
        Self {
            name: cookie.name.clone(),
            domain: cookie
                .domain
                .trim()
                .trim_start_matches('.')
                .trim_matches(|character| character == '[' || character == ']')
                .to_ascii_lowercase(),
            host_only: cookie.host_only,
            path,
            secure: cookie.secure,
        }
    }

    fn matches_url(&self, url: &Url) -> bool {
        let Some(request_host) = url.host_str() else {
            return false;
        };
        let request_host = request_host
            .trim_matches(|character| character == '[' || character == ']')
            .to_ascii_lowercase();
        let host_matches = if self.host_only {
            request_host == self.domain
        } else {
            request_host == self.domain
                || (request_host.len() > self.domain.len()
                    && request_host.ends_with(&self.domain)
                    && request_host.as_bytes()[request_host.len() - self.domain.len() - 1] == b'.')
        };
        if !host_matches {
            return false;
        }
        if self.secure && url.scheme() != "https" {
            return false;
        }
        let request_path = url.path();
        request_path == self.path
            || (request_path.starts_with(&self.path)
                && (self.path.ends_with('/')
                    || request_path.as_bytes().get(self.path.len()) == Some(&b'/')))
    }
}

/// Secret redaction rules split into globally unique tokens/values and short
/// values scrubbed only in cookie/header/secret contexts.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct CookieRedaction {
    pub(crate) global: Vec<String>,
    pub(crate) short: Vec<String>,
}

impl CookieRedaction {
    fn finish(mut self) -> Self {
        self.global
            .sort_by_key(|value| std::cmp::Reverse(value.len()));
        self.global.dedup();
        self.short
            .sort_by_key(|value| std::cmp::Reverse(value.len()));
        self.short.dedup();
        self
    }
}

/// Per-run cookie jar combining RFC 6265 response cookies, harvested CDP
/// cookies, and an optional host-only imported Cookie header.
///
/// Debug output never prints cookie values.
pub(crate) struct RunCookieJar {
    jar: CookieStoreRwLock,
    imported: Option<ImportedCookie>,
    harvested_cookies: RwLock<Vec<HarvestedCookieStamp>>,
    harvest_times: RwLock<HashMap<String, DateTime<Utc>>>,
    profile: RwLock<SessionProfile>,
}

impl fmt::Debug for RunCookieJar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunCookieJar")
            .field("imported_cookie_header", &self.imported.is_some())
            .field(
                "harvested_cookie_names",
                &self
                    .harvested_cookies
                    .read()
                    .map(|cookies| cookies.len())
                    .unwrap_or(0),
            )
            .finish_non_exhaustive()
    }
}

impl RunCookieJar {
    pub(crate) fn new(start_url: &Url, secrets: &RunSecrets) -> Self {
        let host = scope_host_key(start_url.host_str().unwrap_or_default());
        let secure_only = start_url.scheme() == "https";
        let imported = secrets
            .imported_cookie_header
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|header| {
                let pairs: Vec<(String, String)> = header
                    .split(';')
                    .filter_map(|part| {
                        let (name, value) = part.trim().split_once('=')?;
                        let name = name.trim();
                        if name.is_empty() {
                            return None;
                        }
                        Some((name.to_owned(), value.trim().to_owned()))
                    })
                    .collect();
                let raw_fallback = if pairs.is_empty() {
                    Some(header.to_owned())
                } else {
                    None
                };
                ImportedCookie {
                    host: host.clone(),
                    secure_only,
                    pairs,
                    raw_fallback,
                }
            });
        Self {
            jar: CookieStoreRwLock::default(),
            imported,
            harvested_cookies: RwLock::new(Vec::new()),
            harvest_times: RwLock::new(HashMap::new()),
            profile: RwLock::new(SessionProfile::default()),
        }
    }

    fn imported_cookies_for(&self, url: &Url) -> Option<&ImportedCookie> {
        let imported = self.imported.as_ref()?;
        let host_matches = url
            .host_str()
            .map(scope_host_key)
            .is_some_and(|host| host == imported.host);
        if !host_matches {
            return None;
        }
        if imported.secure_only && url.scheme() != "https" {
            return None;
        }
        Some(imported)
    }

    /// Replace the HTTP cookie jar with a fresh browser-harvested snapshot.
    ///
    /// Returns secret values that must be added to log/error redaction.
    pub(crate) fn apply_harvest(
        &self,
        origin: &str,
        snapshot: &SessionSnapshot,
        now: DateTime<Utc>,
    ) -> CookieRedaction {
        let mut stamps = Vec::new();
        {
            let mut store = self
                .jar
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            store.clear();
            for cookie in &snapshot.cookies {
                if let Some(line) = cookie_set_cookie_line(cookie)
                    && let Some(request_url) = cookie_request_url(cookie)
                    && store.parse(&line, &request_url).is_ok()
                {
                    stamps.push(HarvestedCookieStamp::from_cookie(cookie));
                }
            }
        }
        if let Ok(mut cookies) = self.harvested_cookies.write() {
            *cookies = stamps;
        }
        if let Ok(mut times) = self.harvest_times.write() {
            times.insert(origin.to_owned(), now);
        }
        if let Ok(mut profile) = self.profile.write() {
            if let Some(user_agent) = snapshot
                .user_agent
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                profile.user_agent = Some(user_agent.to_owned());
            }
            if !snapshot.client_hints.is_empty() {
                profile.client_hints = snapshot.client_hints.clone();
            }
        }
        harvested_redaction(&snapshot.cookies)
    }

    /// Whether the harvested browser snapshot for `origin` has lapsed.
    pub(crate) fn needs_ttl_refresh(&self, origin: &str, now: DateTime<Utc>) -> bool {
        let Ok(times) = self.harvest_times.read() else {
            return false;
        };
        let Some(harvested_at) = times.get(origin) else {
            return false;
        };
        let ttl = chrono::Duration::from_std(SESSION_SNAPSHOT_TTL)
            .unwrap_or_else(|_| chrono::Duration::minutes(15));
        now >= *harvested_at + ttl
    }

    /// Mark a TTL refresh timestamp without changing cookies (used when a
    /// headless refresh is unavailable, preventing per-request retry storms).
    pub(crate) fn defer_ttl_refresh(&self, origin: &str, now: DateTime<Utc>) {
        if let Ok(mut times) = self.harvest_times.write() {
            times.insert(origin.to_owned(), now);
        }
    }

    /// Mark an origin's harvested snapshot as immediately TTL-expired so the
    /// next request retries a profile harvest instead of never refreshing.
    pub(crate) fn mark_ttl_due(&self, origin: &str, now: DateTime<Utc>) {
        let ttl = chrono::Duration::from_std(SESSION_SNAPSHOT_TTL)
            .unwrap_or_else(|_| chrono::Duration::minutes(15));
        if let Ok(mut times) = self.harvest_times.write() {
            times.insert(origin.to_owned(), now - ttl - chrono::Duration::seconds(1));
        }
    }

    pub(crate) fn replay_user_agent(&self) -> Option<String> {
        self.profile.read().ok().and_then(|p| p.user_agent.clone())
    }

    /// Restore a secret-free persisted browser user agent after resume when a
    /// profile re-harvest is unavailable.
    pub(crate) fn restore_user_agent(&self, user_agent: Option<&str>) {
        let Some(user_agent) = user_agent.map(str::trim).filter(|value| !value.is_empty()) else {
            return;
        };
        if let Ok(mut profile) = self.profile.write() {
            profile.user_agent = Some(user_agent.to_owned());
        }
    }

    pub(crate) fn client_hints(&self) -> Vec<(String, String)> {
        self.profile
            .read()
            .map(|profile| profile.client_hints.clone())
            .unwrap_or_default()
    }

    fn header_for(&self, url: &Url) -> Option<HeaderValue> {
        let imported = self.imported_cookies_for(url);
        let mut jar_pairs: Vec<(String, String, usize)> = {
            let store = self
                .jar
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut matched: Vec<_> = store.matches(url).into_iter().collect();
            // `cookie_store`/`preserve_order` yields creation order; a stable
            // sort by path length keeps RFC 6265 longer-path-first while
            // preserving creation order for equal path lengths.
            matched.sort_by_key(|cookie| std::cmp::Reverse(cookie.path.len()));
            matched
                .into_iter()
                .map(|cookie| {
                    (
                        cookie.name().to_owned(),
                        cookie.value().to_owned(),
                        cookie.path.len(),
                    )
                })
                .collect()
        };
        let harvested_cookies = self
            .harvested_cookies
            .read()
            .map(|cookies| cookies.clone())
            .unwrap_or_default();
        let is_harvested_for_url = |name: &str| {
            harvested_cookies
                .iter()
                .any(|stamp| stamp.name == name && stamp.matches_url(url))
        };
        if let Some(imported) = imported {
            if let Some(raw) = &imported.raw_fallback {
                return HeaderValue::from_str(raw).ok();
            }
            for pair in &mut jar_pairs {
                if is_harvested_for_url(&pair.0) {
                    continue;
                }
                if let Some((_, value)) = imported
                    .pairs
                    .iter()
                    .rev()
                    .find(|(name, _)| name == &pair.0)
                {
                    pair.1 = value.clone();
                }
            }
            for (name, value) in &imported.pairs {
                if is_harvested_for_url(name) {
                    continue;
                }
                if !jar_pairs.iter().any(|(existing, _, _)| existing == name) {
                    jar_pairs.push((name.clone(), value.clone(), 1));
                }
            }
        }
        if jar_pairs.is_empty() {
            return None;
        }
        let combined = jar_pairs
            .into_iter()
            .map(|(name, value, _)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        HeaderValue::from_str(&combined).ok()
    }
}

impl reqwest::cookie::CookieStore for RunCookieJar {
    fn set_cookies(&self, cookie_headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        self.jar.set_cookies(cookie_headers, url);
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        self.header_for(url)
    }
}

fn cookie_set_cookie_line(cookie: &BrowserCookie) -> Option<String> {
    if cookie.name.trim().is_empty() {
        return None;
    }
    let mut line = format!("{}={}", cookie.name.trim(), cookie.value);
    if !cookie.host_only && !cookie.domain.is_empty() {
        line.push_str("; Domain=");
        line.push_str(cookie.domain.trim_start_matches('.'));
    }
    let path = if cookie.path.starts_with('/') {
        cookie.path.as_str()
    } else {
        "/"
    };
    line.push_str("; Path=");
    line.push_str(path);
    if let Some(expires) = cookie.expires_unix
        && let Some(datetime) = Utc.timestamp_opt(expires, 0).single()
    {
        line.push_str("; Expires=");
        line.push_str(&datetime.format("%a, %d %b %Y %H:%M:%S GMT").to_string());
    }
    if cookie.secure {
        line.push_str("; Secure");
    }
    if cookie.http_only {
        line.push_str("; HttpOnly");
    }
    Some(line)
}

fn cookie_request_url(cookie: &BrowserCookie) -> Option<Url> {
    let domain = cookie.domain.trim().trim_start_matches('.');
    let host = if domain.contains(':') && !domain.starts_with('[') {
        format!("[{domain}]")
    } else {
        domain.to_owned()
    };
    let path = if cookie.path.starts_with('/') {
        cookie.path.as_str()
    } else {
        "/"
    };
    Url::parse(&format!("https://{host}{path}")).ok()
}

/// Build the per-run jar for a start URL and in-memory secrets.
pub(crate) fn build_cookie_jar(start_url: &Url, secrets: &RunSecrets) -> Arc<RunCookieJar> {
    Arc::new(RunCookieJar::new(start_url, secrets))
}

/// Build redaction rules for the imported Cookie header secret.
pub(crate) fn secret_redaction(secrets: &RunSecrets) -> CookieRedaction {
    let Some(header) = secrets.imported_cookie_header.as_deref() else {
        return CookieRedaction::default();
    };
    let header = header.trim();
    if header.is_empty() {
        return CookieRedaction::default();
    }
    let mut redaction = CookieRedaction {
        global: vec![header.to_owned()],
        short: Vec::new(),
    };
    for part in header.split(';') {
        if let Some((name, value)) = part.trim().split_once('=') {
            add_pair_redaction(&mut redaction, name.trim(), value.trim());
        }
    }
    redaction.finish()
}

/// Build redaction rules for harvested browser cookies.
pub(crate) fn harvested_redaction(cookies: &[BrowserCookie]) -> CookieRedaction {
    let mut redaction = CookieRedaction::default();
    for cookie in cookies {
        add_pair_redaction(&mut redaction, cookie.name.trim(), cookie.value.trim());
    }
    redaction.finish()
}

fn add_pair_redaction(redaction: &mut CookieRedaction, name: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    if !name.is_empty() {
        redaction.global.push(format!("{name}={value}"));
    }
    if value.len() >= 4 {
        redaction.global.push(value.to_owned());
    } else {
        redaction.short.push(value.to_owned());
    }
}

/// Redact global secrets everywhere, header lines from the header marker, and
/// short secrets only in cookie/header/secret contexts.
pub(crate) fn redact_sensitive_text_with_short(
    message: &str,
    values: &[String],
    short_values: &[String],
) -> String {
    let mut redacted = message.to_owned();
    let mut ordered: Vec<&String> = values.iter().collect();
    ordered.sort_by_key(|value| std::cmp::Reverse(value.len()));
    for value in ordered {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            redacted = redacted.replace(trimmed, REDACTED);
        }
    }
    let short_values: Vec<&str> = short_values
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .collect();
    redacted
        .split('\n')
        .map(|line| {
            let mut line = redact_header_line(line);
            if !short_values.is_empty() && is_secret_context_line(&line) {
                for short_value in &short_values {
                    line = replace_bounded(&line, short_value, REDACTED);
                }
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_secret_context_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "cookie",
        "authorization",
        "secret",
        "token",
        "session",
        "credential",
        "password",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn replace_bounded(text: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return text.to_owned();
    }
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0_usize;
    while cursor < text.len() {
        let Some(relative) = text[cursor..].find(needle) else {
            output.push_str(&text[cursor..]);
            break;
        };
        let start = cursor + relative;
        let end = start + needle.len();
        let before_ok = text[..start]
            .chars()
            .next_back()
            .is_none_or(|character| !(character.is_ascii_alphanumeric() || character == '_'));
        let after_ok = text[end..]
            .chars()
            .next()
            .is_none_or(|character| !(character.is_ascii_alphanumeric() || character == '_'));
        if before_ok && after_ok {
            output.push_str(&text[cursor..start]);
            output.push_str(replacement);
            cursor = end;
        } else {
            output.push_str(&text[cursor..end]);
            cursor = end;
        }
    }
    output
}

fn redact_header_line(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    for marker in ["set-cookie:", "cookie:", "authorization:"] {
        if let Some(position) = lower.find(marker) {
            let colon = position + marker.len();
            return format!("{} {REDACTED}", line[..colon].trim_end());
        }
    }
    line.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::session::BrowserCookie;

    fn cookie(
        name: &str,
        value: &str,
        domain: &str,
        host_only: bool,
        path: &str,
        secure: bool,
        http_only: bool,
    ) -> BrowserCookie {
        BrowserCookie {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: domain.to_owned(),
            host_only,
            path: path.to_owned(),
            expires_unix: None,
            secure,
            http_only,
        }
    }

    fn header(jar: &RunCookieJar, url: &str) -> Option<String> {
        reqwest::cookie::CookieStore::cookies(jar, &Url::parse(url).unwrap())
            .and_then(|value| value.to_str().ok().map(str::to_owned))
    }

    #[test]
    fn host_only_and_domain_cookies_match_per_rfc6265() {
        let jar = RunCookieJar::new(
            &Url::parse("https://app.example.test/").unwrap(),
            &RunSecrets::default(),
        );
        jar.apply_harvest(
            "https://app.example.test",
            &SessionSnapshot {
                cookies: vec![
                    cookie("host", "h", "app.example.test", true, "/", false, false),
                    cookie("domain", "d", "example.test", false, "/", false, false),
                ],
                ..SessionSnapshot::default()
            },
            Utc::now(),
        );
        let app = header(&jar, "https://app.example.test/").unwrap();
        assert!(app.contains("host=h"));
        assert!(app.contains("domain=d"));
        let sub = header(&jar, "https://sub.app.example.test/").unwrap();
        assert!(
            !sub.contains("host=h"),
            "host-only must not match subdomain: {sub}"
        );
        assert!(sub.contains("domain=d"));
        assert!(header(&jar, "https://other.test/").is_none());
    }

    #[test]
    fn cookies_are_ordered_with_longer_paths_first() {
        let jar = RunCookieJar::new(
            &Url::parse("https://app.example.test/").unwrap(),
            &RunSecrets::default(),
        );
        jar.apply_harvest(
            "https://app.example.test",
            &SessionSnapshot {
                cookies: vec![
                    cookie("root", "r", "app.example.test", true, "/", false, false),
                    cookie("app", "a", "app.example.test", true, "/app", false, false),
                    cookie(
                        "deep",
                        "d",
                        "app.example.test",
                        true,
                        "/app/deep",
                        false,
                        false,
                    ),
                ],
                ..SessionSnapshot::default()
            },
            Utc::now(),
        );
        let value = header(&jar, "https://app.example.test/app/deep/page").unwrap();
        assert_eq!(value, "deep=d; app=a; root=r");
    }

    #[test]
    fn secure_and_httponly_flags_filter_and_include_correctly() {
        let jar = RunCookieJar::new(
            &Url::parse("https://app.example.test/").unwrap(),
            &RunSecrets::default(),
        );
        jar.apply_harvest(
            "https://app.example.test",
            &SessionSnapshot {
                cookies: vec![
                    cookie("secure", "s", "app.example.test", true, "/", true, false),
                    cookie("httponly", "h", "app.example.test", true, "/", false, true),
                ],
                ..SessionSnapshot::default()
            },
            Utc::now(),
        );
        let http = header(&jar, "http://app.example.test/").unwrap();
        assert!(
            !http.contains("secure=s"),
            "Secure cookie must not be sent over HTTP: {http}"
        );
        assert!(http.contains("httponly=h"));
        let https = header(&jar, "https://app.example.test/").unwrap();
        assert!(https.contains("secure=s"));
        assert!(
            https.contains("httponly=h"),
            "HttpOnly cookies are included in HTTP request headers: {https}"
        );
    }

    #[test]
    fn imported_cookie_is_secure_on_https_starts_and_withheld_from_http() {
        let secrets = RunSecrets {
            imported_cookie_header: Some("session=imported-secret".to_owned()),
        };
        let jar = RunCookieJar::new(
            &Url::parse("https://app.example.test/start").unwrap(),
            &secrets,
        );
        assert!(
            header(&jar, "http://app.example.test/start").is_none(),
            "imported cookie from an HTTPS start must never be attached to plain HTTP"
        );
        assert_eq!(
            header(&jar, "https://app.example.test/start").as_deref(),
            Some("session=imported-secret")
        );
        assert!(header(&jar, "https://sub.app.example.test/").is_none());

        let plain_jar = RunCookieJar::new(
            &Url::parse("http://app.example.test/start").unwrap(),
            &secrets,
        );
        assert_eq!(
            header(&plain_jar, "http://app.example.test/start").as_deref(),
            Some("session=imported-secret")
        );
    }

    #[test]
    fn imported_wins_until_harvested_same_name_wins_for_rest_of_run() {
        let secrets = RunSecrets {
            imported_cookie_header: Some("session=imported-secret; theme=dark".to_owned()),
        };
        let jar = RunCookieJar::new(&Url::parse("https://app.example.test/").unwrap(), &secrets);
        let response_url = Url::parse("https://app.example.test/").unwrap();
        let set_cookie = HeaderValue::from_static("session=server-response; Path=/");
        let mut headers = std::iter::once(&set_cookie);
        reqwest::cookie::CookieStore::set_cookies(&jar, &mut headers, &response_url);
        assert_eq!(
            header(&jar, "https://app.example.test/").as_deref(),
            Some("session=imported-secret; theme=dark")
        );
        jar.apply_harvest(
            "https://app.example.test",
            &SessionSnapshot {
                cookies: vec![cookie(
                    "session",
                    "harvested-value",
                    "app.example.test",
                    true,
                    "/",
                    false,
                    false,
                )],
                ..SessionSnapshot::default()
            },
            Utc::now(),
        );
        assert_eq!(
            header(&jar, "https://app.example.test/").as_deref(),
            Some("session=harvested-value; theme=dark")
        );
    }

    #[test]
    fn same_path_cookies_keep_creation_order() {
        let jar = RunCookieJar::new(
            &Url::parse("https://app.example.test/").unwrap(),
            &RunSecrets::default(),
        );
        jar.apply_harvest(
            "https://app.example.test",
            &SessionSnapshot {
                cookies: vec![
                    cookie("zeta", "1", "app.example.test", true, "/", false, false),
                    cookie("alpha", "2", "app.example.test", true, "/", false, false),
                ],
                ..SessionSnapshot::default()
            },
            Utc::now(),
        );
        assert_eq!(
            header(&jar, "https://app.example.test/").as_deref(),
            Some("zeta=1; alpha=2")
        );
    }

    #[test]
    fn harvested_same_name_on_other_host_or_path_does_not_suppress_imported() {
        let secrets = RunSecrets {
            imported_cookie_header: Some("session=imported-secret; theme=dark".to_owned()),
        };
        let jar = RunCookieJar::new(&Url::parse("https://app.example.test/").unwrap(), &secrets);
        jar.apply_harvest(
            "https://app.example.test",
            &SessionSnapshot {
                cookies: vec![
                    cookie(
                        "session",
                        "sub-harvested",
                        "sub.app.example.test",
                        true,
                        "/",
                        false,
                        false,
                    ),
                    cookie(
                        "session",
                        "admin-harvested",
                        "app.example.test",
                        true,
                        "/admin",
                        false,
                        false,
                    ),
                ],
                ..SessionSnapshot::default()
            },
            Utc::now(),
        );
        let public = header(&jar, "https://app.example.test/public").unwrap();
        assert!(public.contains("session=imported-secret"), "{public}");
        assert!(!public.contains("sub-harvested"));
        assert!(!public.contains("admin-harvested"));
        assert!(public.contains("theme=dark"));
        let admin = header(&jar, "https://app.example.test/admin/page").unwrap();
        assert!(admin.contains("session=admin-harvested"), "{admin}");
        assert!(!admin.contains("imported-secret"));
        assert!(admin.contains("theme=dark"));
        let sub = header(&jar, "https://sub.app.example.test/").unwrap();
        assert!(sub.contains("session=sub-harvested"), "{sub}");
        assert!(!sub.contains("imported-secret"));
    }

    #[test]
    fn expired_cookies_are_filtered_and_path_prefix_boundary_is_respected() {
        let jar = RunCookieJar::new(
            &Url::parse("https://app.example.test/").unwrap(),
            &RunSecrets::default(),
        );
        let fresh_expiry = Utc::now().timestamp() + 3600;
        let mut expired = cookie(
            "expired",
            "old",
            "app.example.test",
            true,
            "/",
            false,
            false,
        );
        expired.expires_unix = Some(1);
        let mut fresh = cookie("fresh", "ok", "app.example.test", true, "/", false, false);
        fresh.expires_unix = Some(fresh_expiry);
        jar.apply_harvest(
            "https://app.example.test",
            &SessionSnapshot {
                cookies: vec![
                    expired,
                    fresh,
                    cookie(
                        "scoped",
                        "app",
                        "app.example.test",
                        true,
                        "/app",
                        false,
                        false,
                    ),
                ],
                ..SessionSnapshot::default()
            },
            Utc::now(),
        );
        let application = header(&jar, "https://app.example.test/application/x").unwrap();
        assert!(application.contains("fresh=ok"));
        assert!(!application.contains("expired"));
        assert!(
            !application.contains("scoped=app"),
            "/app cookie must not match /application: {application}"
        );
        let app = header(&jar, "https://app.example.test/app/x").unwrap();
        assert!(app.contains("scoped=app"));
        assert!(app.contains("fresh=ok"));
        assert!(!app.contains("expired"));
    }

    #[test]
    fn short_secrets_are_redacted_in_header_and_secret_contexts_without_destroying_logs() {
        let secrets = RunSecrets {
            imported_cookie_header: Some("sid=ab; flag=x".to_owned()),
        };
        let redaction = secret_redaction(&secrets);
        assert!(redaction.global.iter().any(|value| value == "sid=ab"));
        assert!(redaction.short.iter().any(|value| value == "ab"));
        let message = "Cookie: sid=ab
request sid=ab failed
secret value ab leaked
normal alphabet log
token sid=ab";
        let redacted =
            redact_sensitive_text_with_short(message, &redaction.global, &redaction.short);
        assert!(!redacted.contains("sid=ab"), "{redacted}");
        assert!(!redacted.contains("secret value ab"), "{redacted}");
        assert!(
            redacted.contains("normal alphabet log"),
            "short secret must not corrupt unrelated words: {redacted}"
        );
        let harvested = harvested_redaction(&[cookie(
            "sid",
            "cd",
            "app.example.test",
            true,
            "/",
            false,
            false,
        )]);
        assert!(harvested.global.iter().any(|value| value == "sid=cd"));
        assert!(harvested.short.iter().any(|value| value == "cd"));
    }

    #[test]
    fn harvested_session_ttl_lapses_at_fifteen_minutes() {
        let jar = RunCookieJar::new(
            &Url::parse("http://app.example.test/").unwrap(),
            &RunSecrets::default(),
        );
        let start = Utc.with_ymd_and_hms(2026, 12, 16, 0, 0, 0).unwrap();
        jar.apply_harvest(
            "http://app.example.test",
            &SessionSnapshot::default(),
            start,
        );
        assert!(!jar.needs_ttl_refresh("http://app.example.test", start));
        let later = start + chrono::Duration::minutes(14);
        assert!(!jar.needs_ttl_refresh("http://app.example.test", later));
        let expiry = start + chrono::Duration::minutes(15);
        assert!(jar.needs_ttl_refresh("http://app.example.test", expiry));
        assert!(!jar.needs_ttl_refresh("http://other.example.test", expiry));
    }
}
