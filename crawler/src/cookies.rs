//! Per-run cookie jar setup and secret-safe log redaction.

use std::fmt;
use std::sync::Arc;

use reqwest::header::HeaderValue;
use reqwest_cookie_store::CookieStoreRwLock;
use url::Url;

use crate::config::RunSecrets;

const REDACTED: &str = "[REDACTED]";

struct ImportedCookie {
    host: String,
    secure_only: bool,
    header: String,
}

/// Per-run cookie jar combining RFC 6265 response cookies with an optional
/// host-only imported Cookie header. Debug output never prints cookie values.
pub(crate) struct RunCookieJar {
    jar: CookieStoreRwLock,
    imported: Option<ImportedCookie>,
}

impl fmt::Debug for RunCookieJar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunCookieJar")
            .field("imported_cookie_header", &self.imported.is_some())
            .finish_non_exhaustive()
    }
}

impl RunCookieJar {
    pub(crate) fn new(start_url: &Url, secrets: &RunSecrets) -> Self {
        let host = start_url.host_str().unwrap_or_default().to_owned();
        let secure_only = start_url.scheme() == "https";
        let imported = secrets
            .imported_cookie_header
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|header| ImportedCookie {
                host,
                secure_only,
                header: header.to_owned(),
            });
        Self {
            jar: CookieStoreRwLock::default(),
            imported,
        }
    }

    fn imported_cookies_for(&self, url: &Url) -> Option<HeaderValue> {
        let imported = self.imported.as_ref()?;
        let host_matches = url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case(&imported.host));
        if !host_matches {
            return None;
        }
        if imported.secure_only && url.scheme() != "https" {
            return None;
        }
        HeaderValue::from_str(&imported.header).ok()
    }
}

impl reqwest::cookie::CookieStore for RunCookieJar {
    fn set_cookies(&self, cookie_headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        self.jar.set_cookies(cookie_headers, url);
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        let jar_header = self.jar.cookies(url);
        let imported_header = self.imported_cookies_for(url);
        match (jar_header, imported_header) {
            (None, None) => None,
            (Some(header), None) | (None, Some(header)) => Some(header),
            (Some(jar_header), Some(imported_header)) => {
                let mut pairs: Vec<(String, String)> = Vec::new();
                if let Ok(jar) = jar_header.to_str() {
                    for part in jar.split(';') {
                        if let Some((name, value)) = part.trim().split_once('=') {
                            pairs.push((name.trim().to_owned(), value.trim().to_owned()));
                        }
                    }
                }
                if let Ok(imported) = imported_header.to_str() {
                    for part in imported.split(';') {
                        if let Some((name, value)) = part.trim().split_once('=') {
                            let name = name.trim();
                            let value = value.trim();
                            if let Some(existing) =
                                pairs.iter_mut().find(|(existing, _)| existing == name)
                            {
                                existing.1 = value.to_owned();
                            } else {
                                pairs.push((name.to_owned(), value.to_owned()));
                            }
                        }
                    }
                }
                if pairs.is_empty() {
                    return None;
                }
                let combined = pairs
                    .into_iter()
                    .map(|(name, value)| format!("{name}={value}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                HeaderValue::from_str(&combined).ok()
            }
        }
    }
}

/// Build the per-run jar for a start URL and in-memory secrets.
pub(crate) fn build_cookie_jar(start_url: &Url, secrets: &RunSecrets) -> Arc<RunCookieJar> {
    Arc::new(RunCookieJar::new(start_url, secrets))
}

/// Extract secret values that must be redacted from logs and errors.
pub(crate) fn secret_values(secrets: &RunSecrets) -> Vec<String> {
    let Some(header) = secrets.imported_cookie_header.as_deref() else {
        return Vec::new();
    };
    let header = header.trim();
    if header.is_empty() {
        return Vec::new();
    }
    let mut values = vec![header.to_owned()];
    for part in header.split(';') {
        if let Some((_, value)) = part.trim().split_once('=') {
            let value = value.trim();
            if value.len() >= 4 {
                values.push(value.to_owned());
            }
        }
    }
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    values.dedup();
    values
}

/// Redact explicit secret values and sensitive header lines from a message.
pub(crate) fn redact_sensitive_text(message: &str, values: &[String]) -> String {
    let mut redacted = message.to_owned();
    for value in values {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            redacted = redacted.replace(trimmed, REDACTED);
        }
    }
    redacted
        .split('\n')
        .map(redact_header_line)
        .collect::<Vec<_>>()
        .join("\n")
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
