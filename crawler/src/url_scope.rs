//! Public Suffix List scope, URL canonicalization, and root URL validation.

use std::collections::HashSet;
use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::{Host, Url};

use crate::error::CrawlError;

/// Pinned `psl` crate version whose compiled list backs scope resolution.
pub const PSL_VERSION: &str = "2.1.280";

/// Snapshot date of the pinned Public Suffix List release (`psl 2.1.280`).
pub const PSL_SNAPSHOT_DATE: &str = "2026-12-16";

/// Scope rule used for a run's root URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Every hostname under the root URL's registrable domain, including subdomains.
    #[default]
    RegistrableDomain,
    /// Exact-host scope for IP addresses, `localhost`, and single-label hosts.
    HostExact,
}

impl Scope {
    /// Snake-case scope name matching the contract wire format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RegistrableDomain => "registrable_domain",
            Self::HostExact => "host_exact",
        }
    }

    /// Parse a snake-case scope name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "registrable_domain" => Some(Self::RegistrableDomain),
            "host_exact" => Some(Self::HostExact),
            _ => None,
        }
    }
}

/// Resolved scope for a validated root URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeInfo {
    /// Registrable domain, or the exact host for exact-host scope.
    pub registrable_domain: String,
    /// Scope rule applied to the run.
    pub scope: Scope,
}

/// Scope classification of a URL or host within a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeClassification {
    /// In-scope host that is currently active.
    Internal,
    /// In-scope host that has been excluded for the run.
    InternalExcludedHost,
    /// Host outside the run's registrable-domain or exact-host scope.
    External,
}

/// Parse, normalize, and validate a run root URL.
///
/// Accepts `http` and `https` URLs only and rejects credentials, fragments,
/// missing hosts, and bare public suffixes.
pub fn normalize_root_url(raw: &str) -> Result<Url, CrawlError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_root_url("root_url is required"));
    }
    let parsed =
        Url::parse(trimmed).map_err(|_| invalid_root_url("root_url is not a valid URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid_root_url("root_url must use http or https"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid_root_url("root_url must not contain credentials"));
    }
    if parsed.fragment().is_some() {
        return Err(invalid_root_url("root_url must not contain a fragment"));
    }
    if parsed.host_str().is_none() {
        return Err(invalid_root_url("root_url must include a host"));
    }
    let url = canonicalize_parsed_url(&parsed);
    resolve_scope_for_url(&url)?;
    Ok(url)
}

/// Parse, normalize, and validate a run root URL, returning its normalized string.
pub fn normalize_root_url_string(raw: &str) -> Result<String, CrawlError> {
    normalize_root_url(raw).map(|url| url.to_string())
}

/// Canonicalize a discovered URL according to the narrow RFC 3986 rules from
/// KTD1: WHATWG parsing, lowercase/punycode host, default-port removal,
/// fragment removal, dot-segment normalization, and percent normalization for
/// unreserved characters only. Credentials and non-http(s) schemes are rejected.
pub fn canonicalize_url(raw: &str) -> Result<Url, CrawlError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_url("url is empty"));
    }
    let parsed = Url::parse(trimmed).map_err(|_| invalid_url("url is not a valid URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(invalid_url("url must use http or https"));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid_url("url must not contain credentials"));
    }
    if parsed.host_str().is_none() {
        return Err(invalid_url("url must include a host"));
    }
    Ok(canonicalize_parsed_url(&parsed))
}

/// Canonicalize a discovered URL, returning its canonical string.
pub fn canonicalize_url_string(raw: &str) -> Result<String, CrawlError> {
    canonicalize_url(raw).map(|url| url.to_string())
}

/// Lowercase hex SHA-256 key for a canonical URL string.
#[must_use]
pub fn canonical_url_key(canonical_url: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(canonical_url.as_bytes());
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push(char::from(HEX[(byte >> 4) as usize]));
        output.push(char::from(HEX[(byte & 0x0f) as usize]));
    }
    output
}

/// Lowercase hex SHA-256 key for a canonical URL.
#[must_use]
pub fn canonical_url_key_for_url(url: &Url) -> String {
    canonical_url_key(url.as_str())
}

/// Normalize a host key for scope classification and subdomain accounting:
/// lowercase, punycode, and one trailing DNS root dot removed.
#[must_use]
pub fn scope_host_key(host: &str) -> String {
    normalized_scope_host(host)
}

/// Resolve the registrable domain and scope rule for a validated root URL.
pub fn resolve_scope_for_url(url: &Url) -> Result<ScopeInfo, CrawlError> {
    let host = url
        .host_str()
        .ok_or_else(|| invalid_root_url("root_url must include a host"))?;
    host_scope(host)
        .ok_or_else(|| invalid_root_url("root_url host must not be a bare public suffix"))
}

/// Resolve the registrable domain for a URL's host.
///
/// Returns the exact host for IP addresses, `localhost`, and unknown
/// single-label hosts. Returns `None` for bare public suffixes or URLs without
/// a host.
#[must_use]
pub fn registrable_domain(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    registrable_domain_for_host(host)
}

/// Resolve the registrable domain for a host string.
///
/// Returns the exact host for IP addresses, `localhost`, and unknown
/// single-label hosts. Returns `None` for bare public suffixes.
#[must_use]
pub fn registrable_domain_for_host(host: &str) -> Option<String> {
    host_scope(host).map(|info| info.registrable_domain)
}

/// Resolve the scope rule for a URL's host.
#[must_use]
pub fn scope_for_url(url: &Url) -> Option<Scope> {
    let host = url.host_str()?;
    host_scope(host).map(|info| info.scope)
}

/// Return whether a host is covered by the resolved run scope.
#[must_use]
pub fn host_in_scope(scope_info: &ScopeInfo, host: &str) -> bool {
    let host = normalized_scope_host(host);
    if host.is_empty() {
        return false;
    }
    match scope_info.scope {
        Scope::HostExact => host == scope_info.registrable_domain,
        Scope::RegistrableDomain => {
            host == scope_info.registrable_domain
                || host
                    .strip_suffix(&scope_info.registrable_domain)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        }
    }
}

/// Return whether an `http`/`https` URL is covered by the resolved run scope.
#[must_use]
pub fn is_in_scope(scope_info: &ScopeInfo, url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    url.host_str()
        .is_some_and(|host| host_in_scope(scope_info, host))
}

/// Classify a URL as internal, internal-excluded-host, or external.
#[must_use]
pub fn classify_scope(
    scope_info: &ScopeInfo,
    excluded_hosts: &HashSet<String>,
    url: &Url,
) -> ScopeClassification {
    if !is_in_scope(scope_info, url) {
        return ScopeClassification::External;
    }
    let host = url
        .host_str()
        .map(normalized_scope_host)
        .unwrap_or_default();
    if excluded_hosts.contains(&host) {
        ScopeClassification::InternalExcludedHost
    } else {
        ScopeClassification::Internal
    }
}

fn invalid_root_url(message: &str) -> CrawlError {
    CrawlError::InvalidConfig {
        field: "root_url".to_owned(),
        message: message.to_owned(),
    }
}

fn invalid_url(message: &str) -> CrawlError {
    CrawlError::InvalidConfig {
        field: "url".to_owned(),
        message: message.to_owned(),
    }
}

fn canonicalize_parsed_url(url: &Url) -> Url {
    let mut output = String::new();
    output.push_str(url.scheme());
    output.push_str("://");
    match url.host() {
        Some(Host::Domain(domain)) => output.push_str(domain),
        Some(Host::Ipv4(ip)) => output.push_str(&ip.to_string()),
        Some(Host::Ipv6(ip)) => {
            output.push('[');
            output.push_str(&ip.to_string());
            output.push(']');
        }
        None => {}
    }
    let default_port = match url.scheme() {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    };
    if let Some(port) = url.port()
        && Some(port) != default_port
    {
        output.push(':');
        output.push_str(&port.to_string());
    }
    let path = url.path();
    let path = if path.is_empty() { "/" } else { path };
    output.push_str(&normalize_percent_encoding(path));
    if let Some(query) = url.query() {
        output.push('?');
        output.push_str(&normalize_percent_encoding(query));
    }
    Url::parse(&output).unwrap_or_else(|_| url.clone())
}

/// Decode percent-encoded unreserved ASCII characters and uppercase remaining
/// percent escapes, preserving reserved escapes such as `%2F` and `%2B`.
#[must_use]
pub fn normalize_percent_encoding(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            let value = (high << 4) | low;
            if is_unreserved(value) {
                output.push(char::from(value));
            } else {
                output.push('%');
                output.push(char::from(hex_char(high)));
                output.push(char::from(hex_char(low)));
            }
            index += 3;
            continue;
        }
        let character = input[index..].chars().next().expect("valid char boundary");
        output.push(character);
        index += character.len_utf8();
    }
    output
}

fn is_unreserved(value: u8) -> bool {
    value.is_ascii_alphanumeric() || matches!(value, b'-' | b'.' | b'_' | b'~')
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

const fn hex_char(value: u8) -> u8 {
    match value {
        0..=9 => b'0' + value,
        10..=15 => b'A' + (value - 10),
        _ => b'0',
    }
}

fn host_scope(host: &str) -> Option<ScopeInfo> {
    let host = normalized_scope_host(host);
    if host.is_empty() {
        return None;
    }
    if is_ip_literal(&host) || host == "localhost" {
        return Some(ScopeInfo {
            registrable_domain: host,
            scope: Scope::HostExact,
        });
    }
    if !host.contains('.') {
        if is_known_public_suffix(&host) {
            return None;
        }
        return Some(ScopeInfo {
            registrable_domain: host,
            scope: Scope::HostExact,
        });
    }
    let domain = psl::domain_str(&host)?;
    Some(ScopeInfo {
        registrable_domain: domain.to_owned(),
        scope: Scope::RegistrableDomain,
    })
}

fn is_known_public_suffix(host: &str) -> bool {
    use psl::Psl as _;
    psl::List
        .suffix(host.as_bytes())
        .is_some_and(|suffix| suffix.typ().is_some())
}

fn is_ip_literal(host: &str) -> bool {
    if host.parse::<Ipv4Addr>().is_ok() {
        return true;
    }
    host.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(|inner| inner.parse::<Ipv6Addr>().is_ok())
}

/// Normalize a host for scope comparisons: lowercase, punycode domain, and a
/// single trailing DNS root dot removed.
fn normalized_scope_host(host: &str) -> String {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized = match Host::parse(trimmed) {
        Ok(Host::Domain(domain)) => domain,
        Ok(Host::Ipv4(ip)) => ip.to_string(),
        Ok(Host::Ipv6(ip)) => format!("[{ip}]"),
        Err(_) => trimmed.to_ascii_lowercase(),
    };
    normalized
        .strip_suffix('.')
        .unwrap_or(&normalized)
        .to_owned()
}
