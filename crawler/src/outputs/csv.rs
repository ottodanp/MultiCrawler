//! Contract CSV, JSONL, and log exporters with BOM/CRLF/formula hardening.

use std::borrow::Cow;
use std::fs::File;
use std::path::Path;

use crate::api::{ExclusionReason, LinkRow, MatchRow};
use crate::error::CrawlError;
use crate::events::LogEntry;

use super::write_atomic;

/// Header shared by internal and external link CSVs.
pub const LINK_CSV_HEADER: &str =
    "source_url,target_url,anchor_text,kind,source_host,target_host,source_depth";

/// Header for the excluded link CSV, which adds `exclusion_reason`.
pub const EXCLUDED_LINK_CSV_HEADER: &str =
    "source_url,target_url,anchor_text,kind,source_host,target_host,source_depth,exclusion_reason";

/// UTF-8 byte order mark written at the start of every CSV.
pub const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// Prefix spreadsheet-formula text cells with an apostrophe while leaving SQLite raw.
///
/// Spreadsheet applications may trim leading whitespace or control characters
/// before evaluating a cell, so neutralize when the first non-whitespace
/// character is a formula trigger or the value begins with a control prefix.
#[must_use]
pub fn neutralize_formula_cell(value: &str) -> Cow<'_, str> {
    let starts_with_control = value
        .as_bytes()
        .first()
        .is_some_and(|byte| matches!(byte, b'\t' | b'\r' | b'\n') || byte.is_ascii_control());
    let first_significant = value
        .chars()
        .find(|character| !character.is_whitespace() && !character.is_control());
    let dangerous = starts_with_control || matches!(first_significant, Some('=' | '+' | '-' | '@'));
    if dangerous {
        Cow::Owned(format!("'{value}"))
    } else {
        Cow::Borrowed(value)
    }
}

/// Write one link CSV atomically with UTF-8 BOM, CRLF endings, and RFC 4180 quoting.
pub fn write_links_csv_atomic(
    destination: &Path,
    excluded: bool,
    rows: &[LinkRow],
) -> Result<(), CrawlError> {
    write_atomic(destination, |file| {
        write_links_csv(destination, file, excluded, rows)
    })
}

fn write_links_csv(
    destination: &Path,
    file: &mut File,
    excluded: bool,
    rows: &[LinkRow],
) -> Result<(), CrawlError> {
    use std::io::Write as _;

    file.write_all(UTF8_BOM)
        .map_err(|error| storage_error(destination, error))?;
    let mut writer = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .quote_style(csv::QuoteStyle::Necessary)
        .from_writer(file);
    let header = if excluded {
        EXCLUDED_LINK_CSV_HEADER
    } else {
        LINK_CSV_HEADER
    };
    writer
        .write_record(header.split(','))
        .map_err(|error| storage_error(destination, error))?;
    for row in rows {
        let source_url = neutralize_formula_cell(&row.source_url);
        let target_url = neutralize_formula_cell(&row.target_url);
        let anchor_text = neutralize_formula_cell(&row.anchor_text);
        let kind = row.kind.as_str();
        let source_host = neutralize_formula_cell(&row.source_host);
        let target_host = neutralize_formula_cell(&row.target_host);
        let source_depth = row.source_depth.to_string();
        if excluded {
            let reason = row
                .exclusion_reason
                .map(ExclusionReason::as_str)
                .unwrap_or("");
            writer
                .write_record([
                    source_url.as_ref(),
                    target_url.as_ref(),
                    anchor_text.as_ref(),
                    kind,
                    source_host.as_ref(),
                    target_host.as_ref(),
                    source_depth.as_str(),
                    reason,
                ])
                .map_err(|error| storage_error(destination, error))?;
        } else {
            writer
                .write_record([
                    source_url.as_ref(),
                    target_url.as_ref(),
                    anchor_text.as_ref(),
                    kind,
                    source_host.as_ref(),
                    target_host.as_ref(),
                    source_depth.as_str(),
                ])
                .map_err(|error| storage_error(destination, error))?;
        }
    }
    writer
        .flush()
        .map_err(|error| storage_error(destination, error))?;
    Ok(())
}

/// Write the human-readable run log atomically.
pub fn write_log_atomic(destination: &Path, entries: &[LogEntry]) -> Result<(), CrawlError> {
    use std::io::Write as _;

    write_atomic(destination, |file| {
        for entry in entries {
            writeln!(
                file,
                "{} [{}] {}",
                entry.at,
                entry.level.as_str(),
                entry.message
            )
            .map_err(|error| storage_error(destination, error))?;
        }
        Ok(())
    })
}

/// Write `flags/matches.jsonl` atomically with the contract row fields.
pub fn write_matches_jsonl_atomic(destination: &Path, rows: &[MatchRow]) -> Result<(), CrawlError> {
    use std::io::Write as _;

    write_atomic(destination, |file| {
        for row in rows {
            serde_json::to_writer(&mut *file, row)
                .map_err(|error| storage_error(destination, error))?;
            file.write_all(b"\n")
                .map_err(|error| storage_error(destination, error))?;
        }
        Ok(())
    })
}

fn storage_error(path: &Path, error: impl std::fmt::Display) -> CrawlError {
    CrawlError::Storage {
        path: Some(path.to_path_buf()),
        message: error.to_string(),
    }
}
