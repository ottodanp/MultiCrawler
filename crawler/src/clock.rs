//! Timestamp helpers for persisted state, events, and logs.

use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};

use crate::Timestamp;

/// Current UTC time as an ISO-8601 string with millisecond precision.
#[must_use]
pub(crate) fn now_timestamp() -> Timestamp {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Add a duration to an ISO-8601 timestamp, falling back to the current time.
#[must_use]
pub(crate) fn timestamp_after(base: &str, duration: Duration) -> Timestamp {
    let base = parse_timestamp(base).unwrap_or_else(Utc::now);
    let delta =
        chrono::Duration::from_std(duration).unwrap_or_else(|_| chrono::Duration::seconds(60));
    (base + delta).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Parse an ISO-8601 timestamp.
#[must_use]
pub(crate) fn parse_timestamp(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|timestamp| timestamp.with_timezone(&Utc))
}
