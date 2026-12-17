//! HTML5 document parsing for anchor links and asset references.

use std::sync::OnceLock;

use scraper::{Html, Selector};

use super::css::extract_css_urls;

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
    /// Meta-refresh navigation URLs in document order.
    pub navigations: Vec<String>,
}

/// Extract visible text in document order, skipping script/style/noscript/
/// template/SVG/head subtrees and hidden elements. Inline elements concatenate
/// without separators so text split across inline tags matches as rendered.
#[must_use]
pub fn html_visible_text(html: &str) -> String {
    let document = Html::parse_document(html);
    let mut output = String::new();
    let mut last_block = None;
    for node in document.tree.nodes() {
        let Some(text) = node.value().as_text() else {
            continue;
        };
        let mut skip = false;
        let mut block_id = None;
        let mut ancestor = node.parent();
        while let Some(parent) = ancestor {
            if let Some(element) = parent.value().as_element() {
                let name = element.name();
                if matches!(
                    name,
                    "script"
                        | "style"
                        | "noscript"
                        | "template"
                        | "svg"
                        | "head"
                        | "title"
                        | "textarea"
                ) {
                    skip = true;
                    break;
                }
                if is_hidden_element(element) {
                    skip = true;
                    break;
                }
                if block_id.is_none() && is_block_tag(name) {
                    block_id = Some(parent.id());
                }
            }
            ancestor = parent.parent();
        }
        if skip {
            continue;
        }
        if block_id != last_block {
            output.push('\n');
            last_block = block_id;
        }
        output.push_str(text);
    }
    output
}

fn is_hidden_element(element: &scraper::node::Element) -> bool {
    if element.attr("hidden").is_some() {
        return true;
    }
    if element
        .attr("aria-hidden")
        .is_some_and(|value| value.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    if let Some(style) = element.attr("style") {
        let compact = style
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        if compact.contains("display:none") || compact.contains("visibility:hidden") {
            return true;
        }
    }
    false
}

#[must_use]
pub fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "br"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
            | "ul"
    )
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
    if let Some(selector) = poster_selector() {
        for element in document.select(selector) {
            if let Some(poster) = element.value().attr("poster") {
                assets.push(poster.to_owned());
            }
        }
    }
    if let Some(selector) = style_attribute_selector() {
        for element in document.select(selector) {
            if let Some(style) = element.value().attr("style") {
                assets.extend(extract_css_urls(style));
            }
        }
    }
    if let Some(selector) = style_tag_selector() {
        for element in document.select(selector) {
            let css = element.text().collect::<String>();
            assets.extend(extract_css_urls(&css));
        }
    }
    let mut navigations = Vec::new();
    if let Some(selector) = meta_selector() {
        for element in document.select(selector) {
            let is_refresh = element
                .value()
                .attr("http-equiv")
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("refresh"));
            if !is_refresh {
                continue;
            }
            if let Some(content) = element.value().attr("content")
                && let Some(target) = parse_meta_refresh(content)
            {
                navigations.push(target);
            }
        }
    }

    RawDocument {
        base_href,
        links,
        assets,
        navigations,
    }
}

fn parse_meta_refresh(content: &str) -> Option<String> {
    let lower = content.to_ascii_lowercase();
    let url_position = lower.find("url")?;
    let rest = &content[url_position + 3..];
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let target = rest
        .trim()
        .trim_matches(|character| matches!(character, '\'' | '"'))
        .trim();
    if target.is_empty() {
        None
    } else {
        Some(target.to_owned())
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

fn poster_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<Selector>> = OnceLock::new();
    SELECTOR
        .get_or_init(|| parse_selector("video[poster]"))
        .as_ref()
}

fn style_attribute_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<Selector>> = OnceLock::new();
    SELECTOR.get_or_init(|| parse_selector("[style]")).as_ref()
}

fn style_tag_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<Selector>> = OnceLock::new();
    SELECTOR.get_or_init(|| parse_selector("style")).as_ref()
}

fn meta_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<Selector>> = OnceLock::new();
    SELECTOR
        .get_or_init(|| parse_selector("meta[http-equiv]"))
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
