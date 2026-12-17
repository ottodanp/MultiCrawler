//! Windows-safe deterministic URL-to-mirror path mapping (KTD10).
//!
//! Path segments are split before decoding, unsafe characters and trailing
//! dots/spaces are percent-encoded, device names are prefixed, query strings
//! become a hashed suffix, directory URLs map to `index.html`, and relative
//! paths stay under a short-path budget. Final containment is asserted again by
//! the filesystem writer before bytes are published.

use sha2::{Digest, Sha256};
use url::Url;

use crate::error::CrawlError;

/// Maximum encoded length for one path segment before hash shortening.
pub const MAX_SEGMENT_LEN: usize = 80;
/// Maximum relative path length including the leading `mirror/` component.
pub const MAX_RELATIVE_PATH_LEN: usize = 200;

/// What kind of representation a mirror path stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorPathRole {
    /// Selected page representation (HTML/JSON/text pages).
    Page,
    /// Fetched in-scope asset.
    Asset,
}

/// Map a URL to its deterministic base path under `mirror/`.
///
/// For assets, `content_type` chooses a fallback extension when the URL path
/// has none. Pages use `.html` as their fallback extension.
pub fn mirror_path_for_url(
    url: &Url,
    role: MirrorPathRole,
    content_type: Option<&str>,
) -> Result<String, CrawlError> {
    let host = url
        .host_str()
        .ok_or_else(|| invalid_path("URL has no host"))?;
    let host_key = crate::url_scope::scope_host_key(host);
    let host_dir = host_directory(&host_key, url.port());
    let raw_path = url.path();
    let trailing_slash = raw_path.is_empty() || raw_path.ends_with('/');
    let mut segments = Vec::new();
    for raw_segment in raw_path.split('/') {
        if raw_segment.is_empty() {
            continue;
        }
        validate_segment(raw_segment)?;
        segments.push(safe_segment(raw_segment)?);
    }
    let fallback_extension = extension_for_content_type(content_type).unwrap_or(match role {
        MirrorPathRole::Page => "html",
        MirrorPathRole::Asset => "bin",
    });
    let last_segment = if trailing_slash || segments.is_empty() {
        None
    } else {
        segments.pop()
    };
    let file_name = match last_segment {
        Some(last) => {
            if has_extension(&last) {
                last
            } else {
                format!("{last}.{fallback_extension}")
            }
        }
        None => format!("index.{fallback_extension}"),
    };
    let mut filename = safe_file_name(&file_name);
    if let Some(query) = url.query().filter(|query| !query.is_empty()) {
        filename =
            append_before_extension(&filename, &format!("~q{}", short_hash(query.as_bytes())));
    }
    if filename.len() > MAX_SEGMENT_LEN {
        filename = shorten_segment(&filename, MAX_SEGMENT_LEN, true);
    }
    let mut path_parts: Vec<String> = segments
        .into_iter()
        .map(|segment| shorten_segment(&segment, MAX_SEGMENT_LEN, false))
        .collect();
    let mut relative = format!(
        "mirror/{host_dir}/{}{}",
        if path_parts.is_empty() {
            String::new()
        } else {
            format!("{}/", path_parts.join("/"))
        },
        filename
    );
    if relative.len() > MAX_RELATIVE_PATH_LEN {
        // Shrink directory segments first, preserving the file name extension.
        for part in &mut path_parts {
            *part = shorten_segment(part, 24, false);
        }
        relative = format!(
            "mirror/{host_dir}/{}{}",
            if path_parts.is_empty() {
                String::new()
            } else {
                format!("{}/", path_parts.join("/"))
            },
            filename
        );
    }
    if relative.len() > MAX_RELATIVE_PATH_LEN {
        // Collapse the full directory chain into a single hashed directory.
        let dir_hash = short_hash(relative.as_bytes());
        let dir = format!("_d{dir_hash}");
        relative = format!("mirror/{host_dir}/{dir}/{filename}");
    }
    if relative.len() > MAX_RELATIVE_PATH_LEN {
        // Shorten the host directory and filename as a last resort.
        let budget_for_file = MAX_RELATIVE_PATH_LEN
            .saturating_sub("mirror/".len())
            .saturating_sub(host_dir.len())
            .saturating_sub(1);
        let dir = format!("_d{}", short_hash(relative.as_bytes()));
        let remaining = budget_for_file.saturating_sub(dir.len() + 1).max(24);
        if host_dir.len() > 40 {
            let short_host = shorten_segment(&host_dir, 40, false);
            let remaining = MAX_RELATIVE_PATH_LEN
                .saturating_sub("mirror/".len())
                .saturating_sub(short_host.len())
                .saturating_sub(dir.len() + 2)
                .max(24);
            let short_name = shorten_segment(&filename, remaining, true);
            relative = format!("mirror/{short_host}/{dir}/{short_name}");
        } else {
            let short_name = shorten_segment(&filename, remaining, true);
            relative = format!("mirror/{host_dir}/{dir}/{short_name}");
        }
    }
    if relative.len() > MAX_RELATIVE_PATH_LEN || !is_safe_relative_path(&relative) {
        return Err(invalid_path("mapped mirror path exceeds safety budget"));
    }
    Ok(relative)
}

/// Add a deterministic collision suffix before the final file extension while
/// preserving the relative-path length budget.
pub fn collision_suffixed_path(base_relative: &str, seed: &[u8]) -> String {
    let hash = short_hash(seed);
    let (directory, file_name) = match base_relative.rsplit_once('/') {
        Some((directory, file_name)) => (Some(directory), file_name),
        None => (None, base_relative),
    };
    let max_name = MAX_SEGMENT_LEN.min(64);
    let suffix = format!("~c{hash}");
    let extended = append_before_extension(file_name, &suffix);
    let shortened = if extended.len() > max_name {
        shorten_segment_with_extra(&extended, max_name, true, &suffix)
    } else {
        extended
    };
    let candidate = match directory {
        Some(directory) => format!("{directory}/{shortened}"),
        None => shortened,
    };
    fit_path_budget(candidate)
}

fn fit_path_budget(relative: String) -> String {
    if relative.len() <= MAX_RELATIVE_PATH_LEN {
        return relative;
    }
    let components: Vec<&str> = relative.split('/').collect();
    if components.len() < 3 {
        return shorten_segment(&relative, MAX_RELATIVE_PATH_LEN, true);
    }
    let prefix = components[0];
    let host = components[1];
    let file_name = components[components.len() - 1];
    let path_hash = short_hash(relative.as_bytes());
    let directory = format!("_d{path_hash}");
    let candidate = format!("{prefix}/{host}/{directory}/{file_name}");
    if candidate.len() <= MAX_RELATIVE_PATH_LEN {
        return candidate;
    }
    let short_host = shorten_segment(host, 32, false);
    let candidate = format!("{prefix}/{short_host}/{directory}/{file_name}");
    if candidate.len() <= MAX_RELATIVE_PATH_LEN {
        return candidate;
    }
    let fixed = format!("{prefix}/{short_host}/{directory}/");
    let remaining = MAX_RELATIVE_PATH_LEN.saturating_sub(fixed.len()).max(16);
    let candidate = format!("{fixed}{}", shorten_segment(file_name, remaining, true));
    if candidate.len() <= MAX_RELATIVE_PATH_LEN {
        return candidate;
    }
    let compact = format!("{prefix}/{directory}/");
    let remaining = MAX_RELATIVE_PATH_LEN.saturating_sub(compact.len()).max(16);
    format!("{compact}{}", shorten_segment(file_name, remaining, true))
}

/// Validate that a run-relative path is safe and uses forward slashes without
/// traversal, absolute prefixes, or Windows-unsafe components.
#[must_use]
pub fn is_safe_relative_path(relative: &str) -> bool {
    if relative.is_empty() || relative.starts_with('/') || relative.contains('\\') {
        return false;
    }
    if relative.contains(':') || relative.ends_with('.') || relative.ends_with(' ') {
        return false;
    }
    for component in relative.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return false;
        }
        if component.chars().any(|character| {
            character.is_control() || matches!(character, '<' | '>' | '"' | '|' | '?' | '*')
        }) {
            return false;
        }
    }
    true
}

fn host_directory(host_key: &str, port: Option<u16>) -> String {
    let mut safe = String::new();
    for byte in host_key.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
            safe.push(char::from(*byte));
        } else {
            safe.push('%');
            safe.push(char::from(hex_char(byte >> 4)));
            safe.push(char::from(hex_char(byte & 0x0f)));
        }
    }
    while safe.ends_with('.') || safe.ends_with(' ') {
        safe.pop();
    }
    if safe.is_empty() {
        safe.push_str("host");
    }
    if is_reserved_device_name(&safe) {
        safe.insert(0, '_');
    }
    if let Some(port) = port {
        safe.push_str(&format!("~p{port}"));
    }
    safe
}

fn validate_segment(raw: &str) -> Result<(), CrawlError> {
    if raw == "." || raw == ".." {
        return Err(invalid_path("dot segment is not allowed in mirror paths"));
    }
    let decoded = percent_decode_bytes(raw);
    let decoded_text = String::from_utf8_lossy(&decoded);
    if decoded_text == "." || decoded_text == ".." {
        return Err(invalid_path(
            "encoded dot segment is not allowed in mirror paths",
        ));
    }
    if decoded_text.contains('/') || decoded_text.contains('\\') {
        let has_dot_component = decoded_text
            .split(['/', '\\'])
            .any(|component| component == "." || component == "..");
        if has_dot_component {
            return Err(invalid_path(
                "encoded separator traversal is not allowed in mirror paths",
            ));
        }
    }
    Ok(())
}

fn safe_segment(raw: &str) -> Result<String, CrawlError> {
    let mut trailing_dots = 0_usize;
    let chars: Vec<char> = raw.chars().collect();
    while trailing_dots < chars.len()
        && (chars[chars.len() - 1 - trailing_dots] == '.'
            || chars[chars.len() - 1 - trailing_dots].is_whitespace())
    {
        trailing_dots += 1;
    }
    let trailing_start = chars.len() - trailing_dots;
    let mut encoded = String::with_capacity(raw.len());
    let mut index = 0_usize;
    while index < chars.len() {
        let character = chars[index];
        let trailing = index >= trailing_start;
        if character == '%'
            && index + 2 < chars.len()
            && chars[index + 1].is_ascii_hexdigit()
            && chars[index + 2].is_ascii_hexdigit()
        {
            encoded.push('%');
            encoded.push(chars[index + 1]);
            encoded.push(chars[index + 2]);
            index += 3;
            continue;
        }
        if trailing && character == '.' {
            encoded.push_str("%2E");
        } else if trailing && character.is_whitespace() {
            encoded.push_str("%20");
        } else if is_safe_ascii(character) {
            encoded.push(character);
        } else {
            let mut buffer = [0_u8; 4];
            for byte in character.encode_utf8(&mut buffer).as_bytes() {
                encoded.push('%');
                encoded.push(char::from(hex_char(byte >> 4)));
                encoded.push(char::from(hex_char(byte & 0x0f)));
            }
        }
        index += 1;
    }
    if encoded.is_empty() {
        return Err(invalid_path("empty mirror path segment"));
    }
    if is_reserved_device_name_for_segment(&encoded) {
        encoded.insert(0, '_');
    }
    Ok(encoded)
}

fn safe_file_name(name: &str) -> String {
    let mut trailing_dots = 0_usize;
    let bytes = name.as_bytes();
    while trailing_dots < bytes.len()
        && (bytes[bytes.len() - 1 - trailing_dots] == b'.'
            || bytes[bytes.len() - 1 - trailing_dots] == b' ')
    {
        trailing_dots += 1;
    }
    let trailing_start = bytes.len() - trailing_dots;
    let mut encoded = String::with_capacity(name.len());
    let mut index = 0_usize;
    while index < name.len() {
        let byte = bytes[index];
        if byte == b'%' {
            // Keep already encoded triplets (and stray percent signs) as-is.
            encoded.push('%');
            index += 1;
            continue;
        }
        if index >= trailing_start && byte == b'.' {
            encoded.push_str("%2E");
        } else if index >= trailing_start && byte == b' ' {
            encoded.push_str("%20");
        } else if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(hex_char(byte >> 4)));
            encoded.push(char::from(hex_char(byte & 0x0f)));
        }
        index += 1;
    }
    if is_reserved_device_name_for_segment(&encoded) {
        encoded.insert(0, '_');
    }
    encoded
}

fn is_safe_ascii(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.' | '~')
}

fn is_reserved_device_name_for_segment(segment: &str) -> bool {
    let base = segment.split('.').next().unwrap_or(segment);
    let base = base.trim_end_matches([' ', '.']);
    is_reserved_device_name(base)
}

fn is_reserved_device_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || upper.strip_prefix("COM").is_some_and(|suffix| {
            suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit() && suffix != "0"
        })
        || upper.strip_prefix("LPT").is_some_and(|suffix| {
            suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit() && suffix != "0"
        })
}

fn has_extension(segment: &str) -> bool {
    match segment.rfind('.') {
        Some(position) if position > 0 && position + 1 < segment.len() => {
            let extension = &segment[position + 1..];
            !extension.is_empty()
                && extension.len() <= 16
                && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
        }
        _ => false,
    }
}

fn append_before_extension(name: &str, suffix: &str) -> String {
    if let Some(position) = name.rfind('.')
        && position > 0
    {
        format!("{}{}{}", &name[..position], suffix, &name[position..])
    } else {
        format!("{name}{suffix}")
    }
}

fn shorten_segment(segment: &str, max_len: usize, is_file: bool) -> String {
    if segment.len() <= max_len {
        return segment.to_owned();
    }
    let hash = short_hash(segment.as_bytes());
    let extra = format!("~h{hash}");
    shorten_segment_with_extra(segment, max_len, is_file, &extra)
}

fn shorten_segment_with_extra(segment: &str, max_len: usize, is_file: bool, extra: &str) -> String {
    if segment.len() <= max_len {
        return segment.to_owned();
    }
    let mut extension = "";
    let mut stem = segment;
    if is_file
        && let Some(position) = segment.rfind('.')
        && position > 0
        && segment.len() - position <= 16
    {
        extension = &segment[position..];
        stem = &segment[..position];
    }
    let suffix = format!("{extra}{extension}");
    if suffix.len() >= max_len {
        let hash = short_hash(segment.as_bytes());
        let compact = format!("~h{hash}");
        return compact.chars().take(max_len).collect();
    }
    let keep = max_len - suffix.len();
    let mut prefix = String::new();
    for character in stem.chars() {
        if prefix.len() + character.len_utf8() > keep {
            break;
        }
        prefix.push(character);
    }
    format!("{prefix}{suffix}")
}

fn extension_for_content_type(content_type: Option<&str>) -> Option<&'static str> {
    let mime = crate::flags::parse_mime(content_type)?;
    Some(match mime.as_str() {
        "text/html" | "application/xhtml+xml" => "html",
        "text/css" => "css",
        "application/javascript" | "text/javascript" => "js",
        "application/json" | "text/json" => "json",
        "text/plain" => "txt",
        "text/xml" | "application/xml" => "xml",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        "font/woff" => "woff",
        "font/woff2" => "woff2",
        "font/ttf" => "ttf",
        "font/otf" => "otf",
        "application/pdf" => "pdf",
        "application/wasm" => "wasm",
        "audio/mpeg" => "mp3",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        _ => return None,
    })
}

fn percent_decode_bytes(raw: &str) -> Vec<u8> {
    let bytes = raw.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0_usize;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            output.push((high << 4) | low);
            index += 3;
            continue;
        }
        output.push(bytes[index]);
        index += 1;
    }
    output
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

const fn hex_char(value: u8) -> u8 {
    match value {
        0..=9 => b'0' + value,
        10..=15 => b'A' + (value - 10),
        _ => b'0',
    }
}

fn short_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut output = String::with_capacity(16);
    for byte in &digest[..8] {
        output.push(char::from(hex_char(byte >> 4)));
        output.push(char::from(hex_char(byte & 0x0f)));
    }
    output
}

fn invalid_path(message: &str) -> CrawlError {
    CrawlError::InvalidConfig {
        field: "mirror_path".to_owned(),
        message: message.to_owned(),
    }
}
