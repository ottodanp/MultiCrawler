# multicrawler-crawler

Tauri-independent Rust crawl engine for MultiCrawler. The crate turns a frozen
site configuration into a resumable recursive crawl and produces contract-valid
SQLite state, link CSVs, flag matches JSONL, logs, `run.json`, optional raw page
responses, and an optional URL-path mirror. The public API is the
`Crawler Crate API (v1)` surface consumed by the client crate.

## Module Boundaries and Ownership

| Area | Modules | Responsibility |
|---|---|---|
| Public API and DTOs | `api.rs`, `error.rs`, `events.rs`, `gate.rs`, `config.rs` | Frozen `CrawlRun` / `CrawlHandle` / `RunReader` entry points, lifecycle/event enums, `CrawlRunSpec` snapshot validation, CSV/JSONL/API DTOs, typed errors, and the shared app-wide `RequestGate`. Types are Tauri-independent. |
| URL and robots policy | `url_scope.rs`, `frontier.rs`, `robots.rs` | Pinned PSL (`psl 2.1.280`) registrable-domain and exact-host scope, WHATWG `url` parsing with narrow RFC 3986 normalization, URL include/exclude/depth/page filters, and the RFC 9309 robots parser (`robotxt 0.7.0`, product token `MultiCrawler`) with per-origin cache and full `Crawl-delay` pacing floor. |
| Durable store | `store/mod.rs`, `store/schema.rs`, `store/queries.rs`, `run_dir.rs` | Single-writer SQLite actor per run plus short-lived read-only connections. Every write goes through the actor; lease-fenced claim/completion/artifact transactions live here. `run_dir.rs` validates the client-created run directory and creates `links/`, `flags/`, and `logs/`. |
| HTTP | `http.rs` | `reqwest 0.13.5` with explicit features (`rustls`, `http2`, `charset`, `cookies`, `gzip`, `brotli`, `zstd`, `deflate`, `stream`), no proxy, manual redirects (10-hop limit), timeouts, retry classification, header ceiling (`http1_max_headers`), streamed 10 MiB body cap, decompression, challenge signals. |
| Browser, rendering, and sessions | `browser/mod.rs`, `browser/chromium.rs`, `browser/render.rs`, `browser/session.rs`, `cookies.rs` | Installed-browser detection in Chrome/Edge/Chromium preference order, `chromiumoxide 0.9.1` gateway, per-run profile actor + OS advisory profile lock (`fs2`), headless render policy and request interception, user-driven headful verification, cooldown/`browser_only` escalation, CDP cookie harvest, per-run cookie jar, RFC 6265 matching, 15-minute harvested-session TTL, and secret redaction. |
| Extraction and flags | `extract/{html,links,css,shell}.rs`, `flags.rs` | HTML5 link/asset extraction with `<base>` resolution and dedup, CSS `url()`/`@import` parsing with recursion cap, JS app-shell classifier, bounded text decoding and linear-time literal/regex flag scanning (`aho-corasick`, `regex`). |
| Outputs | `outputs/{mod,csv,files,manifest,mirror,publish,raw,safe_fs}.rs`, `paths.rs` | Atomic snapshot exports written CSV/JSONL/log first and `run.json` last, pending-artifact two-stage publishing, raw page bodies without headers, URL-path mirroring with collision ledger, committed-file listings, and Windows-safe path mapping/containment assertions. |
| Supervisor and recovery | `run.rs`, `clock.rs` | BFS fair-claim dispatcher, per-site semaphore + shared `RequestGate` + per-origin pacing, retry parking, event emitter with per-run monotonic `seq` and coalescing, pause/cancel/resume, crash/storage recovery, and finalization. |
| Hidden test support | `test_hooks.rs`, `clock.rs` (test clock), hidden functions in `http.rs`, `browser/mod.rs`, `outputs/publish.rs` | Deterministic crash/storage-failure points, fixture host overrides, fake gateway registration, test clock, and artifact-race hook. These are always-compiled `#[doc(hidden)]` functions with no environment-variable trigger or auto-install path; only tests calling them explicitly activate them. Production runs never register hooks, clocks, gateways, or host overrides. |

The client owns app settings, site records, DPAPI secret storage, browser
profile directory root discovery, and run-directory allocation. The crawler
owns everything inside a run directory and never opens Tauri APIs, the app DB,
or the public internet for tests.

## Public API Surface (v1)

Re-exported from the crate root:

- `CrawlRun::start(run_dir, spec, secrets, gate, events)` and
  `CrawlRun::resume(...)`: initialize a new run or resume a paused/interrupted
  run from durable state. A run directory must already exist. `resume` on a
  terminal run returns `InvalidStateTransition`; as an intentional KI-15
  repair, it regenerates stale/missing snapshot outputs under the ownership
  lock before rejecting.
- `CrawlHandle`: clonable control/query handle. Controls:
  `pause()`, `pause_with_reason(reason)` (publicly accepts `User` or
  `AppClose`; `StorageError` is internal-only and rejected), `cancel()`,
  `exclude_subdomain(host)`, `begin_verification()`,
  `complete_verification()`, `skip_verification()`, `snapshot()`, `wait()`.
  Live queries: `config()`, `subdomains()`, `links(LinkQuery)`,
  `matches(MatchQuery)`, `files(Option<&str>)`, `logs(cursor, limit)`.
- `RunReader::open(run_dir)`: read-only access without a supervisor. Exposes
  `snapshot`, `config`, `subdomains`, `links`, `matches`, `files`, `logs`.
  Never writes run data or runs migrations; opening SQLite read-only in WAL
  mode may still transiently create `-wal`/`-shm` sidecar files.
- `RequestGate` / `RequestPermit`: app-wide adjustable concurrency gate shared
  across runs. `new(limit)`, `set_limit(limit)`, `acquire()`. Lowering affects
  new acquisitions as permits release; raising wakes waiters immediately.
- Config/secrets: `CrawlRunSpec` (frozen per-run snapshot, no global
  concurrency and no secrets), `RunConfigSnapshot` (includes
  `registrable_domain`, `scope`, `psl_snapshot_date`, `snapshot_hash`),
  `RunSecrets` (no `Serialize`; `Debug` redacts).
- Events: `RunEvent::{RunStateChanged, RunProgress, RunLog, RunDataChanged,
  RunFinished, VerificationRequired, VerificationResolved}` with strictly
  increasing per-run `seq` assigned by the crawler, including after
  resume/recovery. Progress/data hints are coalesced at most about four times
  per second. All event sends are bounded best-effort; lifecycle/finish/
  verification events use a bounded wait then fallback send, and every event
  is persisted in `run_events` so subscribers can reconstruct state through
  store/queries when a channel is saturated or an event is dropped.
- DTOs: `RunSnapshot`, `RunProgress`, `PendingVerification`,
  `SubdomainList`/`SubdomainRecord`, `LinkQuery`/`LinkPage`/`LinkRow`,
  `ExclusionReason`, `LinkClassification`, `LinkKind`,
  `MatchQuery`/`MatchPage`/`MatchRow`, `ScanCoverage`,
  `FileListing`/`FileEntry`/`FileKind`, `LogPage`/`LogEntry`,
  `PauseReason`, `RunState`, `UrlState`, `VerificationReason`,
  `VerificationOutcome`, `JsMode`, `Pattern`, `PatternKind`, `PatternSet`,
  `CrawlError`.

`CrawlError` variants: `InvalidConfig{field,message}`,
`Storage{path,message}`, `NotFound{message}`,
`InvalidStateTransition{state,action}`, `BrowserUnavailable{message}`,
`Verification{message}`.

## Run Layout, Manifest, and SQLite Schema

```text
<run-dir>/
  run.json              manifest schema_version = 1, export_generation, config_snapshot,
                        browser_version, counts, outputs hashes/sizes, committed files
                        (raw/mirror/asset) with host and excluded flag; never secrets
  run.db                crawler-owned SQLite database (WAL)
  .crawler.lock         per-run ownership lock (OS advisory lock)
  links/internal.csv    source_url,target_url,anchor_text,kind,source_host,target_host,source_depth
  links/external.csv    same header
  links/excluded.csv    same header + exclusion_reason
  flags/matches.jsonl   pattern_set,pattern,kind,url,host,match,context
  logs/run.log          human-readable redacted log
  saved/                raw HTTP page bodies keyed by artifact id (only when enabled)
  mirror/               URL-path pages/assets (only when enabled)
```

- CSVs are UTF-8 with BOM, CRLF, RFC 4180 quoting, and formula-prefix
  neutralization for text cells while SQLite keeps raw values.
- Exports write temp files, sync, rename CSVs/JSONL/log first, then `run.json`;
  each export increments `export_generation`. On-disk CSVs are a consistent
  snapshot; live queries read committed SQLite rows.
- `run.db` uses `journal_mode=WAL`, `synchronous=NORMAL`, `foreign_keys=ON`,
  `busy_timeout=5000`, STRICT tables, and `PRAGMA user_version` migrations.
  Current schema version is **6**; migrations are additive and preserve existing
  rows.

Internal tables and notable columns (schema v6):

- `run` (singleton row): IDs, `root_url`, `registrable_domain`, `scope`,
  `state`, `pause_reason`, `error_summary`, `config_json`, timestamps,
  `export_generation`, `pending_verification_json`, `browser_version`.
- `urls` (keyed by `url_key`, SHA-256 of canonical URL): original/canonical
  URL, `host`, `kind` (`page`/`asset`), `depth`, `state`, lease
  (`lease_token`, `lease_expires_at`), retry (`attempt_count`,
  `next_attempt_at`), HTTP metadata, `error`, `skip_reason`, `excluded_at`,
  `redirect_hops`, `raw_skipped`, `css_depth`, timestamps.
- `attempts`: per-url attempt history with outcome/status/error/retry-after and
  next attempt time.
- `artifacts`: pending/committed/removed lifecycle, `artifact_id`, `url_key`,
  `kind` (`raw`/`mirror`/`asset`), `relative_path`, `temp_path`, `sha256`,
  `size_bytes`, `content_type`, `host`, `excluded`, timestamps.
- `links`: unique `(source_url,target_url)` edges with `anchor_text`, `kind`
  (`link`/`redirect`), source/target host and depth, and policy-derived
  `exclusion_reason` (`source_host_excluded`/`target_host_excluded`/
  `both_hosts_excluded`).
- `excluded_hosts`: exact normalized host exclusion records with timestamp.
- `run_events`: persisted per-run event sequence and JSON payload;
  `run_logs`: persisted redacted log entries keyed by monotonic `seq`.
- `robots_cache`: per-origin rules/allow-all/disallow-all outcome, body,
  crawl-delay ms, fetched timestamp.
- `matches`, `scan_results`: structured match fields + snippet/context and
  per-page scan coverage/encoding/truncation/replacement flags. Matches for an
  excluded host remain stored but are withheld from active queries and exports.
- `mirror_paths`: case-insensitive collision ledger (`path_key` unique,
  `relative_path` unique, `url_key`, `kind` `mirror`/`asset`, `url`, `host`).
- `origin_verification`: per-origin consecutive challenge attempts,
  `browser_only`, `blocked_challenge`.
- `session_state`: singleton secret-free session metadata (`harvested_at`,
  `user_agent`).

## Lifecycle, Recovery, Pause, and Verification Rules

- States: `queued -> running`, `running/awaiting_verification -> paused`
  (`pause_reason` `user`, `storage_error`, `app_close`), `paused -> running` on
  resume, abrupt loss -> `interrupted`, terminal states `completed`,
  `completed_with_errors`, `cancelled`, `failed`. Terminal states reject
  resume; `failed` cannot continue without repair.
- Pause (`pause_with_reason`) stops new claims, closes any run-owned visible
  verification browser while preserving `pending_verification`, lets in-flight
  work finish inside a short grace window (about 1.2 s) then drops workers,
  requeues unleased/orphaned `in_flight` rows, cleans pending artifacts,
  checkpoints/exports a `paused` snapshot, and releases the ownership lock.
- Resume and crash recovery share one path over durable state: reopen
  `run.db`, reset orphaned `in_flight` rows to `queued`, discard stale-lease
  completions, delete `.tmp-*` files and final paths whose artifact rows are
  still `pending`, seed event `seq` above the highest persisted `run_events`
  sequence, verify writability, then restart the supervisor. Nothing resumes
  automatically; the caller must invoke `CrawlRun::resume`.
- Startup on an existing run directory with resumable state never performs
  network requests until resume starts the supervisor.
- Cancel preserves committed results, closes run-owned verification browsers,
  removes pending artifacts, finalizes partial outputs as `cancelled`, and
  rejects resume. `exclude_subdomain` is allowed in any non-terminal state,
  immediate (exact host only; root host rejected), moves its link edges to
  `excluded.csv`, marks committed files excluded without deleting them,
  withholds matches, cancels queued/in-flight work, and exports a fresh
  snapshot.
- Storage write failures stop dispatch and enter `paused` with
  `pause_reason=storage_error`, preserving the failing path/error; resume
  retries after repair. Finalization failure never reports `completed`.
- Challenge/session escalation: 401 (login) or 403/429/503 with challenge
  markers/headers enter `awaiting_verification` when fallback is enabled,
  persisting `PendingVerification{host,origin,attempt,reason}`. With fallback
  disabled, challenged URLs are skipped with reason `blocked_challenge`.
  `begin_verification` opens one visible browser with the site's dedicated
  profile at the pending host's triggering URL (falling back to the origin root
  when no valid trigger URL is stored), only on explicit command.
  `complete_verification` harvests cookies and UA over CDP from the
  still-open browser, closes it, applies domain/path cookies + UA to the HTTP
  session, retries the triggering URL, and resets the origin's consecutive
  attempts on success. Launch/harvest/close failures emit
  `verification_resolved(failed)` and keep the pending record actionable.
  After two failed consecutive HTTP retries the origin continues in
  `browser_only` mode; a challenged browser-only fetch or `skip_verification`
  blocks the origin (`blocked_challenge`).
- Harvested browser sessions have a 15-minute TTL. When expired, the engine
  re-harvests the persistent profile in a headless browser before sending more
  HTTP requests for that origin; if a refresh is unavailable it logs a warning
  and defers the next attempt window; a still-challenged refresh restarts
  verification at attempt 1.

## Security, Redaction, and Profile Rules

- Imported Cookie headers live only in `RunSecrets` in memory (client stores
  them in DPAPI). They are host-only for the normalized start host, marked
  Secure when the start URL is HTTPS (never attached to plain HTTP requests),
  and beat same-name harvested cookies only until verification harvests a fresh
  cookie with that name for that host; harvested cookies win thereafter.
- Imported and harvested values are never serialized, logged, written to
  manifests/CSVs/JSONL/raw/mirror files, or placed in `run.db`. Logs/errors are
  redacted at append and event boundaries: known values replace globally,
  short values are scrubbed only inside cookie/header/secret contexts, and
  `Cookie:`/`Set-Cookie:`/`Authorization:` lines are redacted by marker.
- Browser profiles live outside run directories at the crawler-derived path
  `%LOCALAPPDATA%\MultiCrawler\browser-profiles\<site-key>` (tests may override
  the root through a hidden hook), where `<site-key>` is lowercase hex SHA-256
  of the normalized registrable domain (or exact start host for IP/localhost
  starts). One browser process per profile is enforced by an in-process actor
  plus OS advisory file lock.
  `prepare_profile_preferences` disables password storage and autofill before
  launch while preserving unrelated settings. The gateway never invokes CDP
  `clear_cookies`/cookie-clearing calls. Cookies are exported through CDP
  `Storage`/`Network`, never by reading Chrome's cookie database.
- `RunSecrets`, `BrowserCookie`, and `SessionSnapshot` have redacted `Debug`.
  `run.json` never includes secrets; its config snapshot carries only site
  configuration, pattern set names/patterns, scope/PSL metadata, and hash.

## Non-Obvious Invariants (KTD2/KTD3/KTD5/KTD6/KTD9/KTD10/KTD11)

- **KTD2 single writer and leases:** one writer actor connection per run with
  WAL/NORMAL/FK/busy-timeout; network/browser/file work happens outside DB
  transactions; short `BEGIN IMMEDIATE` claims set lease token/expiry;
  completions commit only if the lease token still matches; artifacts are
  staged temp -> synced -> pending row -> atomic rename -> marked committed in
  the fenced completion (or deleted by recovery/exclusion cleanup). Queries and
  manifests read committed artifacts only.
- **KTD3 concurrency/pacing:** per-run site semaphore, client-supplied
  app-wide `RequestGate` shared across runs, and per-origin `(scheme,host,port)`
  pacing using max of `request_delay_ms` and robots `Crawl-delay` (never
  clamped below 60 s). Permits are released before artifact writes/fsync/
  completion; retries/429/503 are parked durably via `next_attempt_at`;
  browser renders serialize to one slot per run and occupy one global slot;
  fair claim order is BFS depth with host rotation.
- **KTD5 browser profile:** detect Chrome, Edge, then Chromium; dedicated
  persistent profile, headless for automated rendering/TTL harvest, headful
  only for user verification, handler task polled with command/launch/close
  timeouts, no cookie DB reads, graceful fallback to HTTP when no browser is
  installed in `auto`/`never` while `always` fails `BrowserUnavailable`.
- **KTD6 sessions:** shared per-run jar for HTTP + browser harvest, RFC 6265
  path/domain/expiry/Secure/HttpOnly handling, imported host-only precedence
  until harvested same-name replacement, challenge handoff, browser-only
  escalation/blocking, TTL re-harvest, redaction.
- **KTD9 flag safety:** Rust `regex` only with compiled-size/pattern-count/
  page-match/scan-byte caps; literal Aho-Corasick with Unicode-aware
  lowercasing; bounded decoding order (BOM, transport charset, meta prescan,
  `chardetng`, lossy UTF-8); match fields/snippets separate raw values from
  logs; coverage metadata persisted.
- **KTD10 outputs/path safety:** SQLite is sole truth; exports are atomic
  snapshots written outputs-first/manifest-last; raw bodies contain bytes only
  (no headers); mirror path split-before-decode, encodes unsafe chars/trailing
  dots/spaces, prefixes Windows device names, hashes queries, maps directory
  URLs to `index.html`, records case-insensitive collisions in SQLite, keeps
  paths in the 200-char budget, and asserts resolved containment under the run
  root (rejecting traversal, absolute paths, symlinks/reparse points).
- **KTD11 unified recovery:** pause, resume, cancel, crash, and storage
  recovery share the durable file/DB path; event `seq` resumes monotonically;
  old handles after resume do not control the new supervisor; terminal
  exports are regenerated on resume-repair when stale; clean exit pausing is
  caller-driven via `pause_with_reason(AppClose)`.

## Testing

All tests use loopback fixture servers, temporary directories, and temporary
profiles; no test uses the public internet or real user profile/app data.

```powershell
# Format check
cargo fmt --manifest-path crawler/Cargo.toml -- --check

# Lints
cargo clippy --manifest-path crawler/Cargo.toml --all-targets --all-features -- -D warnings

# Default deterministic suite (includes property/security/hardening tests)
cargo test --manifest-path crawler/Cargo.toml

# Opt-in real installed-browser tests (Chrome/Edge/Chromium + loopback fixture)
cargo test --manifest-path crawler/Cargo.toml -- --ignored
```

- Property coverage: `tests/property_url_path.rs` generates deterministic
  URL/scope/path cases (1,000+ each) for canonicalization idempotence, query
  preservation, scope classification, hostile Windows path containment, and
  case-insensitive collision resolution.
- Security coverage: `tests/security_redaction.rs` covers imported+harvested
  canaries across logs/manifest/CSV/JSONL/`run.db` (main + WAL/SHM when
  present)/raw/mirror/profile/events/debug, deliberate log/error redaction,
  short and same-host/other-host cookie rules, profile preference hardening,
  and source-level no-cookie-clear guard.
- Hardening coverage: `tests/stage5_hardening.rs` combines links, flags, raw,
  mirror, mid-run exclusion (all three exclusion reasons), pause/resume, and
  full CSV/manifest/query/coverage reconciliation, plus a 1,000-page fixture
  run with permit reacquisition checks and a second-run independent exclusion
  check.
- Real-browser ignored tests live in `tests/stage3_render.rs` and
  `tests/stage4_challenge.rs` (render, top-level redirect interception, cookie
  harvest + profile persistence, pause/cancel cleanup); each asserts no
  leftover browser processes for its temporary profile.

## Residual Low Notes

- `manifest_is_stale` validates generated outputs (CSVs/JSONL/log/run.json)
  but not stale hashes inside `manifest.files` for raw/mirror artifacts; those
  files are still checked for existence/hash during normal export/test flows.
- Diagnostic log lines remain human-readable strings; structured per-origin
  verification state is authoritative in SQLite. Browser-only asset claims are
  skipped (`browser_only_asset`); TTL refresh failure defers the next harvest
  window with a warning.
- `run.db` is intentionally private to this crate; clients must query through
  `CrawlHandle`/`RunReader` rather than opening SQLite directly.
- Extremely large runs (hundreds of thousands of pages) may benefit from
  further batching of per-page log/event writes and avoiding per-read SQLite
  connection opens; correctness is unaffected and the 1,000-page fixture is
  bounded and covered by the default suite.
