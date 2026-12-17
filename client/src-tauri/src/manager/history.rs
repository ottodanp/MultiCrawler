//! Run history listing with state/host filters and opaque cursor pagination.

use multicrawler_crawler::RunState;
use serde::{Deserialize, Serialize};

use crate::db::RunListQuery;
use crate::error::CmdError;

use super::RunManager;
use super::run_handle::RunSummary;

/// Default page size for `list_runs`.
pub const DEFAULT_RUN_PAGE_LIMIT: u32 = 50;
/// Maximum accepted page size for `list_runs`.
pub const MAX_RUN_PAGE_LIMIT: u32 = 200;

/// One cursor page of run history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunPage {
    pub items: Vec<RunSummary>,
    pub next_cursor: Option<String>,
}

impl RunManager {
    /// List run history newest-first with optional state and host filters.
    pub async fn list_runs(
        &self,
        state: Option<&str>,
        host: Option<&str>,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<RunPage, CmdError> {
        let state_filter = match state {
            Some(raw) => {
                let trimmed = raw.trim();
                let parsed = RunState::parse(trimmed).ok_or_else(|| {
                    CmdError::validation("state", "state must be a valid run state")
                })?;
                Some(parsed)
            }
            None => None,
        };
        let host_filter = match host {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(CmdError::validation("host", "host must not be empty"));
                }
                Some(normalize_host_filter(trimmed))
            }
            None => None,
        };
        let limit = match limit {
            Some(value) if !(1..=MAX_RUN_PAGE_LIMIT).contains(&value) => {
                return Err(CmdError::validation(
                    "limit",
                    format!("limit must be between 1 and {MAX_RUN_PAGE_LIMIT}"),
                ));
            }
            Some(value) => value as usize,
            None => DEFAULT_RUN_PAGE_LIMIT as usize,
        };
        let cursor = match cursor {
            Some(raw) => Some(decode_cursor(raw)?),
            None => None,
        };

        let mut rows = self
            .inner
            .db
            .list_runs(RunListQuery {
                state: state_filter,
                host: host_filter,
                cursor: cursor.clone(),
                limit,
            })
            .await?;
        let has_more = rows.len() > limit;
        if has_more {
            rows.truncate(limit);
        }
        let next_cursor = if has_more {
            rows.last()
                .map(|row| encode_cursor(&row.created_at, &row.run_id))
        } else {
            None
        };
        let mut items = Vec::with_capacity(rows.len());
        for stored in rows {
            let mut summary = RunSummary::from(stored);
            if let Some(handle) = self.active_handle(&summary.run_id) {
                let snapshot = handle.snapshot().await.map_err(CmdError::from)?;
                summary.overlay_snapshot(&snapshot);
            }
            items.push(summary);
        }
        Ok(RunPage { items, next_cursor })
    }
}

fn normalize_host_filter(host: &str) -> String {
    let mut normalized = host.to_ascii_lowercase();
    if let Some(stripped) = normalized.strip_suffix('.') {
        normalized = stripped.to_owned();
    }
    multicrawler_crawler::registrable_domain_for_host(&normalized).unwrap_or(normalized)
}

fn encode_cursor(created_at: &str, run_id: &str) -> String {
    format!(
        "v1:{}.{}",
        hex_encode(created_at.as_bytes()),
        hex_encode(run_id.as_bytes())
    )
}

fn decode_cursor(raw: &str) -> Result<(String, String), CmdError> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("v1:") else {
        return Err(invalid_cursor());
    };
    let Some((created_hex, run_hex)) = rest.split_once('.') else {
        return Err(invalid_cursor());
    };
    let created = String::from_utf8(hex_decode(created_hex)?).map_err(|_| invalid_cursor())?;
    let run_id = String::from_utf8(hex_decode(run_hex)?).map_err(|_| invalid_cursor())?;
    if created.is_empty() || run_id.is_empty() || run_id.contains('|') {
        return Err(invalid_cursor());
    }
    Ok((created, run_id))
}

fn invalid_cursor() -> CmdError {
    CmdError::validation("cursor", "invalid cursor")
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(HEX[(byte >> 4) as usize]));
        output.push(char::from(HEX[(byte & 0x0f) as usize]));
    }
    output
}

fn hex_decode(raw: &str) -> Result<Vec<u8>, CmdError> {
    if raw.is_empty() || !raw.len().is_multiple_of(2) {
        return Err(invalid_cursor());
    }
    let bytes = raw.as_bytes();
    let mut output = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let high = hex_value(pair[0]).ok_or_else(invalid_cursor)?;
        let low = hex_value(pair[1]).ok_or_else(invalid_cursor)?;
        output.push((high << 4) | low);
    }
    Ok(output)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
