//! Bounded flag scanning: pattern compilation, standards-order text decoding,
//! Aho-Corasick literal matching, and `regex`-only regex matching.
//!
//! Raw matched values never enter logs or diagnostics. The scanner returns
//! structured rows that are stored in SQLite and exported to
//! `flags/matches.jsonl`.

use aho_corasick::{AhoCorasick, MatchKind};
use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{Encoding, UTF_8};
use regex::{Regex, RegexSet};

use crate::api::MatchRow;
use crate::config::{
    MAX_PATTERN_BYTES, MAX_REGEX_COMPILED_BYTES, PatternKind, PatternSet, compile_bounded_regex,
};
use crate::error::CrawlError;

/// Maximum matches recorded for one pattern on one page.
pub const MAX_MATCHES_PER_PATTERN: usize = 50;
/// Maximum matches recorded for one page across every pattern.
pub const MAX_MATCHES_PER_PAGE: usize = 500;
/// Maximum decoded text prefix scanned per page (5 MiB).
pub const MAX_SCAN_TEXT_BYTES: usize = 5 * 1024 * 1024;
/// Maximum literal patterns allowed in one pattern set.
pub const MAX_LITERAL_PATTERNS: usize = crate::config::MAX_LITERAL_PATTERNS_PER_SET;
/// Maximum regex patterns allowed in one pattern set.
pub const MAX_REGEX_PATTERNS: usize = crate::config::MAX_REGEX_PATTERNS_PER_SET;
/// Characters of context kept on each side of a match before collapsing.
pub const CONTEXT_SURROUND_CHARS: usize = 60;
/// Hard character cap for a context snippet.
pub const MAX_CONTEXT_CHARS: usize = 300;

/// Maximum pattern length in bytes.
pub const MAX_PATTERN_LENGTH: usize = MAX_PATTERN_BYTES;

/// Outcome recorded for one page's flag scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScanOutcome {
    /// Scan completed over the full decoded prefix.
    Scanned,
    /// Page exceeded the 5 MiB decoded text cap and was scanned on its prefix.
    Partial,
    /// Response was binary or a non-textual content type.
    NonText,
    /// Scan could not complete; no match values are logged.
    Failed,
}

impl ScanOutcome {
    /// Store representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scanned => "scanned",
            Self::Partial => "partial",
            Self::NonText => "non_text",
            Self::Failed => "failed",
        }
    }

    /// Parse a stored outcome.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "scanned" => Some(Self::Scanned),
            "partial" => Some(Self::Partial),
            "non_text" => Some(Self::NonText),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// A decoded response body or selected rendered representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedBody {
    /// Decoded UTF-8 text.
    pub text: String,
    /// Encoding label selected by the decoding order.
    pub encoding: String,
    /// Whether invalid input produced replacement characters.
    pub replacement_chars: bool,
    /// Whether the content type and byte sniffing classify this as text.
    pub is_text: bool,
}

/// Result of scanning one page representation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PageScanResult {
    /// Match rows with `pattern_set`, `pattern`, `kind`, `url`, `host`, `match`, `context`.
    pub matches: Vec<MatchRow>,
    /// Coverage outcome for the page.
    pub outcome: Option<ScanOutcome>,
    /// Whether any per-pattern or per-page cap truncated matches.
    pub truncated: bool,
    /// Encoding used to decode an HTTP body.
    pub encoding: Option<String>,
    /// Whether invalid bytes became replacement characters.
    pub replacement_chars: bool,
}

/// Compiled pattern sets ready for linear-time page scans.
#[derive(Debug, Clone)]
pub struct CompiledPatternSets {
    sets: Vec<CompiledSet>,
    pattern_count: usize,
}

#[derive(Debug, Clone)]
struct CompiledSet {
    name: String,
    patterns: Vec<CompiledPattern>,
    insensitive_literals: Option<AhoCorasick>,
    insensitive_indices: Vec<usize>,
    sensitive_literals: Option<AhoCorasick>,
    sensitive_indices: Vec<usize>,
    regex_prefilter: Option<RegexSet>,
    regex_indices: Vec<usize>,
    regexes: Vec<Option<Regex>>,
}

#[derive(Debug, Clone)]
struct CompiledPattern {
    pattern: String,
    kind: PatternKind,
    case_sensitive: bool,
}

impl CompiledPatternSets {
    /// Validate and compile every pattern set in the frozen spec.
    pub fn compile(sets: &[PatternSet]) -> Result<Self, CrawlError> {
        let mut compiled_sets = Vec::with_capacity(sets.len());
        let mut pattern_count = 0_usize;
        for (set_index, set) in sets.iter().enumerate() {
            set.validate_with_prefix(&format!("pattern_sets[{set_index}]"))?;
            let mut patterns = Vec::with_capacity(set.patterns.len());
            for pattern in &set.patterns {
                patterns.push(CompiledPattern {
                    pattern: pattern.pattern.clone(),
                    kind: pattern.kind,
                    case_sensitive: pattern.case_sensitive,
                });
            }
            pattern_count += patterns.len();

            let mut insensitive_patterns = Vec::new();
            let mut insensitive_indices = Vec::new();
            let mut sensitive_patterns = Vec::new();
            let mut sensitive_indices = Vec::new();
            let mut regex_strings = Vec::new();
            let mut regex_indices = Vec::new();
            let mut regexes = vec![None; patterns.len()];
            for (pattern_index, pattern) in patterns.iter().enumerate() {
                match pattern.kind {
                    PatternKind::Literal if pattern.case_sensitive => {
                        sensitive_patterns.push(pattern.pattern.clone());
                        sensitive_indices.push(pattern_index);
                    }
                    PatternKind::Literal => {
                        insensitive_patterns.push(pattern.pattern.to_lowercase());
                        insensitive_indices.push(pattern_index);
                    }
                    PatternKind::Regex => {
                        let field =
                            format!("pattern_sets[{set_index}].patterns[{pattern_index}].pattern");
                        let regex = compile_bounded_regex(&field, &pattern.pattern)?;
                        regexes[pattern_index] = Some(regex);
                        regex_strings.push(pattern.pattern.clone());
                        regex_indices.push(pattern_index);
                    }
                }
            }
            let build_ac =
                |list: &[String], field: String| -> Result<Option<AhoCorasick>, CrawlError> {
                    if list.is_empty() {
                        return Ok(None);
                    }
                    AhoCorasick::builder()
                        .match_kind(MatchKind::Standard)
                        .build(list)
                        .map(Some)
                        .map_err(|error| CrawlError::InvalidConfig {
                            field,
                            message: format!("failed to compile literal pattern set: {error}"),
                        })
                };
            let insensitive_literals = build_ac(
                &insensitive_patterns,
                format!("pattern_sets[{set_index}].patterns"),
            )?;
            let sensitive_literals = build_ac(
                &sensitive_patterns,
                format!("pattern_sets[{set_index}].patterns"),
            )?;
            let regex_prefilter = if regex_strings.is_empty() {
                None
            } else {
                Some(
                    regex::RegexSetBuilder::new(&regex_strings)
                        .size_limit(MAX_REGEX_COMPILED_BYTES)
                        .dfa_size_limit(MAX_REGEX_COMPILED_BYTES)
                        .build()
                        .map_err(|error| CrawlError::InvalidConfig {
                            field: format!("pattern_sets[{set_index}].patterns"),
                            message: format!("failed to compile regex pattern set: {error}"),
                        })?,
                )
            };
            compiled_sets.push(CompiledSet {
                name: set.name.clone(),
                patterns,
                insensitive_literals,
                insensitive_indices,
                sensitive_literals,
                sensitive_indices,
                regex_prefilter,
                regexes,
                regex_indices,
            });
        }
        Ok(Self {
            sets: compiled_sets,
            pattern_count,
        })
    }

    /// Whether any pattern set was configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    /// Number of compiled pattern sets.
    #[must_use]
    pub fn set_count(&self) -> usize {
        self.sets.len()
    }

    /// Total number of compiled patterns across all sets.
    #[must_use]
    pub fn pattern_count(&self) -> usize {
        self.pattern_count
    }

    /// Pattern set names and pattern counts for secret-free startup logs.
    #[must_use]
    pub fn summaries(&self) -> Vec<(String, usize)> {
        self.sets
            .iter()
            .map(|set| (set.name.clone(), set.patterns.len()))
            .collect()
    }
}

/// Whether a MIME type is on the v1 textual scan allowlist.
#[must_use]
pub fn is_textual_mime(mime: &str) -> bool {
    let mime = mime.trim().to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "text/html"
            | "application/xhtml+xml"
            | "application/xml"
            | "text/xml"
            | "application/json"
            | "text/json"
            | "text/plain"
    ) || mime.ends_with("+xml")
        || mime.ends_with("+json")
}

/// Extract the lowercased MIME type from a `Content-Type` header value.
#[must_use]
pub fn parse_mime(content_type: Option<&str>) -> Option<String> {
    let value = content_type?;
    let mime = value.split(';').next().unwrap_or_default().trim();
    if mime.is_empty() {
        None
    } else {
        Some(mime.to_ascii_lowercase())
    }
}

/// Decode a response body using BOM, transport charset, HTML meta prescan,
/// `chardetng`, and `encoding_rs` lossy decoding, bounded to the supplied bytes.
#[must_use]
pub fn decode_body(content_type: Option<&str>, body: &[u8]) -> DecodedBody {
    let mime = parse_mime(content_type);
    let textual = mime.as_deref().is_some_and(is_textual_mime);
    let transport_charset = parse_charset(content_type);
    let is_html = matches!(mime.as_deref(), Some("text/html" | "application/xhtml+xml"));
    let (text, encoding, replacement_chars) =
        if let Some((encoding, bom_len)) = Encoding::for_bom(body) {
            let (decoded, had_errors) = encoding.decode_without_bom_handling(&body[bom_len..]);
            (decoded.into_owned(), encoding.name().to_owned(), had_errors)
        } else if let Some(label) = transport_charset.as_deref() {
            match Encoding::for_label_no_replacement(label.as_bytes()) {
                Some(encoding) => {
                    let (decoded, had_errors) = encoding.decode_without_bom_handling(body);
                    (decoded.into_owned(), encoding.name().to_owned(), had_errors)
                }
                None => decode_detected(body, is_html),
            }
        } else if is_html {
            if let Some(label) = prescan_meta_charset(body) {
                match Encoding::for_label_no_replacement(label.as_bytes()) {
                    Some(encoding) => {
                        let (decoded, had_errors) = encoding.decode_without_bom_handling(body);
                        (decoded.into_owned(), encoding.name().to_owned(), had_errors)
                    }
                    None => decode_detected(body, is_html),
                }
            } else {
                decode_detected(body, is_html)
            }
        } else {
            decode_detected(body, is_html)
        };
    let is_text = textual && !looks_binary(&text);
    DecodedBody {
        text,
        encoding,
        replacement_chars,
        is_text,
    }
}

fn decode_detected(body: &[u8], _is_html: bool) -> (String, String, bool) {
    if body.is_empty() {
        return (String::new(), UTF_8.name().to_owned(), false);
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(body, true);
    let guessed = detector.guess(None, Utf8Detection::Allow);
    // Lossy UTF-8 fallback bounds output and replaces invalid bytes.
    let (decoded, had_errors) = guessed.decode_without_bom_handling(body);
    (decoded.into_owned(), guessed.name().to_owned(), had_errors)
}

/// Parse a `charset=` parameter from a `Content-Type` header value.
#[must_use]
pub fn parse_charset(content_type: Option<&str>) -> Option<String> {
    let value = content_type?;
    for part in value.split(';').skip(1) {
        let part = part.trim();
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("charset") {
            let label = value.trim().trim_matches('"').trim_matches('\'').trim();
            if !label.is_empty() {
                return Some(label.to_owned());
            }
        }
    }
    None
}

/// Prescan the first 4 KiB of an HTML document for a meta charset label.
#[must_use]
pub fn prescan_meta_charset(body: &[u8]) -> Option<String> {
    let limit = body.len().min(4096);
    let text = String::from_utf8_lossy(&body[..limit]);
    let lower = text.to_ascii_lowercase();
    let mut search_from = 0_usize;
    while let Some(relative) = lower[search_from..].find("<meta") {
        let start = search_from + relative;
        let rest = &lower[start + 5..];
        let tag_end = rest.find('>').unwrap_or(rest.len());
        let tag = &rest[..tag_end];
        if let Some(label) = charset_from_meta_tag(tag, &text[start + 5..start + 5 + tag_end]) {
            return Some(label);
        }
        search_from = start + 5 + tag_end.saturating_add(1);
        if search_from >= lower.len() {
            break;
        }
    }
    None
}

fn charset_from_meta_tag(_tag_lower: &str, tag_original: &str) -> Option<String> {
    let attributes = parse_html_attributes(tag_original);
    for (name, value) in &attributes {
        if name == "charset" {
            let value = value.trim().trim_matches('"').trim_matches('\'').trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    for (name, value) in &attributes {
        if name == "content" {
            let lower = value.to_ascii_lowercase();
            if let Some(charset_pos) = lower.find("charset") {
                let rest = &value[charset_pos + "charset".len()..];
                if let Some(rest) = rest.trim_start().strip_prefix('=') {
                    let label = rest
                        .trim_start()
                        .trim_matches('"')
                        .trim_matches('\'')
                        .split([';', ' ', '\t', '\r', '\n'])
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !label.is_empty() {
                        return Some(label.to_owned());
                    }
                }
            }
        }
    }
    None
}

fn parse_html_attributes(tag: &str) -> Vec<(String, String)> {
    let mut attributes = Vec::new();
    let bytes = tag.as_bytes();
    let mut index = 0_usize;
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b'/') {
            index += 1;
        }
        let name_start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && !matches!(bytes[index], b'=' | b'/' | b'>')
        {
            index += 1;
        }
        if index == name_start {
            break;
        }
        let name = tag[name_start..index].to_ascii_lowercase();
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let mut value = String::new();
        if index < bytes.len() && bytes[index] == b'=' {
            index += 1;
            while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                index += 1;
            }
            if index < bytes.len() && matches!(bytes[index], b'"' | b'\'') {
                let quote = bytes[index];
                index += 1;
                let value_start = index;
                while index < bytes.len() && bytes[index] != quote {
                    index += 1;
                }
                value = tag[value_start..index].to_owned();
                if index < bytes.len() {
                    index += 1;
                }
            } else {
                let value_start = index;
                while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
                    index += 1;
                }
                value = tag[value_start..index].to_owned();
            }
        }
        attributes.push((name, value));
    }
    attributes
}

fn looks_binary(text: &str) -> bool {
    if text.contains('\0') {
        return true;
    }
    let mut total = 0_usize;
    let mut controls = 0_usize;
    for character in text.chars().take(16 * 1024) {
        total += 1;
        if character.is_control() && !matches!(character, '\t' | '\n' | '\r' | '\u{0c}') {
            controls += 1;
        }
    }
    total > 0 && controls.saturating_mul(20) > total
}

/// Scan an HTTP page body, applying the media-type allowlist, decoding, and caps.
#[must_use]
pub fn scan_http_page(
    compiled: &CompiledPatternSets,
    url: &str,
    host: &str,
    content_type: Option<&str>,
    body: &[u8],
) -> PageScanResult {
    if compiled.is_empty() {
        return PageScanResult::default();
    }
    let decoded = decode_body(content_type, body);
    if !decoded.is_text {
        return PageScanResult {
            matches: Vec::new(),
            outcome: Some(ScanOutcome::NonText),
            truncated: false,
            encoding: Some(decoded.encoding),
            replacement_chars: decoded.replacement_chars,
        };
    }
    let is_html = matches!(
        parse_mime(content_type).as_deref(),
        Some("text/html" | "application/xhtml+xml")
    );
    let mut result = if is_html {
        scan_html_representation(compiled, url, host, &decoded.text)
    } else {
        scan_text_inner(compiled, url, host, &decoded.text)
    };
    result.encoding = Some(decoded.encoding);
    result.replacement_chars = decoded.replacement_chars;
    result
}

/// Scan an HTML selected representation (for example rendered DOM), matching
/// against its visible text so text split across inline tags still matches.
#[must_use]
pub fn scan_html_page(
    compiled: &CompiledPatternSets,
    url: &str,
    host: &str,
    html: &str,
) -> PageScanResult {
    if compiled.is_empty() {
        return PageScanResult::default();
    }
    if looks_binary(html) {
        return PageScanResult {
            matches: Vec::new(),
            outcome: Some(ScanOutcome::NonText),
            truncated: false,
            encoding: None,
            replacement_chars: false,
        };
    }
    scan_html_representation(compiled, url, host, html)
}

fn scan_html_representation(
    compiled: &CompiledPatternSets,
    url: &str,
    host: &str,
    html: &str,
) -> PageScanResult {
    let raw_partial = html.len() > MAX_SCAN_TEXT_BYTES;
    let prefix = floor_char_boundary(html, MAX_SCAN_TEXT_BYTES);
    let visible = crate::extract::html::html_visible_text(prefix);
    let mut result = scan_text_inner(compiled, url, host, &visible);
    if raw_partial {
        result.outcome = Some(ScanOutcome::Partial);
    }
    result
}

/// Scan an already-decoded plain-text selected representation.
#[must_use]
pub fn scan_text_page(
    compiled: &CompiledPatternSets,
    url: &str,
    host: &str,
    text: &str,
) -> PageScanResult {
    if compiled.is_empty() {
        return PageScanResult::default();
    }
    if looks_binary(text) {
        return PageScanResult {
            matches: Vec::new(),
            outcome: Some(ScanOutcome::NonText),
            truncated: false,
            encoding: None,
            replacement_chars: false,
        };
    }
    scan_text_inner(compiled, url, host, text)
}

fn scan_text_inner(
    compiled: &CompiledPatternSets,
    url: &str,
    host: &str,
    text: &str,
) -> PageScanResult {
    let partial = text.len() > MAX_SCAN_TEXT_BYTES;
    let scan_text = if partial {
        floor_char_boundary(text, MAX_SCAN_TEXT_BYTES)
    } else {
        text
    };
    let total_matches = MAX_MATCHES_PER_PAGE;
    let per_pattern = MAX_MATCHES_PER_PATTERN;
    let (lowered, lower_map) = if compiled
        .sets
        .iter()
        .any(|set| set.insensitive_literals.is_some())
    {
        lowercase_with_map(scan_text)
    } else {
        (String::new(), Vec::new())
    };

    let mut matches = Vec::new();
    let mut truncated = false;
    'sets: for set in &compiled.sets {
        let mut occurrences: Vec<Vec<(usize, usize)>> = vec![Vec::new(); set.patterns.len()];

        if let Some(ac) = &set.sensitive_literals {
            for mat in ac.find_overlapping_iter(scan_text) {
                let Some(&pattern_index) = set.sensitive_indices.get(mat.pattern().as_usize())
                else {
                    continue;
                };
                if mat.start() < mat.end() {
                    occurrences[pattern_index].push((mat.start(), mat.end()));
                }
            }
        }
        if let Some(ac) = &set.insensitive_literals {
            for mat in ac.find_overlapping_iter(lowered.as_str()) {
                let Some(&pattern_index) = set.insensitive_indices.get(mat.pattern().as_usize())
                else {
                    continue;
                };
                let start = mat.start();
                let end = mat.end();
                if start >= end || end > lower_map.len() {
                    continue;
                }
                let original_start = lower_map[start].0;
                let original_end = lower_map[end - 1].1;
                if original_end <= original_start
                    || original_end > scan_text.len()
                    || !scan_text.is_char_boundary(original_start)
                    || !scan_text.is_char_boundary(original_end)
                {
                    continue;
                }
                occurrences[pattern_index].push((original_start, original_end));
            }
        }
        if let Some(prefilter) = &set.regex_prefilter {
            let matched_ids: Vec<usize> = prefilter.matches(scan_text).into_iter().collect();
            if !matched_ids.is_empty() {
                for set_regex_index in matched_ids {
                    let Some(&pattern_index) = set.regex_indices.get(set_regex_index) else {
                        continue;
                    };
                    let Some(Some(regex)) = set.regexes.get(pattern_index) else {
                        continue;
                    };
                    for mat in regex.find_iter(scan_text) {
                        if mat.start() < mat.end() {
                            occurrences[pattern_index].push((mat.start(), mat.end()));
                        }
                    }
                }
            }
        }
        for found in &mut occurrences {
            found.sort_unstable();
            found.dedup();
        }

        for (pattern_index, pattern) in set.patterns.iter().enumerate() {
            let found = &occurrences[pattern_index];
            for (emitted, &(start, end)) in found.iter().enumerate() {
                if emitted >= per_pattern {
                    truncated = true;
                    break;
                }
                if matches.len() >= total_matches {
                    truncated = true;
                    break 'sets;
                }
                let match_text = scan_text.get(start..end).unwrap_or_default().to_owned();
                let context = build_context(scan_text, start, end);
                matches.push(MatchRow {
                    pattern_set: set.name.clone(),
                    pattern: pattern.pattern.clone(),
                    kind: pattern.kind,
                    url: url.to_owned(),
                    host: host.to_owned(),
                    r#match: match_text,
                    context,
                });
            }
        }
    }
    PageScanResult {
        matches,
        outcome: Some(if partial {
            ScanOutcome::Partial
        } else {
            ScanOutcome::Scanned
        }),
        truncated,
        encoding: None,
        replacement_chars: false,
    }
}

fn floor_char_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn lowercase_with_map(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut lowered = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len());
    for (index, character) in text.char_indices() {
        let end = index + character.len_utf8();
        for lowered_char in character.to_lowercase() {
            let before = lowered.len();
            lowered.push(lowered_char);
            let added = lowered.len() - before;
            for _ in 0..added {
                map.push((index, end));
            }
        }
    }
    (lowered, map)
}

fn build_context(text: &str, start: usize, end: usize) -> String {
    let before_start = text[..start]
        .char_indices()
        .rev()
        .nth(CONTEXT_SURROUND_CHARS - 1)
        .map_or(0, |(index, _)| index);
    let after_end = text[end..]
        .char_indices()
        .nth(CONTEXT_SURROUND_CHARS)
        .map_or(text.len(), |(index, _)| end + index);
    let snippet = &text[before_start..after_end];
    let collapsed = snippet.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(MAX_CONTEXT_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowercase_map_handles_expanding_characters() {
        let (lowered, map) = lowercase_with_map("A\u{0130}B");
        assert_eq!(lowered, "ai\u{0307}b");
        assert_eq!(map.len(), lowered.len());
        assert_eq!(map[0], (0, 1));
        assert_eq!(map[2], (1, 3));
    }

    #[test]
    fn binary_sniff_rejects_nul_and_control_heavy_text() {
        assert!(looks_binary("abc\0def"));
        assert!(!looks_binary("normal text\nwith tabs\t"));
        assert!(looks_binary("\u{0001}\u{0002}\u{0003}\u{0004}"));
    }

    #[test]
    fn meta_prescan_reads_both_charset_forms() {
        assert_eq!(
            prescan_meta_charset(b"<html><head><meta charset=windows-1252></head></html>"),
            Some("windows-1252".to_owned())
        );
        assert_eq!(
            prescan_meta_charset(
                b"<meta http-equiv=\"content-type\" content=\"text/html; charset=shift_jis\">"
            ),
            Some("shift_jis".to_owned())
        );
    }
}
