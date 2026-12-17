//! HTML parsing and link/asset extraction.

pub mod html;
pub mod links;

pub use html::{RawDocument, RawLink, extract_document};
pub use links::{AssetRef, ExtractedLink, ExtractedPage, extract_page};
