//! Typed SQLite queries used by the store actor, readers, and exporters.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::api::{
    ExclusionReason, LinkClassification, LinkKind, LinkPage, LinkQuery, LinkRow, MatchPage,
    MatchQuery, MatchRow, ScanCoverage, SubdomainList, SubdomainRecord,
};
use crate::config::{PatternKind, RunConfigSnapshot};
use crate::error::CrawlError;
use crate::events::{
    LogEntry, LogLevel, LogPage, PauseReason, PendingVerification, RunProgress, RunSnapshot,
    RunState,
};
use crate::flags::ScanOutcome;
use crate::url_scope::{Scope, ScopeInfo, host_in_scope, scope_host_key};
use crate::{RunId, Timestamp};

/// Stored run metadata and frozen configuration snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRun {
    /// Run identifier.
    pub run_id: RunId,
    /// Optional site identifier supplied by the client.
    pub site_id: Option<String>,
    /// Optional batch identifier supplied by the client.
    pub batch_id: Option<String>,
    /// Normalized root URL.
    pub root_url: String,
    /// Registrable domain or exact host.
    pub registrable_domain: String,
    /// Scope rule applied to the run.
    pub scope: Scope,
    /// Current lifecycle state.
    pub state: RunState,
    /// Pause reason when paused.
    pub pause_reason: Option<PauseReason>,
    /// Optional error summary.
    pub error_summary: Option<String>,
    /// Frozen configuration snapshot.
    pub config: RunConfigSnapshot,
    /// Creation timestamp.
    pub created_at: Timestamp,
    /// Start timestamp.
    pub started_at: Option<Timestamp>,
    /// Terminal timestamp.
    pub finished_at: Option<Timestamp>,
    /// Manifest export generation counter.
    pub export_generation: u64,
    /// Pending verification record, if any.
    pub pending_verification: Option<PendingVerification>,
    /// Triggering URL key bound to the pending verification retry.
    pub pending_trigger_url_key: Option<String>,
    /// Triggering canonical URL bound to the pending verification retry.
    pub pending_trigger_url: Option<String>,
    /// Detected browser version, if any.
    pub browser_version: Option<String>,
}

/// Input used to initialize the singleton `run` row and the seed URL.
#[derive(Debug, Clone)]
pub struct NewRun {
    /// Run identifier supplied by the client or generated at start.
    pub run_id: RunId,
    /// Optional site identifier.
    pub site_id: Option<String>,
    /// Optional batch identifier.
    pub batch_id: Option<String>,
    /// Original root URL as supplied.
    pub original_root_url: String,
    /// Frozen configuration snapshot.
    pub config: RunConfigSnapshot,
    /// Creation timestamp.
    pub created_at: Timestamp,
}

/// URL row claimed by a worker under a lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedUrl {
    /// SHA-256 hex key of the canonical URL.
    pub url_key: String,
    /// Original URL as discovered.
    pub original_url: String,
    /// Canonical URL.
    pub canonical_url: String,
    /// Host of the canonical URL.
    pub host: String,
    /// Link depth from the root.
    pub depth: u32,
    /// Page or asset row kind.
    pub kind: UrlKind,
    /// CSS recursion depth for assets discovered through CSS references.
    pub css_depth: u32,
    /// Number of recorded attempts so far.
    pub attempt_count: u32,
    /// Lease token held by the worker.
    pub lease_token: String,
    /// Lease expiry timestamp.
    pub lease_expires_at: Timestamp,
    /// Redirect hops already followed before this claim's URL was reached.
    pub redirect_hops: u32,
    /// Consecutive parked retry outcomes since the last non-retry attempt.
    pub retry_count: u32,
}

/// Result fields committed with a successful page fetch.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UrlCompletion {
    /// Final HTTP status.
    pub http_status: Option<u16>,
    /// Final response content type.
    pub content_type: Option<String>,
    /// Response body size in bytes.
    pub body_size: Option<u64>,
    /// Final URL after redirects.
    pub final_url: Option<String>,
}

/// One recorded HTTP attempt for a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptRecord {
    /// URL key the attempt belongs to.
    pub url_key: String,
    /// Lease token held by the worker recording this attempt.
    pub lease_token: String,
    /// Attempt start timestamp.
    pub started_at: Timestamp,
    /// Attempt finish timestamp.
    pub finished_at: Timestamp,
    /// Short outcome label.
    pub outcome: String,
    /// HTTP status when one was received.
    pub http_status: Option<u16>,
    /// Error text when the attempt failed.
    pub error: Option<String>,
    /// Delay honored before the next attempt.
    pub retry_after_ms: Option<u64>,
    /// Scheduled next attempt timestamp, when a retry is planned.
    pub next_attempt_at: Option<Timestamp>,
}

/// Kind of URL row tracked in the ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UrlKind {
    /// Navigable page URL eligible for fetch/render and depth/page caps.
    Page,
    /// In-scope asset URL discovered for later output stages.
    Asset,
}

impl UrlKind {
    /// Store representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Asset => "asset",
        }
    }
}

/// Pre-check outcome for a discovered URL before the commit transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscoveryDisposition {
    /// Eligible for queueing (max_pages is evaluated inside the commit transaction).
    Eligible,
    /// Filtered with a recorded skip reason.
    Skip(String),
    /// Target host is excluded; park as excluded without queueing.
    ExcludedHost,
}

/// One URL discovered while processing a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredItem {
    /// Original discovered URL string.
    pub original_url: String,
    /// Canonical target URL.
    pub canonical_url: String,
    /// Normalized host key.
    pub host: String,
    /// Discovered link depth.
    pub depth: u32,
    /// Page or asset.
    pub kind: UrlKind,
    /// Pre-check disposition.
    pub disposition: DiscoveryDisposition,
    /// Redirect hops followed before this URL when queued from a redirect split.
    pub redirect_hops: u32,
    /// CSS recursion depth for assets discovered through CSS references.
    pub css_depth: u32,
}

/// Pending artifact row inserted under a lease before the temp file is renamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingArtifact {
    /// Client-generated artifact identifier.
    pub artifact_id: String,
    /// Claimed URL key the artifact belongs to.
    pub url_key: String,
    /// Held lease token.
    pub lease_token: String,
    /// Claimed host key.
    pub host: String,
    /// Artifact kind (`raw`, `mirror`, or `asset`).
    pub kind: String,
    /// Final path relative to the run directory.
    pub relative_path: String,
    /// Temporary path relative to the run directory.
    pub temp_path: Option<String>,
    /// SHA-256 hex of the staged bytes.
    pub sha256: String,
    /// Size of the staged bytes.
    pub size_bytes: u64,
    /// Response or selected representation content type, when known.
    pub content_type: Option<String>,
    /// Creation timestamp.
    pub created_at: Timestamp,
}

/// Outcome of inserting a pending artifact row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingArtifactOutcome {
    /// Pending row inserted; the worker may atomically rename the temp file.
    Inserted,
    /// Lease token or row state no longer matches.
    StaleLease,
    /// Host was excluded before the artifact row was inserted.
    ExcludedHost,
}

/// Scan coverage row recorded once per scanned page URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanInsert {
    /// Page URL whose representation was scanned.
    pub url: String,
    /// Host of the scanned page.
    pub host: String,
    /// Scan outcome.
    pub outcome: ScanOutcome,
    /// Whether a per-pattern or per-page cap truncated matches.
    pub truncated: bool,
    /// Encoding selected while decoding an HTTP body, if any.
    pub encoding: Option<String>,
    /// Whether decoding produced replacement characters.
    pub replacement_chars: bool,
}

/// Accounting row for a rendered page whose final browser URL is on another
/// in-scope host than the claimed URL row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinalPageAccount {
    /// SHA-256 key of the canonical final URL.
    pub url_key: String,
    /// Canonical final URL.
    pub url: String,
    /// Normalized final URL host.
    pub host: String,
    /// Depth recorded on the final URL row.
    pub depth: u32,
}

/// Fenced page commit input: completion fields, link edges, and discovered URLs.
#[derive(Debug, Clone)]
pub struct PageCommitData {
    /// Claimed URL key.
    pub url_key: String,
    /// Held lease token.
    pub lease_token: String,
    /// Claimed host key.
    pub host: String,
    /// Final response fields.
    pub completion: UrlCompletion,
    /// Extracted link edges to insert.
    pub links: Vec<LinkRow>,
    /// Discovered internal pages/assets to insert.
    pub discovered: Vec<DiscoveredItem>,
    /// Configured page cap (0 means unlimited).
    pub max_pages: u32,
    /// Flag match rows for this page (raw values stay in SQLite and JSONL).
    pub matches: Vec<MatchRow>,
    /// Scan coverage row for this page, when flag scanning ran.
    pub scan: Option<ScanInsert>,
    /// Whether raw saving was skipped because no HTTP response existed.
    pub raw_skipped: bool,
    /// Pending artifact IDs to mark committed inside the fenced transaction.
    pub completed_artifacts: Vec<String>,
    /// Optional cross-host final URL accounting row for rendered pages.
    pub final_page: Option<FinalPageAccount>,
    /// Commit timestamp.
    pub now: Timestamp,
}

/// Outcome of a fenced page commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitOutcome {
    /// Completion, links, and discoveries committed.
    Committed,
    /// Lease token or row state no longer matches.
    StaleLease,
    /// Source host was excluded before commit.
    ExcludedHost,
}

/// Result of a fenced page commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitPageResult {
    /// Commit outcome.
    pub outcome: CommitOutcome,
    /// Number of newly inserted link edges.
    pub inserted_links: u64,
    /// Number of newly inserted URL rows.
    pub inserted_urls: u64,
}

/// Pending artifact paths to clean up after host exclusion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactPath {
    /// Final relative artifact path under the run directory.
    pub relative_path: String,
    /// Temporary path relative to the run directory, if recorded.
    pub temp_path: Option<String>,
}

/// Outcome of excluding a host.
#[derive(Debug, Clone)]
pub struct ExcludeHostOutcome {
    /// Subdomain record after exclusion.
    pub record: SubdomainRecord,
    /// Whether the host was already excluded.
    pub already_excluded: bool,
    /// Pending artifact files that must be removed from disk.
    pub pending_artifacts: Vec<ArtifactPath>,
}

/// Committed artifact metadata included in the manifest file list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactFile {
    /// Relative path under the run directory.
    pub relative_path: String,
    /// Artifact kind (`raw`, `mirror`, `asset`).
    pub kind: String,
    /// Size in bytes.
    pub size_bytes: u64,
    /// SHA-256 hex.
    pub sha256: String,
    /// Whether the artifact belongs to an excluded host.
    pub excluded: bool,
    /// Host associated with the artifact.
    pub host: Option<String>,
}

/// Cached robots.txt outcome kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RobotsOutcome {
    /// Parsed rules body.
    Rules,
    /// 4xx except 429, too many redirects, or invalid body: allow all.
    AllowAll,
    /// 429/5xx/network failure after retries: disallow the origin.
    DisallowAll,
}

impl RobotsOutcome {
    /// Store representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rules => "rules",
            Self::AllowAll => "allow_all",
            Self::DisallowAll => "disallow_all",
        }
    }

    /// Parse a stored outcome.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "rules" => Some(Self::Rules),
            "allow_all" => Some(Self::AllowAll),
            "disallow_all" => Some(Self::DisallowAll),
            _ => None,
        }
    }
}

/// Cached robots rules per origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedRobots {
    /// Origin key (`scheme://host[:port]`).
    pub origin: String,
    /// Cached outcome.
    pub outcome: RobotsOutcome,
    /// Raw robots body when outcome is `Rules`.
    pub body: Option<String>,
    /// Effective Crawl-delay in milliseconds.
    pub crawl_delay_ms: Option<u64>,
    /// Fetch timestamp.
    pub fetched_at: Timestamp,
}

/// Persisted per-origin challenge and browser-only state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OriginVerificationState {
    /// Origin key (`scheme://host[:port]`).
    pub origin: String,
    /// Normalized host key.
    pub host: String,
    /// Consecutive challenged HTTP retries (0 when reset after success).
    pub consecutive_attempts: u8,
    /// Whether remaining fetches for this origin use the persistent browser.
    pub browser_only: bool,
    /// Whether the origin is challenge-blocked for this run.
    pub blocked_challenge: bool,
}

/// Secret-free persisted session metadata (never cookie values).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionMetadata {
    /// Timestamp of the last harvested browser session snapshot.
    pub harvested_at: Option<Timestamp>,
    /// Replayed browser user agent, when harvested.
    pub user_agent: Option<String>,
}

/// Compute the SHA-256 hex key for a canonical URL.
#[must_use]
pub fn url_key_for(canonical_url: &str) -> String {
    crate::url_scope::canonical_url_key(canonical_url)
}

/// Load the singleton run row.
///
/// Read-only callers such as `RunReader` may open legacy pre-v6 databases
/// whose `run` table does not yet have the pending-trigger columns. Missing
/// columns project as `NULL` without writing or migrating the database.
pub fn load_run(conn: &Connection) -> Result<StoredRun, CrawlError> {
    let trigger_key = if super::schema::column_exists(conn, "run", "pending_trigger_url_key")
        .map_err(storage_error)?
    {
        "pending_trigger_url_key"
    } else {
        "NULL AS pending_trigger_url_key"
    };
    let trigger_url = if super::schema::column_exists(conn, "run", "pending_trigger_url")
        .map_err(storage_error)?
    {
        "pending_trigger_url"
    } else {
        "NULL AS pending_trigger_url"
    };
    let query = format!(
        "SELECT run_id, site_id, batch_id, root_url, registrable_domain, scope, state,
                pause_reason, error_summary, config_json, created_at, started_at,
                finished_at, export_generation, pending_verification_json, browser_version,
                {trigger_key}, {trigger_url}
         FROM run WHERE id = 1"
    );
    let row = conn
        .query_row(&query, [], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, Option<String>>(12)?,
                row.get::<_, i64>(13)?,
                row.get::<_, Option<String>>(14)?,
                row.get::<_, Option<String>>(15)?,
                row.get::<_, Option<String>>(16)?,
                row.get::<_, Option<String>>(17)?,
            ))
        })
        .optional()
        .map_err(storage_error)?;
    let Some((
        run_id,
        site_id,
        batch_id,
        root_url,
        registrable_domain,
        scope,
        state,
        pause_reason,
        error_summary,
        config_json,
        created_at,
        started_at,
        finished_at,
        export_generation,
        pending_verification_json,
        browser_version,
        pending_trigger_url_key,
        pending_trigger_url,
    )) = row
    else {
        return Err(CrawlError::NotFound {
            message: "run row is missing from run.db".to_owned(),
        });
    };
    let scope = Scope::parse(&scope).ok_or_else(|| corrupt(format!("unknown scope {scope}")))?;
    let state = RunState::parse(&state).ok_or_else(|| corrupt(format!("unknown state {state}")))?;
    let pause_reason = match pause_reason {
        Some(value) => Some(
            PauseReason::parse(&value)
                .ok_or_else(|| corrupt(format!("unknown pause reason {value}")))?,
        ),
        None => None,
    };
    let config: RunConfigSnapshot = serde_json::from_str(&config_json)
        .map_err(|error| corrupt(format!("invalid config snapshot JSON: {error}")))?;
    let pending_verification = match pending_verification_json {
        Some(value) => Some(
            serde_json::from_str(&value)
                .map_err(|error| corrupt(format!("invalid pending verification JSON: {error}")))?,
        ),
        None => None,
    };
    Ok(StoredRun {
        run_id,
        site_id,
        batch_id,
        root_url,
        registrable_domain,
        scope,
        state,
        pause_reason,
        error_summary,
        config,
        created_at,
        started_at,
        finished_at,
        export_generation: export_generation.max(0) as u64,
        pending_verification,
        pending_trigger_url_key,
        pending_trigger_url,
        browser_version,
    })
}

/// Compute live page progress counters from URL rows.
pub fn run_progress(conn: &Connection) -> Result<RunProgress, CrawlError> {
    let (queued, in_flight, done, failed, skipped, excluded): (i64, i64, i64, i64, i64, i64) = conn
        .query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN state = 'queued' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'in_flight' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'done' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'failed' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'skipped' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 'excluded' THEN 1 ELSE 0 END), 0)
             FROM urls WHERE kind = 'page'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .map_err(storage_error)?;
    let active_hosts: i64 = conn
        .query_row(
            "SELECT COUNT(DISTINCT u.host) FROM urls u
             WHERE NOT EXISTS (SELECT 1 FROM excluded_hosts e WHERE e.host = u.host)",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    Ok(RunProgress {
        queued: queued.max(0) as u64,
        in_flight: in_flight.max(0) as u64,
        done: done.max(0) as u64,
        failed: failed.max(0) as u64,
        skipped: skipped.max(0) as u64,
        excluded: excluded.max(0) as u64,
        pages_per_second: None,
        active_hosts: active_hosts.max(0) as u64,
        in_flight_requests: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
    })
}

/// Build a run snapshot from the stored run row and live URL counters.
pub fn load_run_snapshot(conn: &Connection) -> Result<RunSnapshot, CrawlError> {
    load_run_snapshot_with_identity(conn).map(|(snapshot, _, _)| snapshot)
}

/// Build a run snapshot together with the persisted run identity used to look
/// up in-process live telemetry.
pub(crate) fn load_run_snapshot_with_identity(
    conn: &Connection,
) -> Result<(RunSnapshot, RunId, Timestamp), CrawlError> {
    let run = load_run(conn)?;
    let progress = run_progress(conn)?;
    Ok((
        RunSnapshot {
            state: run.state,
            pause_reason: run.pause_reason,
            error_summary: run.error_summary,
            progress,
            pending_verification: run.pending_verification,
        },
        run.run_id,
        run.created_at,
    ))
}

/// Initialize the singleton run row and queue the root URL.
pub fn initialize_run(conn: &mut Connection, new: &NewRun) -> Result<(), CrawlError> {
    let root = url::Url::parse(&new.config.root_url)
        .map_err(|error| corrupt(format!("invalid snapshot root URL: {error}")))?;
    let host = scope_host_key(
        root.host_str()
            .ok_or_else(|| corrupt("snapshot root URL has no host"))?,
    );
    let config_json = serde_json::to_string(&new.config)
        .map_err(|error| corrupt(format!("failed to serialize config snapshot: {error}")))?;
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    transaction
        .execute(
            "INSERT INTO run (
                id, run_id, site_id, batch_id, root_url, registrable_domain, scope,
                state, pause_reason, error_summary, config_json, created_at, started_at,
                finished_at, updated_at, export_generation
             ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, 'queued', NULL, NULL, ?7, ?8, NULL, NULL, ?8, 0)",
            params![
                new.run_id,
                new.site_id,
                new.batch_id,
                new.config.root_url,
                new.config.registrable_domain,
                new.config.scope.as_str(),
                config_json,
                new.created_at,
            ],
        )
        .map_err(storage_error)?;
    insert_url_in_transaction(
        &transaction,
        &new.original_root_url,
        &new.config.root_url,
        &host,
        0,
        &new.created_at,
    )?;
    transaction.commit().map_err(storage_error)?;
    Ok(())
}

/// Insert a queued URL row and return its key.
pub fn insert_url(
    conn: &Connection,
    original_url: &str,
    canonical_url: &str,
    host: &str,
    depth: u32,
    now: &str,
) -> Result<String, CrawlError> {
    let url_key = url_key_for(canonical_url);
    conn.execute(
        "INSERT OR IGNORE INTO urls (
            url_key, original_url, canonical_url, host, kind, depth, state,
            created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, 'page', ?5, 'queued', ?6, ?6)",
        params![
            url_key,
            original_url,
            canonical_url,
            host,
            i64::from(depth),
            now
        ],
    )
    .map_err(storage_error)?;
    Ok(url_key)
}

fn insert_url_in_transaction(
    transaction: &rusqlite::Transaction<'_>,
    original_url: &str,
    canonical_url: &str,
    host: &str,
    depth: u32,
    now: &str,
) -> Result<String, CrawlError> {
    let url_key = url_key_for(canonical_url);
    transaction
        .execute(
            "INSERT OR IGNORE INTO urls (
                url_key, original_url, canonical_url, host, kind, depth, state,
                created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, 'page', ?5, 'queued', ?6, ?6)",
            params![
                url_key,
                original_url,
                canonical_url,
                host,
                i64::from(depth),
                now
            ],
        )
        .map_err(storage_error)?;
    Ok(url_key)
}

fn consecutive_retry_count(conn: &Connection, url_key: &str) -> Result<u32, CrawlError> {
    let last_non_retry: Option<i64> = conn
        .query_row(
            "SELECT MAX(id) FROM attempts WHERE url_key = ?1 AND outcome != 'retry'",
            params![url_key],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    let retries: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM attempts
             WHERE url_key = ?1 AND outcome = 'retry' AND id > ?2",
            params![url_key, last_non_retry.unwrap_or(0)],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    Ok(retries.max(0) as u32)
}

/// Claim the next eligible queued or expired-lease URL under a new lease.
pub fn claim_next_url(
    conn: &mut Connection,
    lease_token: &str,
    now: &str,
    lease_expires_at: &str,
) -> Result<Option<ClaimedUrl>, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let row = transaction
        .query_row(
            "SELECT url_key, original_url, canonical_url, host, depth, attempt_count, redirect_hops,
                    kind, css_depth
             FROM urls
             WHERE kind = 'page'
               AND NOT EXISTS (SELECT 1 FROM excluded_hosts e WHERE e.host = urls.host)
               AND (
                    (state = 'queued' AND (next_attempt_at IS NULL OR next_attempt_at <= ?1))
                    OR (state = 'in_flight' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?1)
               )
             ORDER BY depth ASC, rowid ASC
             LIMIT 1",
            params![now],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, i64>(8)?,
                ))
            },
        )
        .optional()
        .map_err(storage_error)?;
    let Some((
        url_key,
        original_url,
        canonical_url,
        host,
        depth,
        attempt_count,
        redirect_hops,
        kind,
        css_depth,
    )) = row
    else {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    };
    let changed = transaction
        .execute(
            "UPDATE urls
             SET state = 'in_flight', lease_token = ?1, lease_expires_at = ?2, updated_at = ?3
             WHERE url_key = ?4
               AND kind = 'page'
               AND NOT EXISTS (SELECT 1 FROM excluded_hosts e WHERE e.host = urls.host)
               AND (
                    (state = 'queued' AND (next_attempt_at IS NULL OR next_attempt_at <= ?3))
                    OR (state = 'in_flight' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?3)
               )",
            params![lease_token, lease_expires_at, now, url_key],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    }
    let retry_count = consecutive_retry_count(&transaction, &url_key)?;
    transaction.commit().map_err(storage_error)?;
    Ok(Some(claimed_url_from_fields(
        url_key,
        original_url,
        canonical_url,
        host,
        depth,
        attempt_count,
        redirect_hops,
        retry_count,
        &kind,
        css_depth,
        lease_token,
        lease_expires_at,
    )))
}

/// Claim the next eligible queued or expired-lease asset URL under a new lease.
pub fn claim_next_asset(
    conn: &mut Connection,
    lease_token: &str,
    now: &str,
    lease_expires_at: &str,
) -> Result<Option<ClaimedUrl>, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let row = transaction
        .query_row(
            "SELECT url_key, original_url, canonical_url, host, depth, attempt_count, redirect_hops,
                    kind, css_depth
             FROM urls
             WHERE kind = 'asset'
               AND NOT EXISTS (SELECT 1 FROM excluded_hosts e WHERE e.host = urls.host)
               AND (
                    (state = 'queued' AND (next_attempt_at IS NULL OR next_attempt_at <= ?1))
                    OR (state = 'in_flight' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?1)
                )
             ORDER BY depth ASC, css_depth ASC, rowid ASC
             LIMIT 1",
            params![now],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, i64>(8)?,
                ))
            },
        )
        .optional()
        .map_err(storage_error)?;
    let Some((
        url_key,
        original_url,
        canonical_url,
        host,
        depth,
        attempt_count,
        redirect_hops,
        kind,
        css_depth,
    )) = row
    else {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    };
    let changed = transaction
        .execute(
            "UPDATE urls
             SET state = 'in_flight', lease_token = ?1, lease_expires_at = ?2, updated_at = ?3
             WHERE url_key = ?4
               AND kind = 'asset'
               AND NOT EXISTS (SELECT 1 FROM excluded_hosts e WHERE e.host = urls.host)
               AND (
                    (state = 'queued' AND (next_attempt_at IS NULL OR next_attempt_at <= ?3))
                    OR (state = 'in_flight' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?3)
                )",
            params![lease_token, lease_expires_at, now, url_key],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    }
    let retry_count = consecutive_retry_count(&transaction, &url_key)?;
    transaction.commit().map_err(storage_error)?;
    Ok(Some(claimed_url_from_fields(
        url_key,
        original_url,
        canonical_url,
        host,
        depth,
        attempt_count,
        redirect_hops,
        retry_count,
        &kind,
        css_depth,
        lease_token,
        lease_expires_at,
    )))
}

#[allow(clippy::too_many_arguments)]
fn claimed_url_from_fields(
    url_key: String,
    original_url: String,
    canonical_url: String,
    host: String,
    depth: i64,
    attempt_count: i64,
    redirect_hops: i64,
    retry_count: u32,
    kind: &str,
    css_depth: i64,
    lease_token: &str,
    lease_expires_at: &str,
) -> ClaimedUrl {
    ClaimedUrl {
        url_key,
        original_url,
        canonical_url,
        host,
        depth: depth.max(0) as u32,
        kind: if kind == "asset" {
            UrlKind::Asset
        } else {
            UrlKind::Page
        },
        css_depth: css_depth.max(0) as u32,
        attempt_count: attempt_count.max(0) as u32,
        lease_token: lease_token.to_owned(),
        lease_expires_at: lease_expires_at.to_owned(),
        redirect_hops: redirect_hops.max(0) as u32,
        retry_count,
    }
}

/// Claim the next page URL with BFS depth ordering and host rotation within a
/// depth. `after_host` is the previously claimed host (empty to start).
pub fn claim_next_url_fair(
    conn: &mut Connection,
    lease_token: &str,
    now: &str,
    lease_expires_at: &str,
    after_host: &str,
    after_depth: u32,
) -> Result<Option<ClaimedUrl>, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let row = transaction
        .query_row(
            "SELECT url_key, original_url, canonical_url, host, depth, attempt_count, redirect_hops,
                    kind, css_depth
             FROM urls
             WHERE kind = 'page'
               AND NOT EXISTS (SELECT 1 FROM excluded_hosts e WHERE e.host = urls.host)
               AND (
                    (state = 'queued' AND (next_attempt_at IS NULL OR next_attempt_at <= ?1))
                    OR (state = 'in_flight' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?1)
               )
             ORDER BY depth ASC,
                      CASE WHEN depth = ?3 AND ?2 != ''
                           THEN CASE WHEN host > ?2 THEN 0 ELSE 1 END
                           ELSE 0 END ASC,
                      CASE WHEN depth = ?3 AND ?2 != '' AND host > ?2
                           THEN host END ASC,
                      CASE WHEN depth = ?3 AND ?2 != '' AND host <= ?2
                           THEN host END ASC,
                      rowid ASC
             LIMIT 1",
            params![now, after_host, i64::from(after_depth)],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, i64>(8)?,
                ))
            },
        )
        .optional()
        .map_err(storage_error)?;
    let Some((
        url_key,
        original_url,
        canonical_url,
        host,
        depth,
        attempt_count,
        redirect_hops,
        kind,
        css_depth,
    )) = row
    else {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    };
    let changed = transaction
        .execute(
            "UPDATE urls
             SET state = 'in_flight', lease_token = ?1, lease_expires_at = ?2, updated_at = ?3
             WHERE url_key = ?4
               AND kind = 'page'
               AND NOT EXISTS (SELECT 1 FROM excluded_hosts e WHERE e.host = urls.host)
               AND (
                    (state = 'queued' AND (next_attempt_at IS NULL OR next_attempt_at <= ?3))
                    OR (state = 'in_flight' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?3)
               )",
            params![lease_token, lease_expires_at, now, url_key],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    }
    let retry_count = consecutive_retry_count(&transaction, &url_key)?;
    transaction.commit().map_err(storage_error)?;
    Ok(Some(claimed_url_from_fields(
        url_key,
        original_url,
        canonical_url,
        host,
        depth,
        attempt_count,
        redirect_hops,
        retry_count,
        &kind,
        css_depth,
        lease_token,
        lease_expires_at,
    )))
}

/// Commit a completed URL only when the lease token still matches.
pub fn complete_url_fenced(
    conn: &Connection,
    url_key: &str,
    lease_token: &str,
    completion: &UrlCompletion,
    now: &str,
) -> Result<bool, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE urls
             SET state = 'done', lease_token = NULL, lease_expires_at = NULL,
                 http_status = ?1, content_type = ?2, body_size = ?3, final_url = ?4,
                 error = NULL, next_attempt_at = NULL, completed_at = ?5, updated_at = ?5
             WHERE url_key = ?6 AND state = 'in_flight' AND lease_token = ?7",
            params![
                completion.http_status.map(i64::from),
                completion.content_type,
                completion.body_size.map(|value| value as i64),
                completion.final_url,
                now,
                url_key,
                lease_token,
            ],
        )
        .map_err(storage_error)?;
    Ok(changed == 1)
}

/// Mark a claimed URL failed only when the lease token still matches.
pub fn fail_url_fenced(
    conn: &Connection,
    url_key: &str,
    lease_token: &str,
    error: &str,
    http_status: Option<u16>,
    now: &str,
) -> Result<bool, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE urls
             SET state = 'failed', lease_token = NULL, lease_expires_at = NULL,
                 http_status = COALESCE(?1, http_status), error = ?2,
                 next_attempt_at = NULL, completed_at = ?3, updated_at = ?3
             WHERE url_key = ?4 AND state = 'in_flight' AND lease_token = ?5",
            params![http_status.map(i64::from), error, now, url_key, lease_token,],
        )
        .map_err(storage_error)?;
    Ok(changed == 1)
}

/// Mark a claimed URL skipped only when the lease token still matches.
pub fn skip_url_fenced(
    conn: &Connection,
    url_key: &str,
    lease_token: &str,
    reason: &str,
    now: &str,
) -> Result<bool, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE urls
             SET state = 'skipped', lease_token = NULL, lease_expires_at = NULL,
                 skip_reason = ?1, error = NULL, next_attempt_at = NULL,
                 completed_at = ?2, updated_at = ?2
             WHERE url_key = ?3 AND state = 'in_flight' AND lease_token = ?4",
            params![reason, now, url_key, lease_token],
        )
        .map_err(storage_error)?;
    Ok(changed == 1)
}

/// Release a claimed URL back to the queue only when the lease token matches.
pub fn release_url_fenced(
    conn: &Connection,
    url_key: &str,
    lease_token: &str,
    now: &str,
) -> Result<bool, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE urls
             SET state = 'queued', lease_token = NULL, lease_expires_at = NULL,
                 updated_at = ?1
             WHERE url_key = ?2 AND state = 'in_flight' AND lease_token = ?3",
            params![now, url_key, lease_token],
        )
        .map_err(storage_error)?;
    Ok(changed == 1)
}

/// Park a claimed URL back to the queue with a durable next-attempt timestamp.
pub fn park_url_fenced(
    conn: &Connection,
    url_key: &str,
    lease_token: &str,
    next_attempt_at: &str,
    now: &str,
) -> Result<bool, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE urls
             SET state = 'queued', lease_token = NULL, lease_expires_at = NULL,
                 next_attempt_at = ?1, updated_at = ?2
             WHERE url_key = ?3 AND state = 'in_flight' AND lease_token = ?4",
            params![next_attempt_at, now, url_key, lease_token],
        )
        .map_err(storage_error)?;
    Ok(changed == 1)
}

/// Requeue every orphaned in-flight URL after pause/crash recovery.
pub fn requeue_in_flight(conn: &Connection, now: &str) -> Result<u64, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE urls
             SET state = 'queued', lease_token = NULL, lease_expires_at = NULL,
                 updated_at = ?1
             WHERE state = 'in_flight'",
            params![now],
        )
        .map_err(storage_error)?;
    Ok(changed as u64)
}

/// Earliest future parked retry timestamp among queued URLs, if any.
pub fn next_parked_at(
    conn: &Connection,
    include_assets: bool,
) -> Result<Option<Timestamp>, CrawlError> {
    let value: Option<String> = conn
        .query_row(
            "SELECT MIN(next_attempt_at) FROM urls
             WHERE state = 'queued' AND next_attempt_at IS NOT NULL
               AND (kind = 'page' OR (?1 != 0 AND kind = 'asset'))
               AND NOT EXISTS (SELECT 1 FROM excluded_hosts e WHERE e.host = urls.host)",
            params![if include_assets { 1_i64 } else { 0_i64 }],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    Ok(value)
}

/// Pending artifact paths that must be deleted during crash recovery.
pub fn load_pending_artifact_paths(conn: &Connection) -> Result<Vec<ArtifactPath>, CrawlError> {
    let mut statement = conn
        .prepare(
            "SELECT relative_path, temp_path FROM artifacts
             WHERE state = 'pending' ORDER BY id ASC",
        )
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok(ArtifactPath {
                relative_path: row.get(0)?,
                temp_path: row.get(1)?,
            })
        })
        .map_err(storage_error)?;
    let mut paths = Vec::new();
    for row in rows {
        paths.push(row.map_err(storage_error)?);
    }
    Ok(paths)
}

/// Mark all pending artifact rows removed during crash recovery.
pub fn mark_pending_artifacts_removed(conn: &Connection) -> Result<u64, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE artifacts SET state = 'removed' WHERE state = 'pending'",
            [],
        )
        .map_err(storage_error)?;
    Ok(changed as u64)
}

/// Find a queued or in-flight URL for a pending verification origin.
pub fn find_url_for_origin(
    conn: &Connection,
    origin: &str,
) -> Result<Option<(String, String)>, CrawlError> {
    let mut statement = conn
        .prepare(
            "SELECT url_key, canonical_url FROM urls
             WHERE state IN ('queued', 'in_flight')
             ORDER BY depth ASC, rowid ASC",
        )
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(storage_error)?;
    for row in rows {
        let (url_key, canonical_url) = row.map_err(storage_error)?;
        if let Ok(parsed) = url::Url::parse(&canonical_url)
            && crate::robots::origin_key(&parsed) == origin
        {
            return Ok(Some((url_key, canonical_url)));
        }
    }
    Ok(None)
}

/// Claim one specific URL when it is due (used by verification retry recovery).
pub fn claim_url_by_key_fenced(
    conn: &mut Connection,
    url_key: &str,
    lease_token: &str,
    now: &str,
    lease_expires_at: &str,
) -> Result<Option<ClaimedUrl>, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let row = transaction
        .query_row(
            "SELECT url_key, original_url, canonical_url, host, depth, attempt_count,
                    redirect_hops, kind, css_depth
             FROM urls
             WHERE url_key = ?1
               AND NOT EXISTS (SELECT 1 FROM excluded_hosts e WHERE e.host = urls.host)
               AND (
                    (state = 'queued' AND (next_attempt_at IS NULL OR next_attempt_at <= ?2))
                    OR (state = 'in_flight' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?2)
               )",
            params![url_key, now],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, i64>(8)?,
                ))
            },
        )
        .optional()
        .map_err(storage_error)?;
    let Some((
        url_key,
        original_url,
        canonical_url,
        host,
        depth,
        attempt_count,
        redirect_hops,
        kind,
        css_depth,
    )) = row
    else {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    };
    let changed = transaction
        .execute(
            "UPDATE urls
             SET state = 'in_flight', lease_token = ?1, lease_expires_at = ?2, updated_at = ?3
             WHERE url_key = ?4
               AND NOT EXISTS (SELECT 1 FROM excluded_hosts e WHERE e.host = urls.host)
               AND (
                    (state = 'queued' AND (next_attempt_at IS NULL OR next_attempt_at <= ?3))
                    OR (state = 'in_flight' AND lease_expires_at IS NOT NULL AND lease_expires_at <= ?3)
               )",
            params![lease_token, lease_expires_at, now, url_key],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    }
    let retry_count = consecutive_retry_count(&transaction, &url_key)?;
    transaction.commit().map_err(storage_error)?;
    Ok(Some(claimed_url_from_fields(
        url_key,
        original_url,
        canonical_url,
        host,
        depth,
        attempt_count,
        redirect_hops,
        retry_count,
        &kind,
        css_depth,
        lease_token,
        lease_expires_at,
    )))
}

/// Read a URL's state and next-attempt timestamp for verification recovery.
pub fn url_claim_schedule(
    conn: &Connection,
    url_key: &str,
) -> Result<Option<(String, Option<String>)>, CrawlError> {
    conn.query_row(
        "SELECT state, next_attempt_at FROM urls WHERE url_key = ?1",
        params![url_key],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(storage_error)
}

/// Pending artifact rows including their artifact IDs for retry-safe cleanup.
pub fn load_pending_artifact_cleanup_rows(
    conn: &Connection,
) -> Result<Vec<(String, ArtifactPath)>, CrawlError> {
    let mut statement = conn
        .prepare(
            "SELECT artifact_id, relative_path, temp_path FROM artifacts
             WHERE state = 'pending' ORDER BY id ASC",
        )
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                ArtifactPath {
                    relative_path: row.get(1)?,
                    temp_path: row.get(2)?,
                },
            ))
        })
        .map_err(storage_error)?;
    let mut values = Vec::new();
    for row in rows {
        values.push(row.map_err(storage_error)?);
    }
    Ok(values)
}

/// Latest persisted timestamps for rate-limited high-frequency events.
pub fn latest_rate_event_times(
    conn: &Connection,
) -> Result<(Option<String>, Option<String>), CrawlError> {
    conn.query_row(
        "SELECT
            (SELECT at FROM run_events WHERE kind = 'run_progress' ORDER BY seq DESC LIMIT 1),
            (SELECT at FROM run_events WHERE kind = 'run_data_changed' ORDER BY seq DESC LIMIT 1)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .map_err(storage_error)
}

/// Load distinct HTTP origins present in the URL frontier.
pub fn load_distinct_origins(conn: &Connection) -> Result<Vec<String>, CrawlError> {
    let mut statement = conn
        .prepare("SELECT DISTINCT canonical_url FROM urls ORDER BY canonical_url ASC")
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(storage_error)?;
    let mut origins = HashSet::new();
    for row in rows {
        let url = row.map_err(storage_error)?;
        if let Ok(parsed) = url::Url::parse(&url) {
            origins.insert(crate::robots::origin_key(&parsed));
        }
    }
    let mut origins: Vec<String> = origins.into_iter().collect();
    origins.sort();
    Ok(origins)
}

/// Load all persisted per-origin verification states.
pub fn load_origin_verifications(
    conn: &Connection,
) -> Result<Vec<OriginVerificationState>, CrawlError> {
    let mut statement = conn
        .prepare(
            "SELECT origin, host, consecutive_attempts, browser_only, blocked_challenge
             FROM origin_verification ORDER BY origin ASC",
        )
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| {
            let attempts: i64 = row.get(2)?;
            let browser_only: i64 = row.get(3)?;
            let blocked: i64 = row.get(4)?;
            Ok(OriginVerificationState {
                origin: row.get(0)?,
                host: row.get(1)?,
                consecutive_attempts: attempts.clamp(0, i64::from(u8::MAX)) as u8,
                browser_only: browser_only != 0,
                blocked_challenge: blocked != 0,
            })
        })
        .map_err(storage_error)?;
    let mut states = Vec::new();
    for row in rows {
        states.push(row.map_err(storage_error)?);
    }
    Ok(states)
}

/// Atomically commit a fenced page completion, its link edges, and discovered URLs.
pub fn commit_page_result(
    conn: &mut Connection,
    data: &PageCommitData,
) -> Result<CommitPageResult, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let source_excluded: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM excluded_hosts WHERE host = ?1)",
            params![data.host],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    if source_excluded {
        transaction.commit().map_err(storage_error)?;
        return Ok(CommitPageResult {
            outcome: CommitOutcome::ExcludedHost,
            inserted_links: 0,
            inserted_urls: 0,
        });
    }
    // Validate pending artifact ownership before mutating any rows so a race
    // with exclusion cleanup maps to an excluded/stale outcome rather than a
    // storage error that would pause the run.
    let mut validated_hosts: Vec<String> = Vec::with_capacity(data.completed_artifacts.len());
    let mut artifact_outcome: Option<CommitOutcome> = None;
    for artifact_id in &data.completed_artifacts {
        let row: Option<(String, String, String)> = transaction
            .query_row(
                "SELECT url_key, state, host FROM artifacts WHERE artifact_id = ?1",
                params![artifact_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(storage_error)?;
        let Some((artifact_url_key, state, artifact_host)) = row else {
            return Err(CrawlError::Storage {
                path: None,
                message: format!(
                    "pending artifact {artifact_id} is missing while committing URL {}",
                    data.url_key
                ),
            });
        };
        if artifact_url_key != data.url_key {
            return Err(CrawlError::Storage {
                path: None,
                message: format!("pending artifact {artifact_id} belongs to a different URL row"),
            });
        }
        validated_hosts.push(artifact_host.clone());
        let host_excluded: bool = transaction
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM excluded_hosts WHERE host = ?1 OR host = ?2
                 )",
                params![data.host, artifact_host],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        if state != "pending" || host_excluded {
            artifact_outcome = Some(if host_excluded {
                CommitOutcome::ExcludedHost
            } else {
                CommitOutcome::StaleLease
            });
            break;
        }
    }
    if let Some(outcome) = artifact_outcome {
        drop(transaction);
        return Ok(CommitPageResult {
            outcome,
            inserted_links: 0,
            inserted_urls: 0,
        });
    }
    let changed = transaction
        .execute(
            "UPDATE urls
             SET state = 'done', lease_token = NULL, lease_expires_at = NULL,
                 http_status = ?1, content_type = ?2, body_size = ?3, final_url = ?4,
                 raw_skipped = ?9,
                 error = NULL, next_attempt_at = NULL, completed_at = ?5, updated_at = ?5
             WHERE url_key = ?6 AND state = 'in_flight' AND lease_token = ?7 AND host = ?8",
            params![
                data.completion.http_status.map(i64::from),
                data.completion.content_type,
                data.completion.body_size.map(|value| value as i64),
                data.completion.final_url,
                data.now,
                data.url_key,
                data.lease_token,
                data.host,
                if data.raw_skipped { 1_i64 } else { 0_i64 },
            ],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        transaction.commit().map_err(storage_error)?;
        return Ok(CommitPageResult {
            outcome: CommitOutcome::StaleLease,
            inserted_links: 0,
            inserted_urls: 0,
        });
    }

    for (index, artifact_id) in data.completed_artifacts.iter().enumerate() {
        let changed = transaction
            .execute(
                "UPDATE artifacts
                 SET state = 'committed', committed_at = ?1
                 WHERE artifact_id = ?2 AND url_key = ?3 AND state = 'pending'",
                params![data.now, artifact_id, data.url_key],
            )
            .map_err(storage_error)?;
        if changed != 1 {
            let artifact_host = validated_hosts
                .get(index)
                .map(String::as_str)
                .unwrap_or(&data.host);
            let host_excluded: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM excluded_hosts WHERE host = ?1 OR host = ?2)",
                    params![data.host, artifact_host],
                    |row| row.get(0),
                )
                .unwrap_or(false);
            drop(transaction);
            return Ok(CommitPageResult {
                outcome: if host_excluded {
                    CommitOutcome::ExcludedHost
                } else {
                    CommitOutcome::StaleLease
                },
                inserted_links: 0,
                inserted_urls: 0,
            });
        }
    }

    if let Some(final_page) = &data.final_page
        && final_page.url_key != data.url_key
    {
        transaction
            .execute(
                "INSERT INTO urls (
                    url_key, original_url, canonical_url, host, kind, depth, state,
                    http_status, content_type, body_size, final_url, error, next_attempt_at,
                    attempt_count, created_at, updated_at, completed_at
                 ) VALUES (?1, ?2, ?2, ?3, 'page', ?4, 'done', ?5, ?6, ?7, ?2,
                           NULL, NULL, 0, ?8, ?8, ?8)
                 ON CONFLICT(url_key) DO UPDATE SET
                    kind = 'page',
                    skip_reason = NULL,
                    excluded_at = NULL,
                    host = excluded.host,
                    depth = excluded.depth,
                    state = 'done',
                    lease_token = NULL,
                    lease_expires_at = NULL,
                    http_status = excluded.http_status,
                    content_type = excluded.content_type,
                    body_size = excluded.body_size,
                    final_url = excluded.final_url,
                    error = NULL,
                    next_attempt_at = NULL,
                    completed_at = excluded.completed_at,
                    updated_at = excluded.updated_at
                 WHERE urls.state != 'excluded'",
                params![
                    final_page.url_key,
                    final_page.url,
                    final_page.host,
                    i64::from(final_page.depth),
                    data.completion.http_status.map(i64::from),
                    data.completion.content_type,
                    data.completion.body_size.map(|value| value as i64),
                    data.now,
                ],
            )
            .map_err(storage_error)?;
    }

    for row in &data.matches {
        insert_match_row(&transaction, &data.url_key, row)?;
    }
    if let Some(scan) = &data.scan {
        transaction
            .execute(
                "INSERT OR REPLACE INTO scan_results (
                    url_key, url, host, outcome, truncated, encoding, replacement_chars, scanned_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    data.url_key,
                    scan.url,
                    scan.host,
                    scan.outcome.as_str(),
                    if scan.truncated { 1_i64 } else { 0_i64 },
                    scan.encoding,
                    if scan.replacement_chars { 1_i64 } else { 0_i64 },
                    data.now,
                ],
            )
            .map_err(storage_error)?;
    }

    let mut inserted_links = 0_u64;
    for link in &data.links {
        inserted_links += insert_link_row_count(&transaction, link)? as u64;
    }

    let mut inserted_urls = 0_u64;
    for item in &data.discovered {
        let url_key = url_key_for(&item.canonical_url);
        let existing: Option<(String, String, i64)> = transaction
            .query_row(
                "SELECT kind, state, redirect_hops FROM urls WHERE url_key = ?1",
                params![url_key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(storage_error)?;
        let upgrade_asset_to_page = match &existing {
            Some((kind, _, _)) => item.kind == UrlKind::Page && kind == "asset",
            None => false,
        };
        if let Some((kind, state, existing_hops)) = &existing
            && !upgrade_asset_to_page
        {
            // Carry the redirect hop budget onto an already queued target so
            // a chain that crosses hosts cannot reset the hop limit.
            if kind == "page"
                && state == "queued"
                && item.kind == UrlKind::Page
                && item.redirect_hops > (*existing_hops).max(0) as u32
            {
                transaction
                    .execute(
                        "UPDATE urls SET redirect_hops = ?1, updated_at = ?2
                         WHERE url_key = ?3 AND kind = 'page' AND state = 'queued'",
                        params![i64::from(item.redirect_hops), data.now, url_key],
                    )
                    .map_err(storage_error)?;
            }
            continue;
        }
        let host_excluded: bool = transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM excluded_hosts WHERE host = ?1)",
                params![item.host],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        let disposition = if host_excluded {
            DiscoveryDisposition::ExcludedHost
        } else {
            match &item.disposition {
                DiscoveryDisposition::Eligible if item.kind == UrlKind::Page => {
                    if data.max_pages > 0 {
                        let accepted: i64 = transaction
                            .query_row(
                                "SELECT COUNT(*) FROM urls
                                 WHERE kind = 'page' AND state != 'skipped'",
                                [],
                                |row| row.get(0),
                            )
                            .map_err(storage_error)?;
                        if accepted >= i64::from(data.max_pages) {
                            DiscoveryDisposition::Skip("max_pages".to_owned())
                        } else {
                            DiscoveryDisposition::Eligible
                        }
                    } else {
                        DiscoveryDisposition::Eligible
                    }
                }
                other => other.clone(),
            }
        };
        let (state, skip_reason, excluded_at, completed_at) = match disposition {
            DiscoveryDisposition::Eligible => ("queued", None, None, None),
            DiscoveryDisposition::Skip(reason) => {
                ("skipped", Some(reason), None, Some(data.now.clone()))
            }
            DiscoveryDisposition::ExcludedHost => (
                "excluded",
                None,
                Some(data.now.clone()),
                Some(data.now.clone()),
            ),
        };
        if upgrade_asset_to_page {
            // A URL first seen as an asset and later linked as a page must
            // become a crawlable page row; otherwise it would never be claimed.
            transaction
                .execute(
                    "UPDATE urls
                     SET original_url = ?1, kind = 'page', depth = ?2, state = ?3,
                         skip_reason = ?4, excluded_at = ?5, lease_token = NULL,
                         lease_expires_at = NULL, next_attempt_at = NULL, error = NULL,
                         http_status = NULL, content_type = NULL, body_size = NULL,
                         final_url = NULL, redirect_hops = ?6, css_depth = 0,
                         completed_at = ?7, updated_at = ?8
                     WHERE url_key = ?9 AND kind = 'asset'",
                    params![
                        item.original_url,
                        i64::from(item.depth),
                        state,
                        skip_reason,
                        excluded_at,
                        i64::from(item.redirect_hops),
                        completed_at,
                        data.now,
                        url_key,
                    ],
                )
                .map_err(storage_error)?;
        } else {
            transaction
                .execute(
                    "INSERT INTO urls (
                        url_key, original_url, canonical_url, host, kind, depth, state,
                        skip_reason, excluded_at, redirect_hops, created_at, updated_at,
                        completed_at, css_depth
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12, ?13)",
                    params![
                        url_key,
                        item.original_url,
                        item.canonical_url,
                        item.host,
                        item.kind.as_str(),
                        i64::from(item.depth),
                        state,
                        skip_reason,
                        excluded_at,
                        i64::from(item.redirect_hops),
                        data.now,
                        completed_at,
                        i64::from(item.css_depth),
                    ],
                )
                .map_err(storage_error)?;
        }
        inserted_urls += 1;
    }
    transaction.commit().map_err(storage_error)?;
    Ok(CommitPageResult {
        outcome: CommitOutcome::Committed,
        inserted_links,
        inserted_urls,
    })
}

/// Persist one HTTP attempt and update the URL's attempt counter and retry time.
///
/// The write is fenced on the claimed URL still being `in_flight` under the
/// same lease token. Returns `Ok(None)` without writing when the lease is
/// stale, already completed, excluded, or otherwise no longer owned.
pub fn record_attempt(
    conn: &mut Connection,
    record: &AttemptRecord,
) -> Result<Option<u32>, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let current: Option<(String, Option<String>)> = transaction
        .query_row(
            "SELECT state, lease_token FROM urls WHERE url_key = ?1",
            params![record.url_key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(storage_error)?;
    let Some((state, lease_token)) = current else {
        return Err(corrupt(format!("unknown url_key {}", record.url_key)));
    };
    if state != "in_flight" || lease_token.as_deref() != Some(record.lease_token.as_str()) {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    }
    let attempt_no: i64 = transaction
        .query_row(
            "SELECT COALESCE(MAX(attempt_no), 0) + 1 FROM attempts WHERE url_key = ?1",
            params![record.url_key],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "INSERT INTO attempts (
                url_key, attempt_no, started_at, finished_at, outcome, http_status,
                error, retry_after_ms, next_attempt_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                record.url_key,
                attempt_no,
                record.started_at,
                record.finished_at,
                record.outcome,
                record.http_status.map(i64::from),
                record.error,
                record.retry_after_ms.map(|value| value as i64),
                record.next_attempt_at,
            ],
        )
        .map_err(storage_error)?;
    let changed = transaction
        .execute(
            "UPDATE urls
             SET attempt_count = ?1, updated_at = ?2, next_attempt_at = ?3
             WHERE url_key = ?4 AND state = 'in_flight' AND lease_token = ?5",
            params![
                attempt_no,
                record.finished_at,
                record.next_attempt_at,
                record.url_key,
                record.lease_token,
            ],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        transaction.commit().map_err(storage_error)?;
        return Ok(None);
    }
    transaction.commit().map_err(storage_error)?;
    Ok(Some(attempt_no.max(0) as u32))
}

/// Insert a link edge, ignoring duplicates for the same source/target pair.
pub fn insert_link_row(conn: &Connection, link: &LinkRow) -> Result<(), CrawlError> {
    insert_link_row_count(conn, link).map(|_| ())
}

fn insert_link_row_count(conn: &Connection, link: &LinkRow) -> Result<usize, CrawlError> {
    let changed = conn
        .execute(
            "INSERT INTO links (
                source_url, target_url, anchor_text, kind, source_host, target_host,
                source_depth, exclusion_reason
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (source_url, target_url) DO UPDATE SET
                anchor_text = excluded.anchor_text
             WHERE links.anchor_text = '' AND excluded.anchor_text != ''",
            params![
                link.source_url,
                link.target_url,
                link.anchor_text,
                link.kind.as_str(),
                link.source_host,
                link.target_host,
                i64::from(link.source_depth),
                link.exclusion_reason.map(ExclusionReason::as_str),
            ],
        )
        .map_err(storage_error)?;
    Ok(changed)
}

/// Load all committed link rows in discovery order.
pub fn load_links(conn: &Connection) -> Result<Vec<LinkRow>, CrawlError> {
    let mut statement = conn
        .prepare(
            "SELECT source_url, target_url, anchor_text, kind, source_host,
                    target_host, source_depth, exclusion_reason
             FROM links ORDER BY id ASC",
        )
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, Option<String>>(7)?,
            ))
        })
        .map_err(storage_error)?;
    let mut links = Vec::new();
    for row in rows {
        let (
            source_url,
            target_url,
            anchor_text,
            kind,
            source_host,
            target_host,
            source_depth,
            exclusion_reason,
        ) = row.map_err(storage_error)?;
        let kind =
            LinkKind::parse(&kind).ok_or_else(|| corrupt(format!("unknown link kind {kind}")))?;
        let exclusion_reason = match exclusion_reason {
            Some(value) => Some(
                ExclusionReason::parse(&value)
                    .ok_or_else(|| corrupt(format!("unknown exclusion reason {value}")))?,
            ),
            None => None,
        };
        links.push(LinkRow {
            source_url,
            target_url,
            anchor_text,
            kind,
            source_host,
            target_host,
            source_depth: source_depth.max(0) as u32,
            exclusion_reason,
        });
    }
    Ok(links)
}

/// Return whether `ancestor_url` appears in the recorded internal redirect
/// chain ending at `current_url` (which may be `ancestor_url` itself).
pub fn redirect_chain_contains(
    conn: &Connection,
    ancestor_url: &str,
    current_url: &str,
) -> Result<bool, CrawlError> {
    let mut cursor = current_url.to_owned();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..=crate::http::MAX_REDIRECT_HOPS + 1 {
        if cursor == ancestor_url {
            return Ok(true);
        }
        if !seen.insert(cursor.clone()) {
            return Ok(false);
        }
        let parent: Option<String> = conn
            .query_row(
                "SELECT source_url FROM links
                 WHERE target_url = ?1 AND kind = 'redirect'
                 ORDER BY id ASC LIMIT 1",
                params![cursor],
                |row| row.get(0),
            )
            .optional()
            .map_err(storage_error)?;
        match parent {
            Some(parent) => cursor = parent,
            None => return Ok(false),
        }
    }
    Ok(false)
}

/// Append one log entry with the next per-run sequence number.
pub fn append_log(
    conn: &mut Connection,
    level: LogLevel,
    message: &str,
    at: &str,
) -> Result<LogEntry, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let next_seq: i64 = transaction
        .query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM run_logs",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "INSERT INTO run_logs (seq, at, level, message) VALUES (?1, ?2, ?3, ?4)",
            params![next_seq, at, level.as_str(), message],
        )
        .map_err(storage_error)?;
    transaction.commit().map_err(storage_error)?;
    Ok(LogEntry {
        seq: next_seq.max(0) as u64,
        at: at.to_owned(),
        level,
        message: message.to_owned(),
    })
}

/// Cursor-page run logs newest-first pages returned oldest-to-newest within each page.
pub fn list_logs(
    conn: &Connection,
    cursor: Option<&str>,
    limit: usize,
) -> Result<LogPage, CrawlError> {
    let limit = if limit == 0 { 100 } else { limit.min(1000) };
    let before: Option<i64> = match cursor {
        Some(value) => Some(
            value
                .parse::<i64>()
                .map_err(|_| CrawlError::InvalidConfig {
                    field: "cursor".to_owned(),
                    message: "invalid log cursor".to_owned(),
                })?,
        ),
        None => None,
    };
    let fetch_limit = (limit + 1) as i64;
    let mut items = Vec::new();
    if let Some(before) = before {
        let mut statement = conn
            .prepare(
                "SELECT seq, at, level, message FROM run_logs
                 WHERE seq < ?1 ORDER BY seq DESC LIMIT ?2",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(params![before, fetch_limit], log_entry_from_row)
            .map_err(storage_error)?;
        for row in rows {
            items.push(row.map_err(storage_error)?);
        }
    } else {
        let mut statement = conn
            .prepare(
                "SELECT seq, at, level, message FROM run_logs
                 ORDER BY seq DESC LIMIT ?1",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(params![fetch_limit], log_entry_from_row)
            .map_err(storage_error)?;
        for row in rows {
            items.push(row.map_err(storage_error)?);
        }
    }
    let has_more = items.len() > limit;
    if has_more {
        items.truncate(limit);
    }
    let next_cursor = if has_more {
        items.last().map(|entry| entry.seq.to_string())
    } else {
        None
    };
    items.reverse();
    Ok(LogPage { items, next_cursor })
}

/// Load every log entry in ascending sequence order for export.
pub fn load_all_logs(conn: &Connection) -> Result<Vec<LogEntry>, CrawlError> {
    let mut statement = conn
        .prepare("SELECT seq, at, level, message FROM run_logs ORDER BY seq ASC")
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], log_entry_from_row)
        .map_err(storage_error)?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(row.map_err(storage_error)?);
    }
    Ok(entries)
}

fn log_entry_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LogEntry> {
    let seq: i64 = row.get(0)?;
    let at: String = row.get(1)?;
    let level: String = row.get(2)?;
    let message: String = row.get(3)?;
    let level = LogLevel::parse(&level).unwrap_or(LogLevel::Info);
    Ok(LogEntry {
        seq: seq.max(0) as u64,
        at,
        level,
        message,
    })
}

/// Persist one run event by sequence number.
pub fn record_event(
    conn: &Connection,
    seq: u64,
    at: &str,
    kind: &str,
    payload: &str,
) -> Result<(), CrawlError> {
    conn.execute(
        "INSERT INTO run_events (seq, at, kind, payload) VALUES (?1, ?2, ?3, ?4)",
        params![seq as i64, at, kind, payload],
    )
    .map_err(storage_error)?;
    Ok(())
}

/// Highest persisted run event sequence number, or 0 when none exist.
pub fn max_event_seq(conn: &Connection) -> Result<u64, CrawlError> {
    let seq: i64 = conn
        .query_row("SELECT COALESCE(MAX(seq), 0) FROM run_events", [], |row| {
            row.get(0)
        })
        .map_err(storage_error)?;
    Ok(seq.max(0) as u64)
}

/// Update the run lifecycle state and associated timestamps.
pub fn set_run_state(
    conn: &Connection,
    state: RunState,
    pause_reason: Option<PauseReason>,
    error_summary: Option<&str>,
    at: &str,
) -> Result<(), CrawlError> {
    let changed = conn
        .execute(
            "UPDATE run
             SET state = ?1,
                 pause_reason = ?2,
                 error_summary = ?3,
                 updated_at = ?4,
                 started_at = CASE
                     WHEN ?1 = 'running' AND started_at IS NULL THEN ?4
                     ELSE started_at
                 END,
                 finished_at = CASE
                     WHEN ?1 IN ('cancelled', 'completed', 'completed_with_errors', 'failed') THEN ?4
                     ELSE finished_at
                 END
             WHERE id = 1",
            params![
                state.as_str(),
                pause_reason.map(PauseReason::as_str),
                error_summary,
                at,
            ],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        return Err(CrawlError::NotFound {
            message: "run row is missing from run.db".to_owned(),
        });
    }
    Ok(())
}

/// Record the detected browser version label in the singleton run row.
pub fn set_browser_version(conn: &Connection, version: Option<&str>) -> Result<(), CrawlError> {
    let changed = conn
        .execute(
            "UPDATE run SET browser_version = ?1 WHERE id = 1",
            params![version],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        return Err(CrawlError::NotFound {
            message: "run row is missing from run.db".to_owned(),
        });
    }
    Ok(())
}

/// Update the manifest export generation counter.
pub fn set_export_generation(conn: &Connection, generation: u64) -> Result<(), CrawlError> {
    conn.execute(
        "UPDATE run SET export_generation = ?1, updated_at = updated_at WHERE id = 1",
        params![generation as i64],
    )
    .map_err(storage_error)?;
    Ok(())
}

/// Load per-origin challenge state, or `None` when the origin has no row.
pub fn load_origin_verification(
    conn: &Connection,
    origin: &str,
) -> Result<Option<OriginVerificationState>, CrawlError> {
    conn.query_row(
        "SELECT origin, host, consecutive_attempts, browser_only, blocked_challenge
         FROM origin_verification WHERE origin = ?1",
        params![origin],
        |row| {
            let attempts: i64 = row.get(2)?;
            let browser_only: i64 = row.get(3)?;
            let blocked: i64 = row.get(4)?;
            Ok(OriginVerificationState {
                origin: row.get(0)?,
                host: row.get(1)?,
                consecutive_attempts: attempts.clamp(0, i64::from(u8::MAX)) as u8,
                browser_only: browser_only != 0,
                blocked_challenge: blocked != 0,
            })
        },
    )
    .optional()
    .map_err(storage_error)
}

/// Insert or replace per-origin challenge state.
pub fn upsert_origin_verification(
    conn: &Connection,
    state: &OriginVerificationState,
    now: &str,
) -> Result<(), CrawlError> {
    conn.execute(
        "INSERT INTO origin_verification (
            origin, host, consecutive_attempts, browser_only, blocked_challenge, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (origin) DO UPDATE SET
            host = excluded.host,
            consecutive_attempts = excluded.consecutive_attempts,
            browser_only = excluded.browser_only,
            blocked_challenge = excluded.blocked_challenge,
            updated_at = excluded.updated_at",
        params![
            state.origin,
            state.host,
            i64::from(state.consecutive_attempts),
            i64::from(state.browser_only),
            i64::from(state.blocked_challenge),
            now,
        ],
    )
    .map_err(storage_error)?;
    Ok(())
}

/// Persist or clear the run's pending verification record.
///
/// This direct helper does not bind a retry trigger, so any previously stored
/// trigger key/URL is cleared to avoid stale retry ownership.
pub fn set_pending_verification(
    conn: &Connection,
    pending: Option<&PendingVerification>,
) -> Result<(), CrawlError> {
    set_pending_verification_with_trigger(conn, pending, None, None)
}

/// Persist or clear the pending verification record together with the
/// triggering URL bound for retry recovery.
pub fn set_pending_verification_with_trigger(
    conn: &Connection,
    pending: Option<&PendingVerification>,
    trigger_url_key: Option<&str>,
    trigger_url: Option<&str>,
) -> Result<(), CrawlError> {
    let payload = match pending {
        Some(pending) => Some(serde_json::to_string(pending).map_err(|error| {
            corrupt(format!("failed to serialize pending verification: {error}"))
        })?),
        None => None,
    };
    let trigger_url_key = pending.and(trigger_url_key);
    let trigger_url = pending.and(trigger_url);
    let changed = conn
        .execute(
            "UPDATE run
             SET pending_verification_json = ?1,
                 pending_trigger_url_key = ?2,
                 pending_trigger_url = ?3
             WHERE id = 1",
            params![payload, trigger_url_key, trigger_url],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        return Err(CrawlError::NotFound {
            message: "run row is missing from run.db".to_owned(),
        });
    }
    Ok(())
}

/// Skip all queued/in-flight URLs belonging to one origin with `reason`.
pub fn skip_origin_queued_urls(
    conn: &mut Connection,
    origin: &str,
    host: &str,
    reason: &str,
    now: &str,
) -> Result<u64, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let rows: Vec<(String, String)> = {
        let mut statement = transaction
            .prepare(
                "SELECT url_key, canonical_url FROM urls
                 WHERE host = ?1 AND state IN ('queued', 'in_flight')",
            )
            .map_err(storage_error)?;
        let mapped = statement
            .query_map(params![host], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage_error)?;
        let mut rows = Vec::new();
        for row in mapped {
            rows.push(row.map_err(storage_error)?);
        }
        rows
    };
    let mut skipped = 0_u64;
    for (url_key, canonical_url) in rows {
        let matches = url::Url::parse(&canonical_url)
            .ok()
            .is_some_and(|url| crate::robots::origin_key(&url) == origin);
        if !matches {
            continue;
        }
        let changed = transaction
            .execute(
                "UPDATE urls
                 SET state = 'skipped', lease_token = NULL, lease_expires_at = NULL,
                     skip_reason = ?1, error = NULL, next_attempt_at = NULL,
                     completed_at = ?2, updated_at = ?2
                 WHERE url_key = ?3 AND state IN ('queued', 'in_flight')",
                params![reason, now, url_key],
            )
            .map_err(storage_error)?;
        skipped = skipped.saturating_add(changed as u64);
    }
    transaction.commit().map_err(storage_error)?;
    Ok(skipped)
}

/// Persist secret-free session metadata after a browser harvest.
pub fn set_session_metadata(
    conn: &Connection,
    metadata: &SessionMetadata,
) -> Result<(), CrawlError> {
    let changed = conn
        .execute(
            "UPDATE session_state SET harvested_at = ?1, user_agent = ?2 WHERE id = 1",
            params![metadata.harvested_at, metadata.user_agent],
        )
        .map_err(storage_error)?;
    if changed != 1 {
        return Err(CrawlError::NotFound {
            message: "session_state row is missing from run.db".to_owned(),
        });
    }
    Ok(())
}

/// Load secret-free session metadata.
pub fn load_session_metadata(conn: &Connection) -> Result<SessionMetadata, CrawlError> {
    conn.query_row(
        "SELECT harvested_at, user_agent FROM session_state WHERE id = 1",
        [],
        |row| {
            Ok(SessionMetadata {
                harvested_at: row.get(0)?,
                user_agent: row.get(1)?,
            })
        },
    )
    .optional()
    .map_err(storage_error)
    .map(|value| value.unwrap_or_default())
}

/// Count committed raw and mirror artifacts.
pub fn committed_artifact_counts(conn: &Connection) -> Result<(u64, u64), CrawlError> {
    let saved: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM artifacts WHERE state = 'committed' AND kind = 'raw'",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    let mirrored: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM artifacts
             WHERE state = 'committed' AND kind IN ('mirror', 'asset')",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    Ok((saved.max(0) as u64, mirrored.max(0) as u64))
}

/// Number of URLs skipped with a specific reason.
pub fn count_skipped_reason(conn: &Connection, reason: &str) -> Result<u64, CrawlError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM urls WHERE state = 'skipped' AND skip_reason = ?1",
            params![reason],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    Ok(count.max(0) as u64)
}

/// Number of URLs skipped with reason `blocked_challenge`.
pub fn count_blocked_challenges(conn: &Connection) -> Result<u64, CrawlError> {
    count_skipped_reason(conn, "blocked_challenge")
}

/// Load the set of excluded host keys for a run.
pub fn load_excluded_hosts(conn: &Connection) -> Result<HashSet<String>, CrawlError> {
    let mut statement = conn
        .prepare("SELECT host FROM excluded_hosts")
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(storage_error)?;
    let mut hosts = HashSet::new();
    for row in rows {
        hosts.insert(row.map_err(storage_error)?);
    }
    Ok(hosts)
}

/// Return whether a host is excluded for the run.
pub fn is_host_excluded(conn: &Connection, host: &str) -> Result<bool, CrawlError> {
    let excluded: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM excluded_hosts WHERE host = ?1)",
            params![host],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    Ok(excluded)
}

/// Compute link classification and exclusion reason under the current excluded-host policy.
///
/// Existing rows with an explicit stored `exclusion_reason` remain excluded for
/// compatibility with directly inserted test rows and legacy state.
pub fn classify_link_policy(
    link: &mut LinkRow,
    scope_info: &ScopeInfo,
    excluded_hosts: &HashSet<String>,
) -> LinkClassification {
    let stored = link.exclusion_reason;
    let source_key = scope_host_key(&link.source_host);
    let target_key = scope_host_key(&link.target_host);
    let target_in_scope = host_in_scope(scope_info, &target_key);
    let source_excluded = excluded_hosts.contains(&source_key)
        || matches!(
            stored,
            Some(ExclusionReason::SourceHostExcluded | ExclusionReason::BothHostsExcluded)
        );
    let target_excluded = (target_in_scope && excluded_hosts.contains(&target_key))
        || matches!(
            stored,
            Some(ExclusionReason::TargetHostExcluded | ExclusionReason::BothHostsExcluded)
        );
    let (classification, reason) = if source_excluded && target_excluded {
        (
            LinkClassification::Excluded,
            Some(ExclusionReason::BothHostsExcluded),
        )
    } else if source_excluded {
        (
            LinkClassification::Excluded,
            Some(ExclusionReason::SourceHostExcluded),
        )
    } else if target_excluded {
        (
            LinkClassification::Excluded,
            Some(ExclusionReason::TargetHostExcluded),
        )
    } else if target_in_scope {
        (LinkClassification::Internal, None)
    } else {
        (LinkClassification::External, None)
    };
    link.exclusion_reason = reason;
    classification
}

fn with_read_snapshot<T>(
    conn: &Connection,
    query: impl FnOnce(&Connection) -> Result<T, CrawlError>,
) -> Result<T, CrawlError> {
    conn.execute_batch("BEGIN").map_err(storage_error)?;
    match query(conn) {
        Ok(value) => {
            conn.execute_batch("COMMIT").map_err(storage_error)?;
            Ok(value)
        }
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

/// Load classified link rows in discovery order.
pub fn load_classified_links(conn: &Connection) -> Result<Vec<LinkRow>, CrawlError> {
    with_read_snapshot(conn, |conn| {
        load_classified_links_with_id(conn)
            .map(|rows| rows.into_iter().map(|(_, row)| row).collect())
    })
}

fn load_classified_links_with_id(conn: &Connection) -> Result<Vec<(i64, LinkRow)>, CrawlError> {
    let run = load_run(conn)?;
    let scope_info = ScopeInfo {
        registrable_domain: run.registrable_domain,
        scope: run.scope,
    };
    let excluded_hosts = load_excluded_hosts(conn)?;
    let mut statement = conn
        .prepare(
            "SELECT id, source_url, target_url, anchor_text, kind, source_host,
                    target_host, source_depth, exclusion_reason
             FROM links ORDER BY id ASC",
        )
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, Option<String>>(8)?,
            ))
        })
        .map_err(storage_error)?;
    let mut links = Vec::new();
    for row in rows {
        let (
            id,
            source_url,
            target_url,
            anchor_text,
            kind,
            source_host,
            target_host,
            source_depth,
            exclusion_reason,
        ) = row.map_err(storage_error)?;
        let kind =
            LinkKind::parse(&kind).ok_or_else(|| corrupt(format!("unknown link kind {kind}")))?;
        let exclusion_reason = match exclusion_reason {
            Some(value) => Some(
                ExclusionReason::parse(&value)
                    .ok_or_else(|| corrupt(format!("unknown exclusion reason {value}")))?,
            ),
            None => None,
        };
        let mut link = LinkRow {
            source_url,
            target_url,
            anchor_text,
            kind,
            source_host,
            target_host,
            source_depth: source_depth.max(0) as u32,
            exclusion_reason,
        };
        let _ = classify_link_policy(&mut link, &scope_info, &excluded_hosts);
        links.push((id, link));
    }
    Ok(links)
}

/// Cursor-page classified links with optional search over source, target, and anchor text.
pub fn query_links(conn: &Connection, query: &LinkQuery) -> Result<LinkPage, CrawlError> {
    with_read_snapshot(conn, |conn| query_links_snapshot(conn, query))
}

fn query_links_snapshot(conn: &Connection, query: &LinkQuery) -> Result<LinkPage, CrawlError> {
    const BATCH_SIZE: i64 = 256;
    let limit = if query.limit == 0 {
        100
    } else {
        query.limit.min(1000)
    };
    let after_id: i64 = match query.cursor.as_deref() {
        Some(value) => value
            .parse::<i64>()
            .map_err(|_| CrawlError::InvalidConfig {
                field: "cursor".to_owned(),
                message: "invalid link cursor".to_owned(),
            })?,
        None => 0,
    };
    let search = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_lowercase);
    let run = load_run(conn)?;
    let scope_info = ScopeInfo {
        registrable_domain: run.registrable_domain,
        scope: run.scope,
    };
    let excluded_hosts = load_excluded_hosts(conn)?;
    let mut items = Vec::new();
    let mut last_returned_id = None;
    let mut has_more = false;
    let mut batch_after = after_id;
    'pages: loop {
        let rows = {
            let mut statement = conn
                .prepare(
                    "SELECT id, source_url, target_url, anchor_text, kind, source_host,
                            target_host, source_depth, exclusion_reason
                     FROM links
                     WHERE id > ?1
                     ORDER BY id ASC
                     LIMIT ?2",
                )
                .map_err(storage_error)?;
            let mapped = statement
                .query_map(params![batch_after, BATCH_SIZE], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, Option<String>>(8)?,
                    ))
                })
                .map_err(storage_error)?;
            let mut rows = Vec::new();
            for row in mapped {
                rows.push(row.map_err(storage_error)?);
            }
            rows
        };
        if rows.is_empty() {
            break;
        }
        for (
            id,
            source_url,
            target_url,
            anchor_text,
            kind,
            source_host,
            target_host,
            source_depth,
            exclusion_reason,
        ) in rows
        {
            batch_after = id;
            let kind = LinkKind::parse(&kind)
                .ok_or_else(|| corrupt(format!("unknown link kind {kind}")))?;
            let exclusion_reason = match exclusion_reason {
                Some(value) => Some(
                    ExclusionReason::parse(&value)
                        .ok_or_else(|| corrupt(format!("unknown exclusion reason {value}")))?,
                ),
                None => None,
            };
            let mut link = LinkRow {
                source_url,
                target_url,
                anchor_text,
                kind,
                source_host,
                target_host,
                source_depth: source_depth.max(0) as u32,
                exclusion_reason,
            };
            let classification = classify_link_policy(&mut link, &scope_info, &excluded_hosts);
            if classification != query.classification {
                continue;
            }
            if let Some(search) = &search {
                let matches = link.source_url.to_lowercase().contains(search)
                    || link.target_url.to_lowercase().contains(search)
                    || link.anchor_text.to_lowercase().contains(search);
                if !matches {
                    continue;
                }
            }
            if items.len() == limit {
                has_more = true;
                break 'pages;
            }
            last_returned_id = Some(id);
            items.push(link);
        }
    }
    let next_cursor = if has_more {
        last_returned_id.map(|id| id.to_string())
    } else {
        None
    };
    Ok(LinkPage { items, next_cursor })
}

/// Build active and excluded subdomain records for a run.
pub fn load_subdomains(conn: &Connection) -> Result<SubdomainList, CrawlError> {
    with_read_snapshot(conn, load_subdomains_snapshot)
}

fn load_subdomains_snapshot(conn: &Connection) -> Result<SubdomainList, CrawlError> {
    let run = load_run(conn)?;
    let root = url::Url::parse(&run.root_url)
        .map_err(|error| corrupt(format!("invalid stored root URL: {error}")))?;
    let root_host = scope_host_key(
        root.host_str()
            .ok_or_else(|| corrupt("stored root URL has no host"))?,
    );
    let mut excluded: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    {
        let mut statement = conn
            .prepare("SELECT host, excluded_at FROM excluded_hosts")
            .map_err(storage_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage_error)?;
        for row in rows {
            let (host, excluded_at) = row.map_err(storage_error)?;
            excluded.insert(scope_host_key(&host), excluded_at);
        }
    }
    let mut counts: std::collections::HashMap<String, (u64, u64)> =
        std::collections::HashMap::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT host,
                        COUNT(*),
                        COALESCE(SUM(CASE WHEN kind = 'page' AND state = 'done' THEN 1 ELSE 0 END), 0)
                 FROM urls GROUP BY host",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(storage_error)?;
        for row in rows {
            let (host, discovered, crawled) = row.map_err(storage_error)?;
            counts.insert(
                scope_host_key(&host),
                (discovered.max(0) as u64, crawled.max(0) as u64),
            );
        }
    }
    let mut hosts: HashSet<String> = counts.keys().cloned().collect();
    hosts.extend(excluded.keys().cloned());
    hosts.insert(root_host.clone());
    let mut active = Vec::new();
    let mut excluded_records = Vec::new();
    for host in hosts {
        let is_root = host == root_host;
        let (discovered_urls, crawled_urls) = counts.get(&host).copied().unwrap_or((0, 0));
        let excluded_at = if is_root {
            None
        } else {
            excluded.get(&host).cloned()
        };
        let record = SubdomainRecord {
            host: host.clone(),
            is_root,
            discovered_urls,
            crawled_urls,
            excluded_at: excluded_at.clone(),
        };
        if excluded_at.is_some() {
            excluded_records.push(record);
        } else {
            active.push(record);
        }
    }
    active.sort_by(|left, right| {
        right
            .is_root
            .cmp(&left.is_root)
            .then_with(|| left.host.cmp(&right.host))
    });
    excluded_records.sort_by(|left, right| left.host.cmp(&right.host));
    Ok(SubdomainList {
        active,
        excluded: excluded_records,
    })
}

/// Load one subdomain record for a host.
pub fn load_subdomain_record(
    conn: &Connection,
    host: &str,
    root_host: &str,
) -> Result<SubdomainRecord, CrawlError> {
    let host = scope_host_key(host);
    let (discovered, crawled): (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(CASE WHEN kind = 'page' AND state = 'done' THEN 1 ELSE 0 END), 0)
             FROM urls WHERE host = ?1",
            params![host],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(storage_error)?;
    let excluded_at: Option<String> = conn
        .query_row(
            "SELECT excluded_at FROM excluded_hosts WHERE host = ?1",
            params![host],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)?;
    Ok(SubdomainRecord {
        is_root: host == root_host,
        host,
        discovered_urls: discovered.max(0) as u64,
        crawled_urls: crawled.max(0) as u64,
        excluded_at,
    })
}

/// Exclude one exact non-root host in a single short write transaction.
pub fn exclude_host(
    conn: &mut Connection,
    host: &str,
    root_host: &str,
    now: &str,
) -> Result<ExcludeHostOutcome, CrawlError> {
    let host = scope_host_key(host);
    let root_host = scope_host_key(root_host);
    if host == root_host {
        return Err(CrawlError::InvalidConfig {
            field: "host".to_owned(),
            message: "the root host cannot be excluded".to_owned(),
        });
    }
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let run = load_run(&transaction)?;
    let already: Option<String> = transaction
        .query_row(
            "SELECT excluded_at FROM excluded_hosts WHERE host = ?1",
            params![host],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)?;
    if already.is_some() {
        // Repeat exclusion retries cleanup of any artifact rows that were
        // marked removed (e.g. after a transient Windows sharing violation).
        let pending_artifacts = load_artifact_cleanup_paths(&transaction, &host, true)?;
        let record = load_subdomain_record(&transaction, &host, &root_host)?;
        transaction.commit().map_err(storage_error)?;
        return Ok(ExcludeHostOutcome {
            record,
            already_excluded: true,
            pending_artifacts,
        });
    }
    if run.state.is_terminal() {
        return Err(CrawlError::InvalidStateTransition {
            state: run.state,
            action: "exclude a subdomain on a terminal run".to_owned(),
        });
    }
    let pending_artifacts = load_artifact_cleanup_paths(&transaction, &host, false)?;
    transaction
        .execute(
            "INSERT INTO excluded_hosts (host, excluded_at) VALUES (?1, ?2)",
            params![host, now],
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "UPDATE urls
             SET state = 'excluded', lease_token = NULL, lease_expires_at = NULL,
                 next_attempt_at = NULL, excluded_at = ?1, completed_at = ?1, updated_at = ?1
             WHERE host = ?2 AND state IN ('queued', 'in_flight')",
            params![now, host],
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "UPDATE urls
             SET excluded_at = COALESCE(excluded_at, ?1), updated_at = ?1
             WHERE host = ?2 AND state IN ('done', 'failed', 'skipped', 'excluded')",
            params![now, host],
        )
        .map_err(storage_error)?;
    transaction
        .execute(
            "UPDATE artifacts
             SET state = CASE WHEN state = 'pending' THEN 'removed' ELSE state END,
                 excluded = 1
             WHERE host = ?1",
            params![host],
        )
        .map_err(storage_error)?;
    if let Some(pending_json) = run.pending_verification.as_ref() {
        let pending_host = scope_host_key(&pending_json.host);
        if pending_host == host {
            transaction
                .execute(
                    "UPDATE run
                     SET pending_verification_json = NULL,
                         pending_trigger_url_key = NULL,
                         pending_trigger_url = NULL
                     WHERE id = 1",
                    [],
                )
                .map_err(storage_error)?;
        }
    }
    let record = load_subdomain_record(&transaction, &host, &root_host)?;
    transaction.commit().map_err(storage_error)?;
    Ok(ExcludeHostOutcome {
        record,
        already_excluded: false,
        pending_artifacts,
    })
}

fn load_artifact_cleanup_paths(
    conn: &Connection,
    host: &str,
    include_removed: bool,
) -> Result<Vec<ArtifactPath>, CrawlError> {
    let state_filter = if include_removed {
        "'pending', 'removed'"
    } else {
        "'pending'"
    };
    let mut statement = conn
        .prepare(&format!(
            "SELECT relative_path, temp_path FROM artifacts
             WHERE host = ?1 AND state IN ({state_filter}) ORDER BY id ASC"
        ))
        .map_err(storage_error)?;
    let rows = statement
        .query_map(params![host], |row| {
            Ok(ArtifactPath {
                relative_path: row.get(0)?,
                temp_path: row.get(1)?,
            })
        })
        .map_err(storage_error)?;
    let mut paths = Vec::new();
    for row in rows {
        paths.push(row.map_err(storage_error)?);
    }
    Ok(paths)
}

/// Load committed artifacts for manifest file listing.
pub fn load_committed_artifacts(conn: &Connection) -> Result<Vec<ArtifactFile>, CrawlError> {
    let mut statement = conn
        .prepare(
            "SELECT relative_path, kind, size_bytes, sha256, excluded, host
             FROM artifacts WHERE state = 'committed' ORDER BY id ASC",
        )
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| {
            let size: i64 = row.get(2)?;
            let excluded: i64 = row.get(4)?;
            Ok(ArtifactFile {
                relative_path: row.get(0)?,
                kind: row.get(1)?,
                size_bytes: size.max(0) as u64,
                sha256: row.get(3)?,
                excluded: excluded != 0,
                host: row.get(5)?,
            })
        })
        .map_err(storage_error)?;
    let mut artifacts = Vec::new();
    for row in rows {
        artifacts.push(row.map_err(storage_error)?);
    }
    Ok(artifacts)
}

/// Load cached robots rules for an origin.
pub fn get_robots_cache(
    conn: &Connection,
    origin: &str,
) -> Result<Option<CachedRobots>, CrawlError> {
    let row = conn
        .query_row(
            "SELECT origin, outcome, body, crawl_delay_ms, fetched_at
             FROM robots_cache WHERE origin = ?1",
            params![origin],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, String>(4)?,
                ))
            },
        )
        .optional()
        .map_err(storage_error)?;
    let Some((origin, outcome, body, crawl_delay_ms, fetched_at)) = row else {
        return Ok(None);
    };
    let outcome = RobotsOutcome::parse(&outcome)
        .ok_or_else(|| corrupt(format!("unknown robots outcome {outcome}")))?;
    Ok(Some(CachedRobots {
        origin,
        outcome,
        body,
        crawl_delay_ms: crawl_delay_ms.map(|value| value.max(0) as u64),
        fetched_at,
    }))
}

/// Insert or replace cached robots rules for an origin.
pub fn upsert_robots_cache(conn: &Connection, cached: &CachedRobots) -> Result<(), CrawlError> {
    conn.execute(
        "INSERT INTO robots_cache (origin, outcome, body, crawl_delay_ms, fetched_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (origin) DO UPDATE SET
            outcome = excluded.outcome,
            body = excluded.body,
            crawl_delay_ms = excluded.crawl_delay_ms,
            fetched_at = excluded.fetched_at",
        params![
            cached.origin,
            cached.outcome.as_str(),
            cached.body,
            cached.crawl_delay_ms.map(|value| value as i64),
            cached.fetched_at,
        ],
    )
    .map_err(storage_error)?;
    Ok(())
}

fn insert_match_row(conn: &Connection, url_key: &str, row: &MatchRow) -> Result<(), CrawlError> {
    conn.execute(
        "INSERT INTO matches (
            url_key, pattern_set, pattern, kind, url, host, match_text, context
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            url_key,
            row.pattern_set,
            row.pattern,
            row.kind.as_str(),
            row.url,
            row.host,
            row.r#match,
            row.context,
        ],
    )
    .map_err(storage_error)?;
    Ok(())
}

fn match_row_from_values(
    pattern_set: String,
    pattern: String,
    kind: String,
    url: String,
    host: String,
    match_text: String,
    context: String,
) -> Result<MatchRow, CrawlError> {
    let kind =
        PatternKind::parse(&kind).ok_or_else(|| corrupt(format!("unknown match kind {kind}")))?;
    Ok(MatchRow {
        pattern_set,
        pattern,
        kind,
        url,
        host,
        r#match: match_text,
        context,
    })
}

/// Cursor-page active flag matches with filters, search, and scan coverage.
pub fn query_matches(conn: &Connection, query: &MatchQuery) -> Result<MatchPage, CrawlError> {
    with_read_snapshot(conn, |conn| query_matches_snapshot(conn, query))
}

fn query_matches_snapshot(conn: &Connection, query: &MatchQuery) -> Result<MatchPage, CrawlError> {
    const BATCH_SIZE: i64 = 256;
    let limit = if query.limit == 0 {
        100
    } else {
        query.limit.min(1000)
    };
    let after_id: i64 = match query.cursor.as_deref() {
        Some(value) => value
            .parse::<i64>()
            .map_err(|_| CrawlError::InvalidConfig {
                field: "cursor".to_owned(),
                message: "invalid match cursor".to_owned(),
            })?,
        None => 0,
    };
    let search = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_lowercase);
    let coverage = load_scan_coverage(conn)?;
    let mut items = Vec::new();
    let mut last_returned_id = None;
    let mut has_more = false;
    let mut batch_after = after_id;
    'pages: loop {
        let rows = {
            let mut statement = conn
                .prepare(
                    "SELECT m.id, m.pattern_set, m.pattern, m.kind, m.url, m.host,
                            m.match_text, m.context
                     FROM matches m
                     WHERE m.id > ?1
                       AND NOT EXISTS (
                           SELECT 1 FROM excluded_hosts e WHERE e.host = m.host
                       )
                     ORDER BY m.id ASC
                     LIMIT ?2",
                )
                .map_err(storage_error)?;
            let mapped = statement
                .query_map(params![batch_after, BATCH_SIZE], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                    ))
                })
                .map_err(storage_error)?;
            let mut rows = Vec::new();
            for row in mapped {
                rows.push(row.map_err(storage_error)?);
            }
            rows
        };
        if rows.is_empty() {
            break;
        }
        for (id, pattern_set, pattern, kind, url, host, match_text, context) in rows {
            batch_after = id;
            let row =
                match_row_from_values(pattern_set, pattern, kind, url, host, match_text, context)?;
            if let Some(filter) = query.pattern_set.as_deref()
                && row.pattern_set != filter
            {
                continue;
            }
            if let Some(search) = &search {
                let matches = row.pattern_set.to_lowercase().contains(search)
                    || row.pattern.to_lowercase().contains(search)
                    || row.url.to_lowercase().contains(search)
                    || row.host.to_lowercase().contains(search)
                    || row.r#match.to_lowercase().contains(search)
                    || row.context.to_lowercase().contains(search);
                if !matches {
                    continue;
                }
            }
            if items.len() == limit {
                has_more = true;
                break 'pages;
            }
            last_returned_id = Some(id);
            items.push(row);
        }
    }
    let next_cursor = if has_more {
        last_returned_id.map(|id| id.to_string())
    } else {
        None
    };
    Ok(MatchPage {
        items,
        next_cursor,
        coverage,
    })
}

/// Load every active match row in discovery order for the JSONL export.
///
/// The exporter already holds a read transaction; this helper does not open
/// a nested snapshot transaction.
pub fn load_active_matches(conn: &Connection) -> Result<Vec<MatchRow>, CrawlError> {
    let mut statement = conn
        .prepare(
            "SELECT m.pattern_set, m.pattern, m.kind, m.url, m.host,
                    m.match_text, m.context
             FROM matches m
             WHERE NOT EXISTS (
                 SELECT 1 FROM excluded_hosts e WHERE e.host = m.host
             )
             ORDER BY m.id ASC",
        )
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })
        .map_err(storage_error)?;
    let mut matches = Vec::new();
    for row in rows {
        let (pattern_set, pattern, kind, url, host, match_text, context) =
            row.map_err(storage_error)?;
        matches.push(match_row_from_values(
            pattern_set,
            pattern,
            kind,
            url,
            host,
            match_text,
            context,
        )?);
    }
    Ok(matches)
}

/// Aggregate scan coverage counters for active hosts.
pub fn load_scan_coverage(conn: &Connection) -> Result<ScanCoverage, CrawlError> {
    let counts = conn
        .query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN s.outcome IN ('scanned', 'partial') THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN s.outcome = 'partial' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN s.outcome = 'non_text' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN s.outcome = 'failed' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN s.truncated = 1 THEN 1 ELSE 0 END), 0)
             FROM scan_results s
             WHERE NOT EXISTS (
                 SELECT 1 FROM excluded_hosts e WHERE e.host = s.host
             )",
            [],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .map_err(storage_error)?;
    Ok(ScanCoverage {
        pages_scanned: counts.0.max(0) as u64,
        pages_partial: counts.1.max(0) as u64,
        non_text_skipped: counts.2.max(0) as u64,
        scan_failed: counts.3.max(0) as u64,
        matches_truncated: counts.4.max(0) as u64,
    })
}

/// Reserve a collision-free mirror relative path for a URL and artifact kind.
pub fn reserve_mirror_path(
    conn: &mut Connection,
    url_key: &str,
    kind: &str,
    url: &str,
    host: &str,
    base_relative: &str,
    now: &str,
) -> Result<String, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let existing: Option<String> = transaction
        .query_row(
            "SELECT relative_path FROM mirror_paths WHERE url_key = ?1 AND kind = ?2",
            params![url_key, kind],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)?;
    if let Some(existing) = existing {
        transaction.commit().map_err(storage_error)?;
        return Ok(existing);
    }
    for attempt in 0..10_000_u32 {
        let candidate = if attempt == 0 {
            base_relative.to_owned()
        } else {
            crate::paths::collision_suffixed_path(
                base_relative,
                format!("{url_key}:{kind}:{attempt}").as_bytes(),
            )
        };
        let path_key = candidate.to_lowercase();
        let conflict: bool = transaction
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM mirror_paths
                    WHERE path_key = ?1 OR relative_path = ?2
                 )",
                params![path_key, candidate],
                |row| row.get(0),
            )
            .map_err(storage_error)?;
        if conflict {
            continue;
        }
        transaction
            .execute(
                "INSERT INTO mirror_paths (
                    path_key, relative_path, url_key, kind, url, host, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![path_key, candidate, url_key, kind, url, host, now],
            )
            .map_err(storage_error)?;
        transaction.commit().map_err(storage_error)?;
        return Ok(candidate);
    }
    Err(CrawlError::Storage {
        path: None,
        message: "exhausted mirror path collision suffixes".to_owned(),
    })
}

/// Insert a pending artifact row inside a lease-fenced short transaction.
pub fn begin_pending_artifact(
    conn: &mut Connection,
    pending: &PendingArtifact,
) -> Result<PendingArtifactOutcome, CrawlError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage_error)?;
    let owner_host: Option<String> = transaction
        .query_row(
            "SELECT host FROM urls
             WHERE url_key = ?1 AND state = 'in_flight' AND lease_token = ?2",
            params![pending.url_key, pending.lease_token],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage_error)?;
    let Some(owner_host) = owner_host else {
        transaction.commit().map_err(storage_error)?;
        return Ok(PendingArtifactOutcome::StaleLease);
    };
    let excluded: bool = transaction
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM excluded_hosts WHERE host = ?1 OR host = ?2
             )",
            params![owner_host, pending.host],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    if excluded {
        transaction.commit().map_err(storage_error)?;
        return Ok(PendingArtifactOutcome::ExcludedHost);
    }
    transaction
        .execute(
            "INSERT INTO artifacts (
                artifact_id, url_key, kind, relative_path, temp_path, sha256,
                size_bytes, state, host, excluded, created_at, committed_at, content_type
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8, 0, ?9, NULL, ?10)",
            params![
                pending.artifact_id,
                pending.url_key,
                pending.kind,
                pending.relative_path,
                pending.temp_path,
                pending.sha256,
                pending.size_bytes as i64,
                pending.host,
                pending.created_at,
                pending.content_type,
            ],
        )
        .map_err(storage_error)?;
    transaction.commit().map_err(storage_error)?;
    Ok(PendingArtifactOutcome::Inserted)
}

/// Whether a claim is still owned by the supplied lease token.
pub fn claim_is_owned(
    conn: &Connection,
    url_key: &str,
    lease_token: &str,
) -> Result<bool, CrawlError> {
    let owned: bool = conn
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM urls
                WHERE url_key = ?1 AND state = 'in_flight' AND lease_token = ?2
             )",
            params![url_key, lease_token],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    Ok(owned)
}

/// Mark a pending artifact row removed after a fenced or excluded publish.
pub fn mark_artifact_removed(conn: &Connection, artifact_id: &str) -> Result<bool, CrawlError> {
    let changed = conn
        .execute(
            "UPDATE artifacts
             SET state = 'removed'
             WHERE artifact_id = ?1 AND state = 'pending'",
            params![artifact_id],
        )
        .map_err(storage_error)?;
    Ok(changed == 1)
}

/// Count pages skipped for raw saving because no HTTP response existed.
pub fn count_raw_skipped(conn: &Connection) -> Result<u64, CrawlError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM urls WHERE raw_skipped = 1",
            [],
            |row| row.get(0),
        )
        .map_err(storage_error)?;
    Ok(count.max(0) as u64)
}

pub(crate) fn storage_error(error: rusqlite::Error) -> CrawlError {
    CrawlError::Storage {
        path: None,
        message: error.to_string(),
    }
}

fn corrupt(message: impl Into<String>) -> CrawlError {
    CrawlError::Storage {
        path: None,
        message: message.into(),
    }
}
