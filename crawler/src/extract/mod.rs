//! HTML parsing and link/asset extraction.

pub mod css;
pub mod html;
pub mod links;
pub mod shell;

pub use css::extract_css_urls;
pub use html::{RawDocument, RawLink, extract_document, html_visible_text};
pub use links::{AssetRef, ExtractedLink, ExtractedPage, extract_page};
pub use shell::{ShellClassification, classify_shell, is_js_shell};
