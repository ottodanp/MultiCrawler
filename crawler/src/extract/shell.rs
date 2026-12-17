//! KTD7 multi-signal JavaScript app-shell classifier.

use std::sync::OnceLock;

use scraper::{Html, Selector};

use super::html::html_visible_text;

/// Maximum visible text (non-whitespace characters) still considered thin.
pub const SHELL_MAX_VISIBLE_CHARS: usize = 120;
/// Minimum non-whitespace characters in a semantic block to be substantive.
pub const SEMANTIC_BLOCK_MIN_CHARS: usize = 20;

/// Explanation for a shell classification decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellClassification {
    /// Whether auto mode should render this HTML page.
    pub is_shell: bool,
    /// Machine-readable reason code.
    pub reason: &'static str,
    /// Count of non-whitespace visible-text characters.
    pub visible_text_chars: usize,
    /// Number of substantive semantic blocks.
    pub semantic_blocks: usize,
}

/// Classify whether an HTML document is an empty JavaScript app shell.
#[must_use]
pub fn classify_shell(html: &str) -> ShellClassification {
    let document = Html::parse_document(html);
    let visible = html_visible_text(html);
    let visible_chars = visible
        .chars()
        .filter(|character| !character.is_whitespace())
        .count();
    let lower_html = html.to_ascii_lowercase();
    let lower_text = visible.to_ascii_lowercase();
    let title = title_selector()
        .and_then(|selector| document.select(selector).next())
        .map(|element| element.text().collect::<String>())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if is_challenge_or_login(&document, &lower_html, &lower_text, &title) {
        return ShellClassification {
            is_shell: false,
            reason: "challenge_or_login",
            visible_text_chars: visible_chars,
            semantic_blocks: 0,
        };
    }
    if is_soft_404(&lower_text, &title, &lower_html) {
        return ShellClassification {
            is_shell: false,
            reason: "soft_404",
            visible_text_chars: visible_chars,
            semantic_blocks: 0,
        };
    }
    let semantic_blocks = count_substantive_semantic_blocks(&document);
    if visible_chars > SHELL_MAX_VISIBLE_CHARS {
        return ShellClassification {
            is_shell: false,
            reason: "visible_content",
            visible_text_chars: visible_chars,
            semantic_blocks,
        };
    }
    if has_js_required_text(&lower_text) {
        return ShellClassification {
            is_shell: true,
            reason: "js_required_text",
            visible_text_chars: visible_chars,
            semantic_blocks,
        };
    }
    if semantic_blocks > 0 {
        return ShellClassification {
            is_shell: false,
            reason: "semantic_content",
            visible_text_chars: visible_chars,
            semantic_blocks,
        };
    }

    if has_empty_mount_node(&document) {
        return ShellClassification {
            is_shell: true,
            reason: "empty_mount",
            visible_text_chars: visible_chars,
            semantic_blocks,
        };
    }
    if has_app_bundle(&document, &lower_html) {
        return ShellClassification {
            is_shell: true,
            reason: "app_bundle",
            visible_text_chars: visible_chars,
            semantic_blocks,
        };
    }
    ShellClassification {
        is_shell: false,
        reason: "no_shell_signal",
        visible_text_chars: visible_chars,
        semantic_blocks,
    }
}

/// Whether auto mode should render this HTML page.
#[must_use]
pub fn is_js_shell(html: &str) -> bool {
    classify_shell(html).is_shell
}

fn is_challenge_or_login(document: &Html, lower_html: &str, lower_text: &str, title: &str) -> bool {
    const CHALLENGE_MARKERS: &[&str] = &[
        "just a moment",
        "checking your browser",
        "cf-chl",
        "challenge-platform",
        "captcha",
        "verify you are human",
        "__cf_chl",
        "attention required",
        "enable javascript and cookies to continue",
        "ddos protection",
    ];
    for marker in CHALLENGE_MARKERS {
        if lower_html.contains(marker) || title.contains(marker) || lower_text.contains(marker) {
            return true;
        }
    }
    if let Some(password_selector) = password_selector()
        && document.select(password_selector).next().is_some()
    {
        return true;
    }
    const LOGIN_MARKERS: &[&str] = &[
        "sign in",
        "sign-in",
        "log in",
        "login",
        "authentication required",
        "please log in",
        "please sign in",
    ];
    LOGIN_MARKERS
        .iter()
        .any(|marker| title.contains(marker) || lower_text.contains(marker))
}

fn is_soft_404(lower_text: &str, title: &str, lower_html: &str) -> bool {
    let markers = [
        "404 not found",
        "page not found",
        "not found",
        "page doesn't exist",
        "page does not exist",
    ];
    if markers
        .iter()
        .any(|marker| title.contains(marker) || lower_text.contains(marker))
    {
        return true;
    }
    // A bare empty soft-404 title with no content is still not a render candidate.
    title.trim() == "404" || lower_html.contains("<title>404</title>")
}

fn count_substantive_semantic_blocks(document: &Html) -> usize {
    let Some(semantic_selector) = semantic_selector() else {
        return 0;
    };
    let mut count = 0_usize;
    for element in document.select(semantic_selector) {
        let text: String = element.text().collect::<Vec<_>>().join(" ");
        let chars = text
            .chars()
            .filter(|character| !character.is_whitespace())
            .count();
        let is_structural = matches!(element.value().name(), "article" | "main");
        if (is_structural && chars > 0) || chars >= SEMANTIC_BLOCK_MIN_CHARS {
            count += 1;
        }
    }
    count
}

fn has_empty_mount_node(document: &Html) -> bool {
    let Some(mount_selector) = mount_selector() else {
        return false;
    };
    for element in document.select(mount_selector) {
        let text = element.text().collect::<String>();
        let has_text = !text.trim().is_empty();
        let has_element_children = element.children().any(|child| child.value().is_element());
        if !has_text && !has_element_children {
            return true;
        }
    }
    false
}

fn has_app_bundle(document: &Html, lower_html: &str) -> bool {
    let Some(script_selector) = script_selector() else {
        return false;
    };
    for element in document.select(script_selector) {
        let Some(src) = element.value().attr("src") else {
            continue;
        };
        let lower_src = src.to_ascii_lowercase();
        let file_name = lower_src.rsplit('/').next().unwrap_or(lower_src.as_str());
        let looks_like_bundle = [
            "app", "main", "bundle", "chunk", "runtime", "vendor", "index", "polyfill",
        ]
        .iter()
        .any(|token| file_name.contains(token))
            || lower_src.contains("/_next/")
            || lower_src.contains("/assets/")
            || lower_src.contains("/static/");
        let is_module = element
            .value()
            .attr("type")
            .is_some_and(|value| value.eq_ignore_ascii_case("module"));
        if looks_like_bundle || is_module {
            return true;
        }
    }
    [
        "createroot",
        "hydrateroot",
        "__next_data__",
        "__nuxt__",
        "angular.bootstrap",
    ]
    .iter()
    .any(|marker| lower_html.contains(marker))
}

fn has_js_required_text(lower_text: &str) -> bool {
    [
        "enable javascript",
        "javascript is required",
        "javascript must be enabled",
        "requires javascript",
        "you need javascript",
        "turn on javascript",
        "please enable js",
    ]
    .iter()
    .any(|marker| lower_text.contains(marker))
        || (lower_text.contains("loading") && lower_text.len() < 40)
}

fn parse_selector(value: &str) -> Option<&'static Selector> {
    // Selectors are fixed literals in this module; parse once per process.
    Selector::parse(value)
        .ok()
        .map(|selector| Box::leak(Box::new(selector)) as &'static Selector)
}

fn title_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<&'static Selector>> = OnceLock::new();
    *SELECTOR.get_or_init(|| parse_selector("title"))
}

fn password_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<&'static Selector>> = OnceLock::new();
    *SELECTOR.get_or_init(|| parse_selector("input[type=password]"))
}

fn semantic_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<&'static Selector>> = OnceLock::new();
    *SELECTOR.get_or_init(|| {
        parse_selector(
            "article, main, p, h1, h2, h3, h4, h5, h6, ul, ol, li, table, blockquote, pre, dl, figure, form",
        )
    })
}

fn mount_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<&'static Selector>> = OnceLock::new();
    *SELECTOR.get_or_init(|| {
        parse_selector(
            "#root, #app, #__next, #__nuxt, [data-reactroot], [ng-app], [data-server-rendered]",
        )
    })
}

fn script_selector() -> Option<&'static Selector> {
    static SELECTOR: OnceLock<Option<&'static Selector>> = OnceLock::new();
    *SELECTOR.get_or_init(|| parse_selector("script[src]"))
}
