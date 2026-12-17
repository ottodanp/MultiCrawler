//! Tauri-independent crawl engine crate for MultiCrawler.
//!
//! The crate owns URL scope resolution and configuration snapshots, the
//! app-wide request concurrency gate, lifecycle and event types, and the frozen
//! `Crawler Crate API (v1)` surface consumed by the client crate.

#![forbid(unsafe_code)]

pub mod api;
pub mod browser;
mod clock;
pub mod config;
mod cookies;
pub mod error;
pub mod events;
pub mod extract;
pub mod flags;
pub mod frontier;
pub mod gate;
pub mod http;
mod metrics;
pub mod outputs;
pub mod paths;
pub mod robots;
mod run;
pub mod run_dir;
pub mod store;
mod test_hooks;
pub mod url_scope;

/// Client-generated UUIDv7 run identifier string.
pub type RunId = String;

/// ISO-8601 UTC timestamp string.
pub type Timestamp = String;

pub use api::{
    CrawlHandle, CrawlRun, ExclusionReason, FileEntry, FileKind, FileListing, LinkClassification,
    LinkKind, LinkPage, LinkQuery, LinkRow, MatchPage, MatchQuery, MatchRow, RunReader,
    ScanCoverage, SubdomainList, SubdomainRecord,
};
#[doc(hidden)]
pub use clock::{TestClock, TestClockHandle, set_test_clock};
pub use config::{
    CrawlRunSpec, JsMode, MAX_DEPTH, MAX_PAGES, MAX_PATTERN_BYTES, MAX_PER_SITE_CONCURRENCY,
    MAX_REQUEST_DELAY_MS, Pattern, PatternKind, PatternSet, RunConfigSnapshot, RunSecrets,
};
pub use error::CrawlError;
pub use events::{
    DataKind, LogEntry, LogLevel, LogPage, PauseReason, PendingVerification, RunEvent, RunProgress,
    RunSnapshot, RunState, UrlState, VerificationOutcome, VerificationReason,
};
pub use gate::{RequestGate, RequestPermit};
#[doc(hidden)]
pub use test_hooks::{TestHook, TestHookAction, TestHookGuard, clear_test_hook, install_test_hook};
pub use url_scope::{
    PSL_SNAPSHOT_DATE, PSL_VERSION, Scope, ScopeInfo, host_in_scope, is_in_scope,
    normalize_root_url, normalize_root_url_string, registrable_domain, registrable_domain_for_host,
    resolve_scope_for_url, scope_for_url,
};
