//! Clock abstraction and timestamp helpers for persisted state, events, logs,
//! and deterministic session-TTL tests.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};

use crate::Timestamp;
use crate::url_scope::scope_host_key;

/// Source of the current UTC time for run-scoped session freshness checks.
pub trait Clock: Send + Sync {
    /// Current UTC timestamp.
    fn now(&self) -> DateTime<Utc>;

    /// Current UTC time as an ISO-8601 string with millisecond precision.
    fn now_timestamp(&self) -> Timestamp {
        self.now().to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    /// Whether pacing waits may release using monotonic wall time as a
    /// fallback when this clock does not advance. Controllable test clocks
    /// must stay driven only by explicit advances so pacing is deterministic.
    fn pacing_wall_fallback(&self) -> bool {
        true
    }
}

/// Wall-clock implementation used in production.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Current UTC time as an ISO-8601 string with millisecond precision.
#[must_use]
pub(crate) fn now_timestamp() -> Timestamp {
    SystemClock.now_timestamp()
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

/// Controllable clock for deterministic session-TTL tests.
pub struct TestClock {
    now: Mutex<DateTime<Utc>>,
}

impl fmt::Debug for TestClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestClock")
            .field("now", &self.now.lock().ok().map(|value| *value))
            .finish()
    }
}

impl TestClock {
    /// Create a controllable clock frozen at the supplied timestamp.
    pub fn new(timestamp: &str) -> Arc<Self> {
        let now = parse_timestamp(timestamp).unwrap_or_else(Utc::now);
        Arc::new(Self {
            now: Mutex::new(now),
        })
    }

    /// Move the clock forward by `duration` and return the new timestamp.
    pub fn advance(&self, duration: Duration) -> Timestamp {
        let mut guard = self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let delta =
            chrono::Duration::from_std(duration).unwrap_or_else(|_| chrono::Duration::seconds(60));
        *guard += delta;
        guard.to_rfc3339_opts(SecondsFormat::Millis, true)
    }
}

impl Clock for TestClock {
    fn now(&self) -> DateTime<Utc> {
        *self
            .now
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn pacing_wall_fallback(&self) -> bool {
        false
    }
}

/// Handle returned to tests that keeps one registrable domain on a test clock.
///
/// Dropping the handle removes the domain's test-clock registration.
pub struct TestClockHandle {
    key: String,
    clock: Arc<TestClock>,
}

impl fmt::Debug for TestClockHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestClockHandle")
            .field("domain", &self.key)
            .finish()
    }
}

impl TestClockHandle {
    /// Advance the registered test clock by `duration`.
    pub fn advance(&self, duration: Duration) -> Timestamp {
        self.clock.advance(duration)
    }

    /// Current registered test-clock timestamp.
    pub fn now_timestamp(&self) -> Timestamp {
        self.clock.now_timestamp()
    }
}

impl Drop for TestClockHandle {
    fn drop(&mut self) {
        if let Some(clocks) = TEST_CLOCKS.get()
            && let Ok(mut guard) = clocks.write()
        {
            guard.remove(&self.key);
        }
    }
}

static TEST_CLOCKS: OnceLock<RwLock<HashMap<String, Arc<TestClock>>>> = OnceLock::new();

/// Register a controllable test clock for one registrable domain.
///
/// Test-only hidden hook used by deterministic session-TTL fixtures.
#[doc(hidden)]
#[must_use]
pub fn set_test_clock(registrable_domain: &str, timestamp: &str) -> TestClockHandle {
    let key = scope_host_key(registrable_domain);
    let clock = TestClock::new(timestamp);
    let clocks = TEST_CLOCKS.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(mut guard) = clocks.write() {
        guard.insert(key.clone(), Arc::clone(&clock));
    }
    TestClockHandle { key, clock }
}

pub(crate) fn clock_for_domain(registrable_domain: &str) -> Arc<dyn Clock> {
    let key = scope_host_key(registrable_domain);
    if let Some(clocks) = TEST_CLOCKS.get()
        && let Ok(guard) = clocks.read()
        && let Some(clock) = guard.get(&key)
    {
        return Arc::clone(clock) as Arc<dyn Clock>;
    }
    Arc::new(SystemClock)
}
