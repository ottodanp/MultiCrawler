//! Browser session types shared by the Chromium gateway and deterministic
//! session-test gateways.

use std::fmt;
use std::path::PathBuf;

use url::Url;

/// Cookie exported over CDP from the persistent browser profile.
///
/// The value is a secret: `Debug` output never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct BrowserCookie {
    /// Cookie name.
    pub name: String,
    /// Cookie value (never logged, persisted, or printed in Debug).
    pub value: String,
    /// Normalized cookie domain without a leading dot.
    pub domain: String,
    /// Whether the cookie is host-only (no Domain attribute).
    pub host_only: bool,
    /// Cookie path.
    pub path: String,
    /// Expiry as Unix seconds, or `None` for a session cookie.
    pub expires_unix: Option<i64>,
    /// Whether the Secure attribute is set.
    pub secure: bool,
    /// Whether the HttpOnly attribute is set.
    pub http_only: bool,
}

impl fmt::Debug for BrowserCookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserCookie")
            .field("name", &self.name)
            .field("value", &"[REDACTED]")
            .field("domain", &self.domain)
            .field("host_only", &self.host_only)
            .field("path", &self.path)
            .field("expires_unix", &self.expires_unix)
            .field("secure", &self.secure)
            .field("http_only", &self.http_only)
            .finish()
    }
}

/// Snapshot of the persistent browser profile's cookie and identity state.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SessionSnapshot {
    /// Cookies currently in the browser profile.
    pub cookies: Vec<BrowserCookie>,
    /// Browser user agent, when harvested.
    pub user_agent: Option<String>,
    /// Low-entropy Client Hints headers (name, value) replayed on HTTP requests.
    pub client_hints: Vec<(String, String)>,
}

impl fmt::Debug for SessionSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self
            .cookies
            .iter()
            .map(|cookie| cookie.name.as_str())
            .collect();
        f.debug_struct("SessionSnapshot")
            .field("cookie_names", &names)
            .field("user_agent", &self.user_agent)
            .field("client_hints", &self.client_hints)
            .finish()
    }
}

/// Request to open the one visible browser window for user verification.
#[derive(Debug, Clone)]
pub struct VerificationBrowserRequest {
    /// Triggering URL to open, falling back to the origin root.
    pub url: Url,
    /// Dedicated persistent profile directory.
    pub profile_dir: PathBuf,
    /// Whether the browser is visible/headful (always true for verification).
    pub headful: bool,
}

/// Request to re-harvest the persistent profile in a headless browser.
#[derive(Debug, Clone)]
pub struct ProfileHarvestRequest {
    /// Dedicated persistent profile directory.
    pub profile_dir: PathBuf,
}

/// Map a CDP `Network.Cookie` into a secret-safe [`BrowserCookie`].
pub(crate) fn map_cdp_cookie(
    cookie: chromiumoxide::cdp::browser_protocol::network::Cookie,
) -> BrowserCookie {
    let raw_domain = cookie.domain.trim();
    let host_only = !raw_domain.starts_with('.');
    let domain = raw_domain.trim_start_matches('.').to_ascii_lowercase();
    let expires_unix = if cookie.session || cookie.expires <= 0.0 || !cookie.expires.is_finite() {
        None
    } else {
        Some(cookie.expires as i64)
    };
    BrowserCookie {
        name: cookie.name,
        value: cookie.value,
        domain,
        host_only,
        path: if cookie.path.is_empty() {
            "/".to_owned()
        } else {
            cookie.path
        },
        expires_unix,
        secure: cookie.secure,
        http_only: cookie.http_only,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chromiumoxide::cdp::browser_protocol::network::{
        Cookie as CdpCookie, CookiePriority, CookieSourceScheme,
    };

    fn cdp_cookie(domain: &str, session: bool, expires: f64) -> CdpCookie {
        CdpCookie::builder()
            .name("sid")
            .value("secret-value")
            .domain(domain)
            .path("/app")
            .expires(expires)
            .size(10)
            .http_only(true)
            .secure(true)
            .session(session)
            .priority(CookiePriority::Medium)
            .source_scheme(CookieSourceScheme::Secure)
            .source_port(443)
            .build()
            .expect("cdp cookie")
    }

    #[test]
    fn maps_cdp_cookie_flags_domain_expiry_and_redacts_debug() {
        let host_only = map_cdp_cookie(cdp_cookie("example.test", false, 1_800_000_000.0));
        assert_eq!(host_only.domain, "example.test");
        assert!(host_only.host_only);
        assert_eq!(host_only.path, "/app");
        assert!(host_only.secure);
        assert!(host_only.http_only);
        assert_eq!(host_only.expires_unix, Some(1_800_000_000));
        let debug = format!("{host_only:?}");
        assert!(!debug.contains("secret-value"));

        let domain = map_cdp_cookie(cdp_cookie(".example.test", true, -1.0));
        assert_eq!(domain.domain, "example.test");
        assert!(!domain.host_only);
        assert_eq!(domain.expires_unix, None);
    }
}
