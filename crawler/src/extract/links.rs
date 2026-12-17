//! Resolve, canonicalize, and de-duplicate links and assets from HTML.

use std::collections::{HashMap, HashSet};

use url::Url;

use crate::url_scope::{canonicalize_url, scope_host_key};

use super::html::extract_document;

/// One resolved, canonical link target with its first non-empty anchor text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedLink {
    /// Canonical URL string.
    pub target_url: String,
    /// Canonical parsed target URL.
    pub target: Url,
    /// First non-empty anchor text with collapsed whitespace.
    pub anchor_text: String,
}

/// One resolved, canonical asset URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetRef {
    /// Canonical parsed asset URL.
    pub url: Url,
    /// Canonical URL string.
    pub canonical_url: String,
    /// Normalized host key.
    pub host: String,
}

/// Extracted page links and assets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedPage {
    /// Navigable links in first-seen order, deduplicated by canonical target.
    pub links: Vec<ExtractedLink>,
    /// In-scope-or-not assets in first-seen order, deduplicated by canonical URL.
    pub assets: Vec<AssetRef>,
    /// Canonical meta-refresh navigation URLs in first-seen order.
    pub navigations: Vec<Url>,
}

/// Extract canonical links and assets from an HTML document.
#[must_use]
pub fn extract_page(html: &str, document_url: &Url) -> ExtractedPage {
    let raw = extract_document(html);
    let base_url = raw
        .base_href
        .as_deref()
        .and_then(|href| document_url.join(href.trim()).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .unwrap_or_else(|| document_url.clone());

    let mut links: Vec<ExtractedLink> = Vec::new();
    let mut target_index: HashMap<String, usize> = HashMap::new();
    for raw_link in raw.links {
        let href = raw_link.href.trim();
        if href.is_empty() {
            continue;
        }
        let Ok(joined) = base_url.join(href) else {
            continue;
        };
        let Ok(canonical) = canonicalize_url(joined.as_str()) else {
            continue;
        };
        let target_url = canonical.to_string();
        if let Some(&index) = target_index.get(&target_url) {
            if links[index].anchor_text.is_empty() && !raw_link.anchor_text.is_empty() {
                links[index].anchor_text = raw_link.anchor_text;
            }
        } else {
            target_index.insert(target_url.clone(), links.len());
            links.push(ExtractedLink {
                target_url,
                target: canonical,
                anchor_text: raw_link.anchor_text,
            });
        }
    }

    let mut assets = Vec::new();
    let mut seen_assets = HashSet::new();
    for raw_asset in raw.assets {
        let raw_asset = raw_asset.trim();
        if raw_asset.is_empty() {
            continue;
        }
        let Ok(joined) = base_url.join(raw_asset) else {
            continue;
        };
        let Ok(canonical) = canonicalize_url(joined.as_str()) else {
            continue;
        };
        let canonical_url = canonical.to_string();
        if !seen_assets.insert(canonical_url.clone()) {
            continue;
        }
        let host = canonical.host_str().map(scope_host_key).unwrap_or_default();
        assets.push(AssetRef {
            url: canonical,
            canonical_url,
            host,
        });
    }

    let mut navigations = Vec::new();
    let mut seen_navigations = HashSet::new();
    for raw_navigation in raw.navigations {
        let raw_navigation = raw_navigation.trim();
        if raw_navigation.is_empty() {
            continue;
        }
        let Ok(joined) = base_url.join(raw_navigation) else {
            continue;
        };
        let Ok(canonical) = canonicalize_url(joined.as_str()) else {
            continue;
        };
        let canonical_url = canonical.to_string();
        if seen_navigations.insert(canonical_url) {
            navigations.push(canonical);
        }
    }

    ExtractedPage {
        links,
        assets,
        navigations,
    }
}
