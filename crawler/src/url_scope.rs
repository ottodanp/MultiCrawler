//! Public Suffix List scope base and root URL validation.
//!
//! This module owns the pinned `psl` list and the basic registrable-domain and
//! exact-host scope classification needed by run config snapshots. URL
//! canonicalization edge rules and robots handling build on this base in later
//! stages.

use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};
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

/// Parse, normalize, and validate a run root URL.
///
/// Accepts `http` and `https` URLs only and rejects credentials, fragments,
/// missing hosts, and bare public suffixes.
pub fn normalize_root_url(raw: &str) -> Result<Url, CrawlError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_root_url("root_url is required"));
    }
    let url = Url::parse(trimmed).map_err(|_| invalid_root_url("root_url is not a valid URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid_root_url("root_url must use http or https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid_root_url("root_url must not contain credentials"));
    }
    if url.fragment().is_some() {
        return Err(invalid_root_url("root_url must not contain a fragment"));
    }
    if url.host_str().is_none() {
        return Err(invalid_root_url("root_url must include a host"));
    }
    // Reject bare public suffixes such as `https://co.uk/` or
    // `https://github.io/`.
    resolve_scope_for_url(&url)?;
    Ok(url)
}

/// Parse, normalize, and validate a run root URL, returning its normalized string.
pub fn normalize_root_url_string(raw: &str) -> Result<String, CrawlError> {
    normalize_root_url(raw).map(|url| url.to_string())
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

fn invalid_root_url(message: &str) -> CrawlError {
    CrawlError::InvalidConfig {
        field: "root_url".to_owned(),
        message: message.to_owned(),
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
