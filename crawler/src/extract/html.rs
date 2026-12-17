//! HTML5 document parsing for anchor links and asset references.

use std::sync::OnceLock;

use scraper::{Html, Selector};

/// Raw anchor before URL resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawLink {
    /// Raw `href` attribute value.
    pub href: String,
    /// Collapsed anchor text.
    pub anchor_text: String,
}

/// Raw document extraction result.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawDocument {
    /// First `<base href>` value, if any.
    pub base_href: Option<String>,
    /// `<a href>` and `<area href>` entries in document order.
    pub links: Vec<RawLink>,
    /// Raw asset URL references in document order.
    pub assets: Vec<String>,
}

/// Parse an HTML document and extract links, base href, and asset references.
#[must_use]
pub fn extract_document(html: &str) -> RawDocument {
    let document = Html::parse_document(html);
    let base_href = base_selector()
        .and_then(|selector| document.select(selector).next())
        .and_then(|element| element.value().attr("href"))
        .map(str::to_owned);

    let mut links = Vec::new();
    if let Some(selector) = link_selector() {
        for element in document.select(selector) {
            let Some(href) = element.value().attr("href") else {
                continue;
            };
            let text = element.text().collect::<String>();
            let anchor_text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            links.push(RawLink {
                href: href.to_owned(),
                anchor_text,
            });
        }
    }

    let mut assets = Vec::new();
    if let Some(selector) = src_asset_selector() {
        for element in document.select(selector) {
            if let Some(src) = element.value().attr("src") {
                assets.push(src.to_owned());
            }
        }
    }
    if let Some(selector) = link_asset_selector() {
        for element in document.select(selector) {
            let rel = element
                .value()
                .attr("rel")
                .unwrap_or_default()
                .to_ascii_lowercase();
            let is_asset_rel = rel.split_whitespace().any(|token| {
                matches!(
                    token,
                    "stylesheet" | "icon" | "preload" | "modulepreload" | "apple-touch-icon"
                )
            });
            if is_asset_rel && let Some(href) = element.value().attr("href") {
                assets.push(href.to_owned());
            }
        }
    }
    if let Some(selector) = object_data_selector() {
        for element in document.select(selector) {
            if let Some(data) = element.value().attr("data") {
                assets.push(data.to_owned());
            }
        }
    }
    if let Some(selector) = srcset_selector() {
        for element in document.select(selector) {
            if let Some(srcset) = element.value().attr("srcset") {
                for candidate in parse_srcset(srcset) {
                    assets.push(candidate);
                }
            }
        }
    }

    RawDocument {
        base_href,
        links,
        assets,
    }
}

fn trim_srcset_separators(input: &str) -> &str {
    input.trim_start_matches(|character: char| character.is_whitespace() || character == ',')
}

fn parse_srcset(value: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = trim_srcset_separators(value);
    while !rest.is_empty() {
        let url_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let raw_url = &rest[..url_end];
        let url = raw_url.trim_end_matches(',');
        if !url.is_empty() {
            urls.push(url.to_owned());
        }
        let ended_with_comma = url.len() < raw_url.len();
        rest = trim_srcset_separators(&rest[url_end..]);
        if ended_with_comma {
            continue;
        }
        // Skip the optional descriptor up to the next top-level comma.
        let mut depth = 0_usize;
        let mut separator = None;
        for (index, character) in rest.char_indices() {
            match character {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    separator = Some(index);
                    break;
                }
                _ => {}
            }
        }
        rest = match separator {
            Some(index) => trim_srcset_separators(&rest[index + 1..]),
            None => "",
        };
    }
    urls
}

fn parse_selector(value: &str) -> Option<Selector> {
    Selector::parse(value).ok()
}

fn base_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<Selector>> = OnceLock::new();
    SELECTOR
        .get_or_init(|| parse_selector("base[href]"))
        .as_ref()
}

fn link_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<Selector>> = OnceLock::new();
    SELECTOR
        .get_or_init(|| parse_selector("a[href], area[href]"))
        .as_ref()
}

fn src_asset_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<Selector>> = OnceLock::new();
    SELECTOR
        .get_or_init(|| {
            parse_selector(
                "img[src], source[src], script[src], video[src], audio[src], track[src], embed[src], iframe[src]",
            )
        })
        .as_ref()
}

fn link_asset_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<Selector>> = OnceLock::new();
    SELECTOR
        .get_or_init(|| parse_selector("link[href]"))
        .as_ref()
}

fn object_data_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<Selector>> = OnceLock::new();
    SELECTOR
        .get_or_init(|| parse_selector("object[data]"))
        .as_ref()
}

fn srcset_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<Selector>> = OnceLock::new();
    SELECTOR
        .get_or_init(|| parse_selector("img[srcset], source[srcset]"))
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::parse_srcset;

    #[test]
    fn srcset_parser_handles_data_uris_commas_and_descriptors() {
        assert_eq!(
            parse_srcset("data:image/png;base64,AAAA 1x, /img/b.png 2x, /img/c.png"),
            vec![
                "data:image/png;base64,AAAA".to_owned(),
                "/img/b.png".to_owned(),
                "/img/c.png".to_owned(),
            ]
        );
        assert_eq!(
            parse_srcset("/img/a,b.png 1x, /img/d.png 2x"),
            vec!["/img/a,b.png".to_owned(), "/img/d.png".to_owned()]
        );
    }
}
