---
title: MultiCrawler Crawler Engine - Plan
type: feat
date: 2026-12-16
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-plan-bootstrap
execution: code
---

# MultiCrawler Crawler Engine - Plan

## Goal Capsule

- **Objective:** A Tauri-independent Rust crate that turns a frozen site configuration into a resumable crawl, producing contract-accurate link CSVs, flag matches, run manifest and logs, optional saved responses and URL-path mirror files, live subdomain stats and exclusions, and browser-assisted sessions for challenged origins.
- **Means:** A tokio engine over a per-run SQLite writer actor, a reqwest HTTP fetcher with manual redirects, a chromiumoxide browser worker, PSL-based scope, and SQLite-derived atomic exports (KTD1, KTD2, KTD3, KTD4, KTD5, KTD10).
- **Authority:** The Product Contract below owns product behavior; this plan's numbered KTDs own implementation mechanism within that behavior; [the stage contract](../architecture/stage-contracts.md) owns cross-branch interfaces, including the frozen `Crawler Crate API (v1)` surface this crate exports to the client. When this plan and the stage contract disagree on an interface, the stage contract wins until amended on `main`.
- **Execution profile:** Deep plan, shipped as six stage PRs from `crawler` into `main`: PR1 = Stage 0 through PR6 = Stage 5. Units inside a stage can land as separate commits; the stage PR is the review and integration unit. Live stage gates wait on the matching `client` and `frontend` stage PRs; branch work starts against the frozen stage contract.
- **Stop conditions:** Stop and report rather than improvise if a settled product decision in this plan becomes infeasible, if a stage contract field cannot be represented without breaking another branch, or if a real Chrome/Edge test shows chromiumoxide cannot launch a dedicated profile on Windows.
- **Finishes and ships:** The implementer on the `crawler` branch owns code, tests, and branch PRs. The stage gate on `main` is completed jointly with the client and frontend PRs.

## Product Contract

### Summary

MultiCrawler gives one person a local Windows desktop tool for crawling several sites at once, collecting internal and external links and flag matches, and keeping every run isolated in its own output directory. This plan covers the engine behind that tool: scoping, fetching, browser rendering and sessions, flag scanning, durable state, exclusions, and every output file the other branches read or display.

### Problem Frame

Site-specific scripts such as `loaded_client.py` combine browser cookie harvesting, large-header HTTP sessions, and crawl logic for one site. Reusing that approach across many sites means rebuilding session handling, scope control, output layout, and progress visibility for every target. The engine needs one generic contract for all of those concerns so the desktop branches can configure runs, stream progress, and query results without embedding crawl logic in the UI or the Tauri shell.

### Key Decisions

- KD1. Scope every run to the start URL's registrable domain, including all subdomains, with live per-subdomain counts and exclusion of non-root subdomains (session-settled: user-directed — chosen over a bounded same-host default: the user wanted every hostname under the registrable domain with per-subdomain removal). Governs R1, R3, R4.
- KD2. Use HTTP-first crawling with per-site persistent browser profiles, optional Cookie header import, and a user-driven visible browser fallback when a site challenges or requires login (session-settled: user-approved — chosen over HTTP-only, headless-only, or manual-cookies-only: protected sites need a user-completable browser path while ordinary pages stay fast). Governs R9, R10, R11.
- KD3. Cap concurrency per site and app-wide across active runs, add an optional request delay, and launch sites as independent concurrent runs (session-settled: user-approved — chosen over literal worker threads, no global cap, or a sequential queue: async limits fit the crawler and keep outputs isolated). Governs R12, R13.
- KD4. Auto-detect JavaScript app shells and render them in a browser, with per-site `never` and `always` overrides (session-settled: user-approved — chosen over HTTP-only or always-render: JavaScript-heavy sites need rendering without slowing ordinary pages). Governs R7.
- KD5. Search pages with reusable named sets of literal and regex patterns (session-settled: user-approved — chosen over literal-only or regex-only: flag hunting needs both). Governs R15.
- KD6. Keep raw response saving and URL-path site mirroring as independent toggles with no link rewriting (session-settled: user-approved — chosen over one mirror toggle or rewriting links: faithful captures are preferred over offline browsing). Governs R16.
- KD7. Leave robots.txt off by default and expose it as a per-site toggle (session-settled: user-directed — chosen over honoring robots by default: the user wants explicit control per site). Governs R6.
- KD8. Record external links and redirects only, never fetch them (session-settled: user-approved — chosen over status-checking or crawling externals: runs stay inside the chosen domain). Governs R8.
- KD9. Target Windows 10/11 with SQLite-backed resumable runs and an installer (session-settled: user-approved — chosen over JSON-only state without resume, cross-platform first, or 100k+ tuning: reliable pause/resume and simple Windows delivery come first). Governs R14, R19.

### Requirements

R18 and R19 are delivered jointly across the three branch plans: this crate owns the engine-facing API, event, query, and manifest portions they consume, while the client and frontend plans own the Tauri shell, desktop UI, and NSIS installer. Their combined result is verified at the joint stage gates.

**Crawl scope and discovery**

- R1. Recursively crawl http/https pages under the start URL's registrable domain, covering every subdomain resolved through the Public Suffix List (including private suffixes), with IP addresses and `localhost` using exact-host scope.
- R2. Normalize and de-duplicate URLs by lowercasing and punycoding hosts, removing default ports and fragments, normalizing dot segments and percent-encoding, treating an empty path as `/`, and preserving query strings; scheme and trailing slash remain distinct.
- R3. Track every active subdomain with discovered and crawled URL counts, and let the user exclude any non-root subdomain from a run.
- R4. Excluding a subdomain immediately stops all further work for that exact host, moves its link edges into the excluded output, withholds its matches from active findings, keeps committed evidence, and marks committed files excluded in the manifest.
- R5. Enforce configured maximum depth, maximum pages, and URL include/exclude patterns, plus fixed request retry, timeout, and response body size caps.
- R6. robots.txt mode is off by default and makes no robots request; when on, honor RFC 9309 rules and Crawl-delay for pages, assets, redirect targets, and browser-rendered requests.
- R7. In auto mode, detect empty JavaScript app shells and render them in a browser once; never mode uses HTTP only and always mode renders every HTML page, while rendering blocks out-of-scope, excluded, and robots-blocked requests.
- R8. Record external links and out-of-scope redirects without fetching them.

**Sessions and protection**

- R9. Start from HTTP requests using a per-site client, an optional persistent browser profile, and an optional imported Cookie header, keeping cookies isolated per site.
- R10. When a site challenges HTTP or requires login and browser fallback is enabled, pause only that run in `awaiting_verification` for a user-driven visible-browser verification; after two challenged HTTP retries the origin continues in browser-only mode, and only if browser fetching is also challenged or the user skips is the origin blocked while other work continues; with browser fallback disabled, challenged URLs are skipped as blocked and the run finishes with errors.
- R11. Store imported Cookie headers only in Windows-protected secret storage, scope them host-only to the start host, and never write secrets to logs or outputs.

**Concurrency and run control**

- R12. Enforce a per-site in-flight request limit, an app-wide cap across all active runs, and an optional per-request delay; serialize browser renders to one per run and count them against the app-wide cap.
- R13. Run multiple sites concurrently as independent runs with unique run IDs and output directories, allowing only one non-terminal run per registrable domain.
- R14. Pause, resume, and cancel runs with durable SQLite state; clean exit pauses runs, crashes recover as interrupted, and nothing resumes automatically.

**Flag search and outputs**

- R15. Search each scanned page with named literal and regex pattern sets, reporting pattern, URL, matched text, context, scan coverage, and truncation in results.
- R16. Keep raw response saving and URL-path site mirroring as independent toggles; mirroring stores pages and assets without rewriting links, and raw saving stores response bodies without headers.
- R17. Finalize `links/internal.csv`, `links/external.csv`, `links/excluded.csv`, `flags/matches.jsonl`, `run.json`, and `logs/run.log` atomically from committed state at terminal transitions.
- R18. Provide a desktop UI for site and pattern-set configuration, batch launch, live progress, run details with subdomain exclusion, findings, links, files, logs, run history, and open-folder actions.
- R19. Ship as a local single-user Windows 10/11 desktop app built with Tauri 2, a Rust crawler crate, a Next.js + Once UI static frontend, and an NSIS installer.
- R20. Snapshot all crawl, scan, and output settings at run start so later site edits affect only future runs.

### Success Criteria

- A local fixture domain with multiple subdomains completes a Stage 2 run with accurate internal, external, and excluded link CSVs; excluding a host mid-run updates active counts immediately and moves its edges to the excluded output.
- A fixture challenge clears through the user-driven browser handshake and the retried page is fetched with harvested cookies, while no cookie value appears in logs or manifests.
- A Stage 3 fixture yields the expected literal and regex matches with coverage counts, a real Chromium smoke test renders an SPA shell, and saved and mirrored outputs respect path-safety rules.
- A multi-site fixture batch never exceeds per-site or app-wide caps in the server request log, gives each run a unique directory, and passes pause, resume, cancel, and crash-recovery scenarios.
- The installed Windows build launches without console errors and completes the Stage 1-4 smoke path through the UI.

### Scope Boundaries

#### Deferred to Follow-Up Work

- Scanning downloaded assets for flags, scheduled or recurring crawls, proxy and custom-header settings, sitemap auto-discovery, configuration import/export, auto-update, run-history deletion or auto-purge, and batch-level pause/resume shortcuts.
- macOS and Linux builds and tuning for runs above roughly 100,000 pages per site.

#### Outside This Product's Identity

- CAPTCHA-solving services, automated challenge interaction, or stealth fingerprint spoofing beyond browser-like parity and the visible user-driven fallback.
- A password manager or credential vault, offline link rewriting, crawling or fetching hosts outside the registrable domain, and a cloud or multi-user service.

## Planning Contract

### Key Technical Decisions

#### Scope, storage, and scheduling

- KTD1. **Canonical URL identity uses the WHATWG `url` parser with narrow RFC 3986 normalization, and scope uses the full pinned `psl` list (ICANN plus private suffixes).** The engine stores both `original_url` and `canonical_url`, keys frontier rows by SHA-256 of the canonical URL, preserves query order, duplicates, reserved escapes, trailing slash, and trailing-dot host distinctions, removes fragments and default ports, and punycodes IDNs. Scope is the registrable domain plus subdomains; IP literals, `localhost`, and single-label hosts are host-exact. Internal/external classification uses the registrable domain and ignores ports; robots, pacing, and cookie matching use their finer origin or host keys. Exclusion targets the exact host named in the subdomain row and its queued/in-flight URLs, leaving deeper hosts as separately excludable rows (R1, R2, R3, R4; KD1). *Rejected:* naive last-two-label scope and subtree exclusion; subtree exclusion contradicts the per-row Exclude control shown to the user.
- KTD2. **Each run owns one `run.db` in its run directory, accessed through a single writer actor and short-lived read connections, using `rusqlite 0.44` with bundled SQLite.** Every writer connection sets `journal_mode=WAL`, `synchronous=NORMAL`, `foreign_keys=ON`, `busy_timeout=5000`; tables are STRICT and migrated with `PRAGMA user_version`. URL rows move through a lease protocol: short `BEGIN IMMEDIATE` claim writes `lease_token` and `lease_expires_at`; network, browser, and file work happen outside any transaction; a fenced completion transaction commits only when the lease token still matches. Artifact publishing is lease-fenced in two stages so fenced or excluded workers cannot leak files: the worker streams to a temp file, syncs it, commits a `pending` artifact row with the final relative path and hash in a short lease-checked transaction, atomically renames temp to final, then marks the artifact `committed` in the fenced completion transaction alongside the URL result. A pending artifact whose completion is fenced, excluded, or interrupted is deleted from disk by recovery/exclusion cleanup; file queries and manifests read committed artifacts only. `next_attempt_at`, cooldowns, and retry counts live in SQLite, so pause, resume, and crash recovery share one mechanism (R13, R14, R17, R20; KD9). *Rejected:* an in-memory queue with snapshots, and `sqlx` behind a pool; neither gives the single-writer clarity and crash fencing wanted for per-run databases, and `rusqlite` avoids the current version skew in async wrapper crates.
- KTD3. **The scheduler uses three independent gates: a per-run site semaphore, a client-supplied app-wide adjustable request gate shared across every active run, and per-origin pacing stored as `next_allowed_at`.** A dispatcher acquires pacing permission and both permits before the short lease-claim transaction, holds them across the claim and network or browser work, and releases them before artifact writes, fsyncs, the fenced completion transaction, retry parking, and verification waits; the claim transaction is the one short DB write allowed while permits are held. Pacing uses `(scheme, host, port)` and the larger of `request_delay_ms` (whose setting is capped at 60,000 ms) and the origin's full declared robots `Crawl-delay`; a large Crawl-delay is honored in full and logged, and the user can exclude a host that stalls a run. Automated browser renders use one serialized render slot per run that occupies one global slot, and CDP request interception releases allowed browser subrequests through the same per-origin pacing clock. Retries and 429/503 cooldowns are parked via `next_attempt_at`, not slept in workers. Claim order is BFS by depth with host rotation so one subdomain cannot starve others (R5, R6, R12; KD3). *Rejected:* OS worker threads, sleeping inside permit holders, and clamping `Crawl-delay`; these distort the concurrency or violate the declared robots delay.

#### HTTP, browser, and sessions

- KTD4. **HTTP fetching uses `reqwest 0.13.5` with explicit features, manual redirect handling, and `reqwest_cookie_store 0.10.0` / `cookie_store 0.22.1`.** Features are `rustls`, `http2`, `charset`, `cookies`, `gzip`, `brotli`, `zstd`, `deflate`, and `stream` with default features off, so the system proxy is not used silently. Redirect following is disabled; each hop is canonicalized, scope-checked, exclusion-checked, robots-checked, paced, and loop-limited to 10 hops. External redirect targets become external link rows with `kind=redirect` and are never fetched. Timeouts cover connect (10 s), response headers (30 s), body idle, and total request; bodies stream to temp files under a 10 MiB cap. Retries apply up to three attempts to network errors, 408, 429, 5xx, and truncated bodies, honoring `Retry-After` up to 60 seconds with jittered backoff; challenge signals route to KTD6 instead. The client raises `http1_max_headers` and tests CSP/`Set-Cookie` headers over 8 KiB; deflate, Brotli, gzip, and zstd bodies are decoded before parsing, scanning, and saving (R2, R5, R8, R9; KD8). *Rejected:* auto-follow redirects and default reqwest features; auto-follow can leave scope before checks, and compression headers are opt-in in 0.13.
- KTD5. **Chromium automation uses `chromiumoxide 0.9.1` against an installed Chromium browser, preferring Chrome, then Edge, then Chromium, with a dedicated profile directory outside the run directory.** Each registrable domain gets one profile under `%LOCALAPPDATA%\MultiCrawler\browser-profiles\<site-key>\`, where `<site-key>` is the lowercase hex SHA-256 of the normalized registrable domain (or of the exact start host for IP-address and `localhost` starts), so the client's `get_session_status` checks the same path. One browser process per profile is enforced by a profile actor and lock, with the handler future polled for the browser's lifetime, command timeouts, and no calls to `clear_cookies` (open upstream hang). New headless mode serves automated rendering and session harvests; `with_head()` runs only for user verification. Cookies come from CDP `Storage`/`Network` calls, never from Chrome's cookie database, and the browser version is recorded in `run.json`. If no browser is installed, `auto` and `never` modes keep HTTP crawling working with an actionable warning, while starting a run with `js_mode=always` fails with `CrawlError::BrowserUnavailable` (R7, R9, R10; KD2, KD4). *Rejected:* `playwright-rs` (build-time Node driver download and pre-1.0 churn), `headless_chrome` (blocking API), and WebDriver clients (driver version management).
- KTD6. **HTTP and browser sessions share one per-run cookie view with explicit freshness rules, and challenged origins escalate through a user-driven handoff.** The run's reqwest client uses a cookie jar populated from CDP cookie exports (name, value, host-only/domain, path, expiry, Secure, HttpOnly) and from a host-only imported Cookie header held only in memory, marked Secure when the start URL is HTTPS and never attached to plain-HTTP requests; matching follows RFC 6265, with longer paths first. Imported cookies seed the start-host session and take precedence on name collision only until verification harvests a fresh cookie with the same name; the harvested value then wins for the rest of the run, and imported cookies never enter the browser profile, manifest, logs, or DB. Session cookies harvested from the browser receive a bounded 15-minute snapshot TTL; when that TTL lapses, the crawler re-harvests cookies from the persistent profile in a headless browser before sending more HTTP requests for that origin, and the jar is invalidated on challenge and refreshed before renders where practical. The HTTP session replays the profile's user agent and low-entropy Client Hints. Challenge detection combines status (401, or 403/429/503 with markers), mitigation headers, and page title/body signals, logs the triggering URL and evidence, and stops only the affected run in `awaiting_verification` with a persisted pending-verification record (host, origin, attempt, reason). When the site has `browser_fallback_enabled` off, detected challenges do not enter verification: the affected URLs are skipped with reason `blocked_challenge` and the run ends `completed_with_errors` after other work drains. If browser launch, cookie harvest, or browser close fails during verification, the engine emits a `failed` resolution, keeps the run in `awaiting_verification` with the same attempt count, and leaves the pending record actionable. Pausing, cancelling, or cleanly closing the app closes any open verification browser and releases the profile lock; pause keeps the persisted pending record, while excluding a host closes its browser and clears its pending record. `begin_verification` opens the headful profile; `complete_verification` harvests cookies and UA over CDP from the still-open browser, then closes it, updates the jar, and retries the URL. Each origin's `attempt` counts consecutive challenged retries and resets to 1 after a retry succeeds; a TTL re-harvest that is still challenged starts verification again at attempt 1. After a second failed consecutive HTTP retry, the origin moves to `browser_only` for the run and remaining pages for that origin are fetched through the headless persistent browser; if browser fetching is also challenged, the origin is blocked and its queued URLs skipped. **Conflict note:** reqwest's TLS/HTTP2 fingerprint differs from Chrome's, so clearance cookies such as `cf_clearance` can be rejected even with matching cookies and UA; `browser_only` is the fallback for that real failure mode, not a promise that HTTP replay always works (R9, R10, R11; KD2). *Rejected:* reading Chrome's cookie SQLite file, flattening cookies to the registrable domain, and automatic challenge clicking; all violate security or product boundaries.

#### Extraction and outputs

- KTD7. **JavaScript modes are `auto`, `never`, and `always`; auto mode always performs one HTTP GET and renders only when a multi-signal shell test passes.** The test strips script, style, noscript, template, SVG, and hidden content, then requires very thin visible text, no substantive semantic blocks, and a strong shell signal (known empty mount node, app bundle with thin content, or JS-required text with thin content). Challenges, login walls, non-2xx, non-HTML, and binaries are never render candidates. `always` navigates the browser directly without an HTTP probe. Renders settle with `domcontentloaded`, observable content growth, a 500 ms quiet window, and a hard 8-12 second cap rather than `networkidle`; alerts are dismissed, downloads and popups disabled, and permissions denied. CDP request interception blocks any request outside the registrable domain, on an excluded or pattern-excluded host, or disallowed by robots, plus top-level navigation away from scope, and releases allowed browser subresource requests through the same per-origin pacing clock as HTTP fetches; the render settle deadline pauses or extends while requests are held for pacing. Top-level browser navigations that receive a 3xx with an out-of-scope or excluded Location report that target to the link classifier, which records it as a `kind=redirect` row in `external.csv` or `excluded.csv` with empty anchor text and does not fetch it; out-of-scope hyperlinks in the resulting DOM still classify as external rows. The selected representation is rendered DOM when rendered and HTTP HTML otherwise; it feeds links, flags, and mirroring, while raw saving keeps the original HTTP response when present. Pages fetched without an HTTP response (`always` mode or `browser_only` origins) are skipped for raw saving and counted as raw-skipped in `run.json`. Render failure in `auto` keeps the HTTP result with a warning; in `always` it marks the URL failed with a warning and never falls back to HTTP. Two browser crashes disable automated rendering for the rest of the run, and in `always` mode remaining unfetched pages then fail with browser-unavailable warnings rather than switching to HTTP (R6, R7, R8; KD4). *Rejected:* `networkidle`, probing before `always`, rendering every HTML page by default, and letting the browser fetch third-party resources.
- KTD8. **robots.txt is fetched and evaluated per origin only when `respect_robots_txt` is on, using an RFC 9309 parser and product token `MultiCrawler`.** U4 evaluated maintained Rust RFC 9309 parser crates against the U4 parser table and selected **`robotxt =0.7.0`** (`default-features = false`, feature `parser`) because `texting_robots 0.2.2` failed percent-normalization cases. The parser selects named groups for the token, merges matching groups and ignores `*` when a named group matched, supports `*` and `$` with longest-match precedence and Allow ties, matches path plus query, handles BOM/CRLF/invalid lines, and reads `Crawl-delay` in full as an origin pacing floor (never silently clamped). Fetches go over HTTP without the browser session, follow up to five redirects, cache rules in `run.db` for the run, treat 2xx as authoritative, 4xx except 429 as unavailable (allow), and 429, 5xx, or network failure as unreachable (disallow the origin after retries). When the toggle is off, no robots request is made and no robots rules apply (R6; KD7). HTML link/asset extraction uses **`scraper =0.29.0`** (`default-features = false`, feature `errors`). *Rejected:* treating 5xx as allow-all, fetching robots through the browser profile, and `texting_robots 0.2.2`.
- KTD9. **Flag scanning uses only Rust's linear-time `regex` crate, `aho-corasick` for literal sets, and bounded decoded buffers.** Patterns compile and validate when a set is saved and again at run start; look-around, backreferences, and patterns over 2 KiB are rejected with the compiler's field error. Literal matching is case-insensitive by default using Unicode-aware lowercase normalization of both literal patterns and decoded text with an offset map back to the original text for snippets and positions; case-sensitive literals compare code points directly. Defaults cap sets at 250 literal and 100 regex patterns, 500 matches per page, 50 per pattern per page, and 5 MiB of decoded text per page; matches beyond a cap are counted as truncated. Decoding follows BOM, transport charset, HTML meta prescan, `chardetng`, and UTF-8 lossy fallback via `encoding_rs`. Only the selected final page representation is scanned, once per page, with coverage recorded for partial, non-text, and failed scans. Snippets keep 60 characters around the match with collapsed whitespace and a 300-character total cap; raw matched values stay in SQLite and the matches file, never in app logs (R15, R17; KD5). *Rejected:* backtracking regex engines, streaming chunk regex, and dual-scanning HTTP and rendered HTML; the first risks CPU denial of service, the second misses cross-chunk matches, and the third duplicates findings.
- KTD10. **SQLite is the sole source of truth; every export is an atomic snapshot, and Windows file paths come from a collision-ledgered mapping.** CSV/JSONL/manifest exporters stream committed rows to `.tmp-<uuid>` files, sync them, atomically rename CSVs and matches first and `run.json` last, and increment `export_generation`. CSVs use UTF-8 BOM, CRLF, RFC 4180 quoting, and formula-prefix neutralization for text cells while SQLite keeps raw values. Raw saving stores crawled page body bytes only under `saved/` keyed by artifact ID, with no request or response headers and without downloading assets; both raw and mirror files publish through KTD2's two-stage pending-artifact protocol and file queries read only committed artifacts. Mirroring stores the selected page representation and in-scope assets under `mirror/<host>[~p<port>]/<safe-path>`: path segments are split before decoding, unsafe characters and trailing dots/spaces are percent-encoded, Windows device names are prefixed, query strings become `~q<hash>`, directory URLs use `index.html`, case collisions take a hash suffix recorded in SQLite, relative paths stay under a short-path budget, and every final path is asserted inside the run root. CSS `url()` and `@import` are parsed with `cssparser` under a recursion cap; external assets are never fetched. Committed files for a host excluded later stay on disk and are flagged excluded in `run.json` (R4, R16, R17; KD6). *Rejected:* appending to CSVs as live state, raw path mapping without a collision ledger, and storing headers with raw bodies.

#### Lifecycle and verification

- KTD11. **Pause, resume, and crash recovery are one recovery path over durable SQLite state.** Pause stops claims, closes any open verification browser while preserving `pending_verification`, lets in-flight work finish inside a short grace window or aborts it, requeues unleased rows, checkpoints, exports snapshots, and marks `paused` with a `pause_reason`. Resume and crash recovery both reopen `run.db`, reset orphaned `in_flight` rows to `queued`, discard stale-lease completions, clean `.tmp-*` files and delete final files whose artifact rows are still `pending`, seed the supervisor's event counter from the highest `seq` already in `run_events` so resumed events stay monotonic, and restart the supervisor. Clean exit pauses active runs with `app_close` and closes verification browsers; cancel closes run-owned browsers; startup recovery only prepares runs, never auto-resumes. Storage failures pause the run with `storage_error`; finalization failure never yields `completed`. Cancellation keeps committed results, finalizes partial snapshots as `cancelled`, and rejects resume (R12, R14, R17; KD9). The run event bridge assigns a per-run monotonic `seq` to every run-scoped event, emits `run_log` as batched `LogEntry` lists, includes `pause_reason` in state events and `progress` in finish events, and serves cursor-paged `list_logs` queries from a persisted log table so the client can expose `list_run_logs`. *Rejected:* freezing tasks in memory, resuming with special-case code per interruption type, and sending unsequenced per-line events; these break recovery or stale-event filtering.
- KTD12. **Verification runs against a local axum fixture server plus a fake browser gateway, with real-browser tests opt-in.** The fixture server binds port 0, virtualizes hosts by `Host` header, and exposes routes for redirects, header storms, compression, slow bodies, retries, robots, links, flags, SPA shells, and challenge pages while recording every request with timestamps. Tests use temp directories on short paths, a deterministic clock for pacing/TTL/robots, and crash hooks around claim, artifact write, commit, and export. Real Chrome/Edge tests are ignored by the default suite and run at Stage 3-5 gates with a dedicated temp profile and `--host-resolver-rules` mapping fixture hosts to loopback (R5, R6, R7, R10, R12, R14). *Rejected:* live-internet tests and sleeps for timing assertions; both are slow and non-deterministic.

### High-Level Technical Design

```mermaid
flowchart TB
  Spec[CrawlRunSpec + global RequestGate] --> Supervisor[CrawlRun supervisor]
  Cmd[Client commands: pause, resume, exclude, verify, skip] --> Supervisor
  Supervisor --> Dispatcher[Frontier + pacing + caps]
  Dispatcher --> Store[(run.db writer actor)]
  Dispatcher --> Http[reqwest HTTP session + cookie jar]
  Dispatcher --> Render[chromiumoxide render worker]
  Http --> Pipeline[Redirect, scope, robots, decode, extract]
  Render --> Pipeline
  Pipeline --> Flags[Link, asset, flag, shell pipeline]
  Flags --> Store
  Store --> Exports[Atomic CSV, JSONL, run.json exporters]
  Supervisor --> Stream[Coalesced RunEvent stream]
```

```mermaid
stateDiagram-v2
  [*] --> queued
  queued --> in_flight: claim with lease
  in_flight --> done: fenced commit
  in_flight --> queued: retryable error, pause, or crash recovery
  in_flight --> failed: retries exhausted
  in_flight --> excluded: host excluded before commit
  queued --> skipped: robots, pattern, cap, or blocked origin
  queued --> excluded: host excluded
  done --> [*]
  skipped --> [*]
  failed --> [*]
  excluded --> [*]
```

```mermaid
sequenceDiagram
  participant App as Client RunManager
  participant Run as CrawlRun
  participant Http as HTTP session
  participant Br as Browser worker
  participant User as User

  Http->>Run: Challenge signals and triggering URL
  Run->>App: awaiting_verification + verification_required
  App->>Run: begin_verification
  Run->>Br: Launch visible browser with site profile
  User->>Br: Completes challenge or login
  App->>Run: complete_verification
  Run->>Br: Harvest cookies + UA, close browser
  Br-->>Run: Domain/path-matched cookie jar + UA
  Run->>Http: Retry triggering URL
  alt Retry succeeds
    Http-->>Run: Page result
    Run->>App: verification_resolved(resumed)
  else Still challenged after second attempt
    Run->>Br: Fetch origin pages in persistent headless profile
    Run->>App: verification_resolved(browser_only or blocked)
  end
```

### Risks & Dependencies

| Risk | Effect | Mitigation / decision |
|---|---|---|
| Clearance cookies rejected by reqwest because TLS/HTTP2 fingerprint differs from Chrome | Protected site re-challenges after successful visible verification | KTD6 `browser_only` origin mode after the second completed attempt; log the outcome; do not promise HTTP replay. |
| Chrome/Edge version changes break CDP cookie extraction or profile launch | Browser render and session handoff fail on some machines | Pin `chromiumoxide 0.9.1`, launch with dedicated `user_data_dir`, read cookies through CDP, run real-browser smoke tests at Stage 3-5, and keep HTTP-only crawling functional when no browser is present. |
| `chromiumoxide` handler stops being polled or a command hangs | One run stalls or loses its browser worker | Supervise the handler task, wrap operations in timeouts, treat handler exit as a browser crash, disable rendering after two crashes. |
| SQLite writer contention or WAL growth | Slow commits, UI queries block, or `-wal` file grows | One writer actor per run, short transactions, `busy_timeout`, short read transactions, checkpoint on pause/finish; UI queries are paginated. |
| Windows reserved names, case collisions, or long URLs in mirror paths | Files overwrite each other or fail to write | KTD10 mapping and SQLite collision ledger plus property tests over hostile segments. |
| Flag regexes or huge pages consume CPU or memory | Run slows or exhausts memory | Rust `regex` only, compiled-size and pattern-count caps, 5 MiB scan cap, match caps, bounded buffers. |
| Research versions are fresh (Once UI, rusqlite 0.44, chromiumoxide) | API churn during implementation | Pin exact versions in Cargo.toml; Stage 0-1 compile and test every dependency; record any necessary pin change in the PR. |

### Sources

- Stage contract: [docs/architecture/stage-contracts.md](../architecture/stage-contracts.md).
- Prior art read during intake: `loaded_client.py` (persistent Chrome cookie harvest with 15-minute cache, browser-like headers on aiohttp). Not a tracked repo file.
- WHATWG URL Standard, RFC 3986, RFC 9110 (Retry-After), and Rust `url` crate; PSL format and algorithm; Rust `psl` 2.1.280.
- SQLite WAL, transactions, STRICT tables, `busy_timeout`; `rusqlite 0.44.0` bundled SQLite.
- `reqwest 0.13.5` feature and redirect documentation; `reqwest_cookie_store 0.10.0` / `cookie_store 0.22.1`; RFC 6265.
- Chrome for Developers, remote-debugging switch changes in Chrome 136; CDP Storage and Network domains; Playwright navigation guidance on `networkidle`; `chromiumoxide 0.9.1`.
- RFC 9309 (Robots Exclusion Protocol); Rust `regex` and `aho-corasick` documentation; WHATWG Encoding Standard; `encoding_rs` / `chardetng`.
- Microsoft Learn, Windows file naming and path length rules; Rust `std::fs::rename`; RFC 4180; OWASP CSV Injection.
- Full research dossiers used for this plan: `framework-docs.md`, `best-practices.md`, and `spec-flow.md` (planning scratch, not shipped).

## Implementation Units

Unit index:

| Unit | Title | Key files | Depends on |
|---|---|---|---|
| U1 | Crate skeleton, config snapshot, PSL scope, contract types, API skeleton | `crawler/Cargo.toml`, `crawler/src/config.rs`, `crawler/src/events.rs`, `crawler/src/gate.rs`, `crawler/src/api.rs`, `crawler/src/url_scope.rs` | - |
| U2 | Per-run SQLite store and atomic export skeleton | `crawler/src/store/`, `crawler/src/outputs/` | U1 |
| U3 | HTTP single-page run with redirects, retries, headers | `crawler/src/http.rs`, `crawler/src/run.rs` | U1, U2 |
| U4 | URL scope, PSL, and RFC 9309 robots | `crawler/src/url_scope.rs`, `crawler/src/robots.rs` | U1 |
| U5 | Recursive frontier, link extraction, CSV queries | `crawler/src/frontier.rs`, `crawler/src/extract/links.rs` | U2, U3, U4 |
| U6 | Subdomain accounting and mid-run exclusion | `crawler/src/frontier.rs`, `crawler/src/store/queries.rs` | U5 |
| U7 | Flag pattern scanning and match export | `crawler/src/flags.rs` | U5 |
| U8 | Raw saving, URL-path mirroring, asset extraction | `crawler/src/paths.rs`, `crawler/src/outputs/mirror.rs` | U5 |
| U9 | JS shell detection and browser rendering | `crawler/src/browser/`, `crawler/src/extract/shell.rs` | U3, U7, U8 |
| U10 | Session bridge, challenge handoff, browser-only fallback | `crawler/src/cookies.rs`, `crawler/src/browser/session.rs` | U3, U9 |
| U11 | Concurrency gates, run controls, crash and storage recovery | `crawler/src/frontier.rs`, `crawler/src/run.rs` | U5, U6, U10 |
| U12 | Hardening, property/security suites, engine docs | `crawler/tests/`, `crawler/README.md` | U7, U8, U11 |

**PR1 — Stage 0: Foundation**

Waits on: none for branch work; the Stage 0 gate runs after the `client` and `frontend` Stage 0 PRs merge.

### U1. Crate skeleton, config snapshot, contract types, and Crawler Crate API skeleton

- **Goal:** Create the `multicrawler-crawler` crate with pinned dependencies, validated run configuration types, lifecycle/event enums, the working `RequestGate`, and the public API surface from the stage contract's `Crawler Crate API (v1)` that the client compiles against.
- **Requirements:** R1, R2, R12, R13, R19, R20; supports the stage contract configuration table and `Crawler Crate API (v1)`.
- **Dependencies:** None.
- **Files:** `crawler/Cargo.toml`, `crawler/src/lib.rs`, `crawler/src/config.rs`, `crawler/src/events.rs`, `crawler/src/error.rs`, `crawler/src/gate.rs`, `crawler/src/api.rs`, `crawler/src/url_scope.rs`, `crawler/tests/config_contract.rs`, `crawler/tests/api_contract.rs`.
- **Approach:** Pin the versions named in KTD2, KTD4, and KTD5 plus stable support crates for URL, PSL, regex, CSV, serialization, UUID, hashing, clocks, and tracing. Own the pinned `psl` dependency, the `psl_snapshot_date` constant, URL parsing, registrable-domain resolution, host-exact IP/`localhost` scope, and basic `registrable_domain`/`scope` classification here so Stage 1 manifests can carry those fields; U4 extends canonicalization and adds robots. Define `CrawlRunSpec`, `RunSecrets` (redacted `Debug`, no `Serialize`), `RunState`, `PauseReason`, `UrlState`, outcome enums, `RunEvent` variants, `RunSnapshot`, `RunConfigSnapshot` (including `registrable_domain`, `scope`, `psl_snapshot_date`, `snapshot_hash`), `LogEntry`, `SubdomainRecord`/`SubdomainList`, link/match/file query and page types, `CrawlError`, and the `CrawlRun`, `CrawlHandle` (including `config`, `subdomains`, `links`, `matches`, `files`, and `logs` live/control queries), and `RunReader` signatures exactly as frozen in `Crawler Crate API (v1)`. Implement `RequestGate` with `new`, `set_limit`, and async `acquire` fully in this unit so limit changes apply to new acquisitions. Public methods whose behavior arrives in U2, U3, U5, U6, U7, U8, U10, or U11 are wired in those units and return a typed `CrawlError` until then. Provide validation for URL scheme, bare public suffixes, credentials, concurrency/delay/depth/page ranges, pattern-set structure, and JS/robots enums. Do not add a Tauri dependency.
- **Patterns to follow:** Stage contract `Crawler Crate API (v1)` and DTO Reference; no other local code exists yet.
- **Test scenarios:**
  - Default `CrawlRunSpec` serialization matches the stage contract per-run defaults (per-site 4, delay 0, depth 5, pages 10,000, robots off, JS `auto`, saving/mirror off, browser fallback on) and has no app-wide `global_concurrency` field, which the client keeps in its shared gate and settings.
  - `RunSecrets` and a spec with a secret token never emit that value through serialization or debug formatting.
  - PSL scope table: `example.co.uk` and `shop.example.co.uk` share registrable domain `example.co.uk`; `foo.github.io` is its own registrable domain and does not include `bar.github.io`; wildcard/exception rules (`*.ck`, `!www.ck`) resolve correctly; `localhost`, `127.0.0.1`, and a single-label host use exact-host scope; `psl_snapshot_date` is non-empty and `RunConfigSnapshot` includes `registrable_domain`, `scope`, `psl_snapshot_date`, and `snapshot_hash`.
  - Non-http(s) URLs, bare public suffixes, credentials in URLs, per-site concurrency 0 or 33, and delay 60,001 are rejected with field-specific errors.
  - `RunEvent` variants state/progress/log/data/finish/verification fields serialize with the exact names the client binds to, and every run-scoped variant carries `seq`.
  - `RequestGate::new(2)` admits two concurrent acquisitions and blocks the third; `set_limit(1)` takes effect for a new acquisition after a permit releases; raising the limit admits waiting work immediately.
  - Contract signature tests construct `CrawlRun::start`, `CrawlRun::resume`, every `CrawlHandle` control and live query method (`config`, `subdomains`, `links`, `matches`, `files`, `logs`), and `RunReader` methods with the frozen parameter and return types.
- **Verification:** The crate builds and its config/API contract tests pass with no Tauri dependency.

**PR2 — Stage 1: Single-page run**

Waits on: PR1 (merge order); `crawler` PR2 must merge before `client` Stage 1 live wiring; Stage 1 gate waits on the client and frontend Stage 1 PRs.

### U2. Per-run SQLite store and atomic export skeleton

- **Goal:** Open and migrate `run.db`, serialize writes through a writer actor, create the run directory structure inside an existing run directory, and write contract-valid atomic exports for a terminal run.
- **Requirements:** R13, R14, R17, R20; stage contract run layout and CSV header.
- **Dependencies:** U1.
- **Files:** `crawler/src/store/mod.rs`, `crawler/src/store/schema.rs`, `crawler/src/store/queries.rs`, `crawler/src/run_dir.rs`, `crawler/src/outputs/mod.rs`, `crawler/src/outputs/csv.rs`, `crawler/src/outputs/manifest.rs`, `crawler/tests/stage1_store.rs`.
- **Approach:** Implement the KTD2 pragmas, STRICT schema with `user_version`, a writer actor over an mpsc channel, and read connections opened per query. Start with run, URL, attempt, artifact, `run_events`, and `run_logs` tables (`seq`, timestamp, level, redacted message); expose the log append and cursor-paged query API the client will use for `list_run_logs`. Implement claim/complete with lease tokens even before the scheduler uses them. Implement atomic CSV export (BOM, CRLF, formula neutralization, headers only before rows exist), `export_generation`, and `run.json` manifest writing last with file sizes and hashes. The engine treats the run directory as already exclusively created by the client and validates it exists.
- **Patterns to follow:** KTD2 lease/fencing shape; stage contract CSV and manifest rules.
- **Test scenarios:**
  - Opening a new `run.db` applies WAL, foreign keys, busy timeout, STRICT tables, and the current `user_version`; reopening does not re-run a migration.
  - A claimed URL with a stale lease token cannot be completed by the old worker; its late commit is rejected and the row state stays unchanged.
  - Exporting writes `links/internal.csv`, `links/external.csv`, `links/excluded.csv`, `flags/matches.jsonl`, and then `run.json`; `export_generation` advances and manifest hashes match bytes on disk.
  - A failed rename or unwritable run directory surfaces a storage error and never leaves a truncated final CSV.
  - Anchor text beginning with `=`, `+`, `-`, or `@` is neutralized in CSV while the value read back from SQLite stays raw.
  - Opening a database whose parent directory is missing or read-only returns a typed storage error.
  - Appended log entries receive strictly increasing `seq` values and `list_logs` cursor pages return entries oldest-to-newest within a page and fetch older pages with the returned cursor.
- **Verification:** Storage tests pass on Windows with real temporary SQLite files; manifests and CSVs parse back with the declared encoding and dialect.

### U3. HTTP single-page run with redirects, retries, headers, and timeouts

- **Goal:** Run one seed URL end to end through the reqwest fetcher and reach a terminal manifest, including redirect checks, retry/backoff, large headers, compressed bodies, and body caps.
- **Requirements:** R1, R2, R5, R8, R9, R17, R20; Stage 1 gate.
- **Dependencies:** U1, U2.
- **Files:** `crawler/src/http.rs`, `crawler/src/cookies.rs` (initial jar setup), `crawler/src/run.rs`, `crawler/src/outputs/manifest.rs`, `crawler/tests/stage1_single_page.rs`, `crawler/tests/fixture_server/mod.rs`.
- **Approach:** Implement the KTD4 client builder, manual redirect loop, retry classifier with persisted delays, per-attempt timeouts, streamed body cap, and decoded body capture. Populate `RunConfigSnapshot`'s `registrable_domain`, `scope`, `psl_snapshot_date`, and `snapshot_hash` from U1's scope classification into `run.json`. Implement the seed-only supervisor and event stream (`run_state_changed`, `run_progress`, batched `run_log`, `run_finished`) with per-run monotonic `seq`, `pause_reason`, and finish `progress`, persisting the same log entries to `run_logs`. Seed `external.csv` rows for out-of-scope redirects from the root fetch. A 4xx/5xx final response is recorded as a completed fetch with its status where the page is not retried; transport failures after retries fail the URL. Challenge signals return a typed outcome for KTD6 to consume later.
- **Patterns to follow:** KTD2 artifact-before-commit order; KTD4 redirect and retry rules; stage contract run lifecycle.
- **Test scenarios:**
  - `GET /` returns 200 HTML; the run completes, `run.db` has one done page, and the three CSVs, manifest, and log exist; `run.json`'s snapshot contains non-empty `registrable_domain`, `scope`, `psl_snapshot_date`, and `snapshot_hash`.
  - A 302 from `/` to `/landing` inside scope is followed once and the final URL is recorded, with one logical page result.
  - A 302 to an external fixture host records `external.csv` row `kind=redirect` and the external server receives zero requests.
  - A redirect loop of 11 hops fails with a redirect-limit outcome; a 404 is recorded as done with status 404 and no retry; a 500 then 200 succeeds on the second attempt; a persistent 503 exhausts three attempts.
  - A 429 with `Retry-After: 2` schedules the retry through the clock at least two seconds later and never blocks other work.
  - A response with an 80 KiB CSP header and 150 `Set-Cookie` headers is accepted; a 10 MiB + 1 byte response is aborted as too large; gzip, Brotli, zstd, and deflate bodies decode correctly.
  - A connect timeout, slow header, and slow body each produce the intended timeout outcome.
  - Emitted run events carry strictly increasing `seq` within the run; `run_log` events carry `LogEntry` batches whose entries match the persisted `run_logs` rows; `run_finished` carries terminal state, `output_dir`, and final `progress`.
- **Verification:** Stage 1 engine tests pass; a completed seed run produces the contract directory layout and fields needed by the Stage 1 UI gate.

**PR3 — Stage 2: Recursive crawl and subdomain exclusion**

Waits on: PR2 (merge order); `crawler` PR3 must merge before `client` Stage 2 wiring; Stage 2 gate waits on the client and frontend Stage 2 PRs.

### U4. URL canonicalization edge rules and RFC 9309 robots

- **Goal:** Extend U1's URL/PSL layer with the full canonicalization and scope-classification rules, and add a tested robots parser/fetcher that is off by default.
- **Requirements:** R1, R2, R6; KTD1, KTD8; KD7.
- **Dependencies:** U1.
- **Files:** `crawler/src/url_scope.rs`, `crawler/src/robots.rs`, `crawler/src/store/schema.rs`, `crawler/tests/url_scope.rs`, `crawler/tests/robots.rs`.
- **Approach:** Build on U1's `url`/`psl` base and PSL snapshot constant: add the remaining KTD1 canonicalization and classification rules (percent normalization only for unreserved characters, query order preservation, trailing-slash and scheme distinction, original/canonical URL storage, scope classification `internal`/`internal_excluded_host`/`external`, canonical URL key). Before implementing the robots parser, evaluate maintained Rust RFC 9309 parser crates against U4's parser table and record the selected crate and pinned version in KTD8, or the exact failing behavior that requires the in-crate parser. Implement KTD8 parsing (`MultiCrawler` token, group merge, longest match, Allow tie, wildcard/dollar, query-inclusive paths, percent normalization, BOM and invalid lines) using the selected parser or in-crate implementation, plus an async robots loader that uses the HTTP fetcher contract and caches rules per origin in `run.db` (the `robots_cache` table). When robots is off, no loader is constructed and no URL is skipped for robots.
- **Patterns to follow:** KTD1/KTD8; stage contract URL scope rules.
- **Test scenarios:**
  - Canonicalization table: uppercase host, `:80`/`:443` removal, non-default port preservation, empty path to `/`, fragment drop, dot-segment resolution, `%7E` to `~`, `%2F` preserved, `%2B` preserved, query order and duplicates preserved, `/a` distinct from `/a/`, trailing-dot host preserved in URL identity, IDN to punycode, userinfo rejected, canonical-URL idempotence.
  - robots parser table: named group overrides `*`; multiple matching groups merge; longest rule wins; equal Allow/Disallow tie allows; `*` and `$` work; query string is part of the match; invalid lines ignored; BOM/CRLF accepted; `Crawl-delay: 120` from a matching group is preserved as 120 seconds (no 60-second clamp), and the scheduler receives it as the origin pacing floor.
  - Robots fetch outcomes: 200 rules apply; 404/403 allow all; 429/500/503 or timeout disallow that origin after retries; 5-hop redirect applies rules to the initial origin and 6 hops is unavailable; robots redirects never use browser cookies.
  - With robots off, the fixture server receives no `/robots.txt` request even for disallowed paths; with robots on, a disallowed page and asset are never requested and are recorded skipped with reason; rules are cached per origin in `run.db`.
- **Verification:** Canonicalization and robots tests pass from table-driven fixtures; KTD8 names the chosen parser crate/version or documented gap; no live network access is required.

### U5. Recursive frontier, link extraction, CSV exports, and run queries

- **Goal:** Turn the single-page runner into a bounded BFS crawler that extracts navigable links and assets, classifies every link edge, writes the three link CSVs, and answers paginated subdomain/link queries.
- **Requirements:** R1, R2, R3, R5, R8, R17, R18; stage contract link and output rules.
- **Dependencies:** U2, U3, U4.
- **Files:** `crawler/src/frontier.rs`, `crawler/src/extract/links.rs`, `crawler/src/extract/html.rs`, `crawler/src/store/schema.rs`, `crawler/src/store/queries.rs`, `crawler/src/outputs/csv.rs`, `crawler/src/run.rs`, `crawler/tests/stage2_links_exclusion.rs`.
- **Approach:** Parse HTML with an HTML5 parser; resolve `<a href>` and `<area href>` against `<base>` or the response URL; drop non-HTTP(S) schemes and fragments; keep one edge per normalized `(source, target)` with the first non-empty anchor text. Insert discovered internal links with `ON CONFLICT DO NOTHING` and preserve each discovery edge. Apply depth, page count, include/exclude (exclude wins; start URL must match includes), and robots before enqueueing; mark filtered URLs skipped with their reason. Implement manual redirect hops through the same checks and record external hops as `kind=redirect` edges. Export link CSVs from committed rows and serve `list_run_subdomains`/`list_run_links` style queries with cursor pagination and search. Emit coalesced `run_data_changed` notifications. Assets are discovered here and stored in the URL/edge ledger for U8 to fetch.
- **Patterns to follow:** KTD1/KTD2/KTD10; stage contract link rules.
- **Test scenarios:**
  - Fixture root plus three subdomains produces internal edges only for active in-scope hosts, external edges for an outside fixture host, exactly one row per `(source, target)`, and anchor text trimmed with collapsed whitespace.
  - An anchor to `mailto:`, `tel:`, `javascript:`, and `data:` is ignored; a fragment-only link resolves to the same page and is deduped; `<base href>` changes relative resolution.
  - An external redirect from an in-scope page appears in `external.csv` with `kind=redirect` and empty anchor text; the external host receives no request.
  - `max_depth=1` fetches root and its direct pages but no grandchildren; `max_pages=2` skips remaining candidates with a page-cap reason; an include pattern that rejects the seed blocks the run; exclude wins over include; a skipped URL's link edge is preserved in SQLite.
  - A 404 page is recorded as fetched with its status, its links are still extracted, and it is never retried.
  - Paginated link query returns stable cursors across calls and search filters source, target, and anchor text.
- **Verification:** Fixture crawl produces SQLite rows and exported CSVs whose counts and classifications reconcile with the server request log.

### U6. Subdomain accounting and mid-run exclusion

- **Goal:** Keep per-host URL counts exact, make `exclude_subdomain` immediate and race-safe, and finalize post-exclusion snapshots without losing evidence.
- **Requirements:** R3, R4, R17, R18; KTD1, KTD10; KD1.
- **Dependencies:** U5.
- **Files:** `crawler/src/frontier.rs`, `crawler/src/store/schema.rs`, `crawler/src/store/queries.rs`, `crawler/src/outputs/csv.rs`, `crawler/src/outputs/manifest.rs`, `crawler/src/run.rs`, `crawler/tests/stage2_exclusion.rs`.
- **Approach:** Add an `excluded_hosts` table and policy checks in claim selection and completion transactions. `exclude_subdomain` rejects the root host, records the host in one short write transaction, stops claims for it, requests cancellation of its in-flight work, and triggers an atomic export snapshot. Late completions first verify the host is still active inside the write transaction; excluded results are discarded as active data, the URL row is parked `excluded`, and any pending artifact rows for that host are deleted from disk and marked removed so no uncommitted files remain. Queries and exporters compute counts and classifications from active-policy SQL joins rather than in-memory counters. Existing committed raw/mirror artifact rows are marked excluded in `run.json` without deleting files. Add `list_run_subdomains` and `exclude_subdomain` to the engine API.
- **Patterns to follow:** KTD2 lease fencing, KTD10 export snapshots, stage contract subdomain rules.
- **Test scenarios:**
  - Fixture with `www`, `blog`, `shop`, and `shop.blog` hosts reports each host separately with discovered and crawled counts; root is flagged and `exclude_subdomain(root)` is rejected.
  - Excluding `blog` stops new claims for `blog`, leaves `shop.blog` crawling, parks queued `blog` URLs as excluded, and discards a slow in-flight `blog` response that finishes after exclusion.
  - Links from active pages to `blog` leave `internal.csv` and appear in `excluded.csv` with `target_host_excluded`; links and redirects discovered from a previously crawled `blog` page move to `excluded.csv` with `source_host_excluded` or `both_hosts_excluded`.
  - Excluding an already-complete host hides its links from `internal.csv`, withholds its matches from active finding counts, and keeps raw/mirror file entries labeled excluded in `run.json` while files remain on disk.
  - Excluding the same host twice is idempotent; excluding the last active host lets the run finalize normally; a late stale-lease completion cannot resurrect an excluded URL; a pending artifact for an excluded host is removed from disk while committed files stay.
- **Verification:** Exclusion integration tests pass with deterministic timing hooks; exported CSVs and subdomain query counts remain consistent immediately after the command returns.

**PR4 — Stage 3: Discovery outputs**

Waits on: PR3 (merge order); `crawler` PR4 must merge before `client` Stage 3 wiring; Stage 3 gate waits on the client and frontend Stage 3 PRs and a real Chrome/Edge smoke run.

### U7. Flag pattern scanning and match export

- **Goal:** Compile validated pattern sets, scan textual page representations safely, persist matches and coverage, and export `flags/matches.jsonl`.
- **Requirements:** R15, R17, R18; KTD9; KD5.
- **Dependencies:** U5.
- **Files:** `crawler/src/flags.rs`, `crawler/src/outputs/mod.rs`, `crawler/src/outputs/manifest.rs`, `crawler/src/store/schema.rs`, `crawler/src/store/queries.rs`, `crawler/tests/stage3_flags.rs`.
- **Approach:** Validate and compile sets at API entry and run start. Detect text via a media-type allowlist plus NUL/control-byte sniffing; decode bounded bodies in standards order; run Aho-Corasick literals and a `RegexSet`-prefiltered regex pass over the selected final page representation. Store matches with the contract fields plus source/coverage metadata; cap per pattern/page and page, mark partial scans, and record coverage counts in `run.json`. Store pattern set names/counts, never match values, in logs. Implement match queries with filters, search, and pagination, and export `flags/matches.jsonl` atomically with the CSV snapshot.
- **Patterns to follow:** KTD9, stage contract pattern and match field rules.
- **Test scenarios:**
  - Literal pattern matches case-insensitively by default, including non-ASCII (`café` matches `CAFÉ` with snippet offsets mapped back to the original text) and respects `case_sensitive=true`; regex `(?i)flag\{[a-z0-9_]+\}` matches, look-around `(?=x)` and backreference `(a)\1` are rejected with field errors.
  - HTML split across inline tags matches in the rendered visible text representation; JSON and plain-text pages scan; `image/png` and `application/pdf` record skipped non-text coverage, not a match.
  - Pages in UTF-8 with BOM, Windows-1252 via meta charset, and Shift_JIS via transport charset decode and match correctly; invalid bytes become replacement characters and are recorded.
  - Context snippets collapse whitespace, cap at 300 characters, and keep the matched value separately; 60 repeated matches produce the capped count with truncation recorded.
  - A body over the scan cap scans only the prefix and marks partial; a pathological regex input completes within the safety budget.
  - `flags/matches.jsonl` rows use exactly `pattern_set`, `pattern`, `kind`, `url`, `host`, `match`, and `context`; logs and `run.json` contain no matched value; excluded hosts' matches disappear from active query counts.
- **Verification:** Flag tests pass with the fixture server and exported JSONL parses back with expected rows and coverage totals.

### U8. Raw saving, URL-path mirroring, and asset extraction

- **Goal:** Add independent raw page-response saving and URL-path mirroring with Windows-safe deterministic paths, asset extraction, and atomic writes.
- **Requirements:** R4, R16, R17, R18; KTD10; KD6.
- **Dependencies:** U5.
- **Files:** `crawler/src/paths.rs`, `crawler/src/extract/css.rs`, `crawler/src/outputs/raw.rs`, `crawler/src/outputs/mirror.rs`, `crawler/src/outputs/manifest.rs`, `crawler/src/store/schema.rs`, `crawler/src/store/queries.rs`, `crawler/src/run.rs`, `crawler/tests/paths_windows.rs`, `crawler/tests/stage3_outputs.rs`.
- **Approach:** Stream successful crawled page bodies to temp files under `saved/` with an artifact row recording URL, content type, size, and SHA-256; save no headers and do not download assets for raw saving. For mirroring, scan the selected HTML representation for asset references (`img`/`source`/`srcset`, `script`, stylesheet/icon/preload `link`, media, `object`/`embed`, inline style, `meta refresh` as navigation) and parse fetched in-scope CSS with `cssparser` for `url()`/`@import` under a recursion cap. Queue in-scope assets through the same scope, robots, exclusion, pacing, and caps; never fetch external assets. Implement the KTD10 path mapper and `mirror_paths` collision ledger. Raw and mirror artifacts both publish through KTD2's two-stage pending-artifact protocol: write temp, sync, commit a `pending` artifact row under the fenced lease check, atomically rename to the final path, then mark the artifact `committed` in the fenced completion transaction; fenced, excluded, or interrupted pending artifacts are removed from disk and never listed. File-listing queries (`RunReader::files` and `CrawlHandle::files`) accept only a relative path under `saved/` or `mirror/`, reject absolute paths, `..`, and symlink/reparse-point escapes, and assert the resolved directory stays under the run root. Add manifest file hashes; when both toggles are on, write both copies independently.
- **Patterns to follow:** KTD10; Microsoft naming rules for reserved chars, trailing dots/spaces, and device names.
- **Test scenarios:**
  - Raw-only run writes `saved/` body files with matching SHA-256 and no request/response header files or cookie values; mirror-only run creates no `saved/` directory; both on produces both trees and the UI-facing file query reports each explicitly.
  - Path mapping cases: `CON`, `NUL.txt`, `COM1`, `LPT9.html`, trailing dot and trailing space, `< > : " | ? *`, control characters, `%2F` preserved, `%2B` preserved, query `?a=1&b=2` becomes a hashed query suffix, `/about/` maps to `about/index.html`, `/about` maps to `about.html`, unknown extension uses a safe fallback.
  - `/Foo` and `/foo` produce distinct files through the case-insensitive collision ledger; `/foo`, `/foo.html`, and `/foo/` do not overwrite each other; a 300-character segment is shortened with a hash suffix and stays within the relative path budget.
  - Decoded `..` and `.` segments, encoded separators, and a symlink/reparse-point destination are rejected; every committed mirror path stays under the canonical mirror root.
  - Inline and linked CSS `url()`/`@import` assets are mirrored with recursion depth cap; an external CDN image and external CSS import are never requested; an asset blocked by robots or an excluded host is not fetched.
  - Mirrored HTML contains the original live links unchanged; mirror file entries record URL-to-path mapping and IDs; an excluded host's committed files remain on disk and appear labeled excluded in `run.json`.
  - A fenced completion after rename leaves the artifact row `pending`; file queries omit it and recovery/exclusion cleanup deletes the final path. Normal completion marks the row `committed` only after bytes are durable.
  - `files(Some("saved/../../outside"))`, absolute paths, another run's directory, and a reparse-point escape are rejected, while `saved`, `mirror`, and their safe relative subdirectories list committed files only.
- **Verification:** Path property tests and fixture output tests pass; all files are created via atomic temp writes, pending artifacts never appear in listings, and the file query matches committed disk contents.

### U9. JS shell detection and browser rendering

- **Goal:** Detect empty JavaScript app shells in auto mode and render pages through the persistent-profile browser worker while blocking requests that violate scope, exclusion, or robots.
- **Requirements:** R6, R7, R8, R15, R16; KTD5, KTD7; KD4.
- **Dependencies:** U3, U7, U8.
- **Files:** `crawler/src/browser/mod.rs`, `crawler/src/browser/render.rs`, `crawler/src/extract/shell.rs`, `crawler/src/run.rs`, `crawler/src/outputs/raw.rs`, `crawler/src/outputs/mirror.rs`, `crawler/tests/shell_detection.rs`, `crawler/tests/stage3_render.rs`.
- **Approach:** Implement a `BrowserGateway` trait with a `chromiumoxide` implementation for installed-browser detection in preference order Chrome, Edge, then Chromium, profile actor startup, new headless pages, request interception, navigation, and DOM extraction, plus a fake gateway for deterministic tests. Detect `js_mode=always` without an installed browser at run start and return `CrawlError::BrowserUnavailable`; `auto` keeps HTTP crawling with a warning. Implement the KTD7 shell classifier and render-state flow: `never` skips rendering; `auto` fetches over HTTP and promotes once when the classifier fires; `always` navigates directly. Use the KTD7 settle protocol with the render deadline paused or extended while intercepted requests wait on per-origin pacing. Intercept CDP requests against a policy callback: block disallowed requests before they leave the machine, release allowed browser subresources through the KTD3 per-origin pacing clock, and report top-level navigation 3xx Location targets to the scope/exclusion classifier so blocked external or excluded hops become `kind=redirect` rows. Replace the selected page HTML with the rendered DOM, record source/final URL, re-extract links/assets/mirror and run U7's flag scanner on the selected representation, and keep raw HTTP bytes separately; pages with no HTTP response are raw-skipped and counted. Handle render failure/crash per KTD7 (auto keeps HTTP with warning; always marks the URL failed with no HTTP fallback; two crashes disable rendering and remaining always-mode pages fail with browser-unavailable warnings) and emit run log/warning counts.
- **Patterns to follow:** KTD5 handler supervision and timeouts; KTD7 classifier and settle protocol; U7 flag scanner API.
- **Test scenarios:**
  - Classifier table: long server-rendered article is not rendered; sparse static article with a `<noscript>` notice is not rendered; empty `<div id="root">` shell with an app bundle is rendered; `__NEXT_DATA__` on a server-rendered page is not rendered; a login/challenge/soft-404 page is not rendered even when its body is empty.
  - Auto shell crawl makes exactly one HTTP GET plus one browser navigation; `always` makes one browser navigation and zero HTTP GETs; `never` makes one HTTP GET and zero browser launches; starting `always` with no detected browser fails with `BrowserUnavailable`, while `auto` without a browser crawls over HTTP with a warning.
  - Rendered DOM links and flags appear in outputs, mirror saves the rendered HTML, raw saving retains the original HTTP body, `always` pages record a raw-skipped count, and the final browser URL is honored when history navigation changes it.
  - Request interception blocks an external image, an excluded-host script, and a robots-disallowed in-scope stylesheet before the fixture server sees them; an out-of-scope anchor in the DOM still lands in `external.csv`.
  - With per-origin pacing set, fixture server timestamps show browser subresource requests on that origin spaced by the configured delay/Crawl-delay; the render settle deadline extends while pacing waits and the page still completes; a top-level browser 302 to an external or excluded host records a `kind=redirect` row and the target receives no request.
  - A render timeout or browser crash in `auto` keeps the HTTP result with a warning; in `always` it marks the URL failed with no HTTP fallback; two simulated crashes disable further renders and remaining always pages fail with browser-unavailable warnings.
  - Opt-in real-browser test: headless Chrome/Edge launches on a temp profile, renders the fixture SPA, extracts the delayed text, and closes cleanly.
- **Verification:** Deterministic classifier tests and fixture tests pass; the ignored real-browser render test passes at the Stage 3 gate.

**PR5 — Stage 4: Sessions, concurrency, and resume**

Waits on: PR4 (merge order); `crawler` PR5 must merge before `client` Stage 4 wiring; Stage 4 gate waits on the client and frontend Stage 4 PRs and the opt-in real-browser session test.

### U10. Session bridge, challenge handoff, and browser-only fallback

- **Goal:** Wire real browser sessions into the run lifecycle so challenged sites can be verified by the user, resumed with harvested cookies, or moved to browser-only fetching without leaking secrets.
- **Requirements:** R9, R10, R11, R14; KTD5, KTD6, KTD11; KD2.
- **Dependencies:** U3, U9.
- **Files:** `crawler/src/cookies.rs`, `crawler/src/browser/session.rs`, `crawler/src/http.rs`, `crawler/src/run.rs`, `crawler/src/store/schema.rs`, `crawler/tests/stage4_challenge.rs`.
- **Approach:** Implement the cookie store mapping from CDP cookies and imported host-only cookies, per-request RFC 6265 matching, session TTL handling, UA/client-hint replay, and jar refresh from browser harvests. Imported cookies are marked Secure when the start URL is HTTPS and are never attached to plain-HTTP requests; they seed the start-host session and take precedence on name collision only until verification harvests a fresh cookie with the same name, after which the harvested cookie wins for the rest of the run. When the 15-minute harvested-session TTL lapses, re-harvest cookies from the persistent profile in a headless browser before sending further HTTP requests for that origin; if that session is still challenged, verification starts again at attempt 1. Replace placeholder challenge handling with the KTD6 detector and engine states/commands: `begin_verification` launches headful under the per-site profile actor; `complete_verification` harvests cookies and UA via CDP from the still-open browser, then closes it, updates the jar, and retries the triggering URL; `skip_verification` blocks the origin. Persist the `pending_verification` record (`host`, `origin`, `attempt`, `reason`) alongside per-origin consecutive-attempt counts (reset to 1 after a successful retry) and `browser_only` origins in `run.db`, and expose it on every run snapshot so the client's `get_run` can rebuild the verification queue after reload. A browser launch, harvest, or close failure emits `verification_resolved` with outcome `failed`, keeps `awaiting_verification`, and leaves the attempt count unchanged. When `browser_fallback_enabled` is off, challenged URLs are skipped with reason `blocked_challenge` without entering `awaiting_verification`; excluding the pending host clears its pending verification record. Browser-only fetch executes a top-level page fetch through headless browser navigation, captures final DOM/HTML, applies the same interception, pacing, and 3xx redirect classification as U9, and feeds normal extraction. Implement secret redaction in logs/errors/events and ensure imported cookies are never serialized; pause/cancel browser lifecycle is wired in U11.
- **Patterns to follow:** KTD6; stage contract challenge/session rules; KTD5 profile actor.
- **Test scenarios:**
  - A fixture 403 challenge page (status + title + mitigation header) moves one run to `awaiting_verification` with `verification_required` fields including host, origin, attempt 1, and reason; a parallel unaffected run keeps crawling during the wait.
  - `begin_verification` calls the fake gateway with headful mode and the site's profile path, never automatically at detection; `complete_verification` calls harvest before close (recorded by the fake gateway), harvests a fixture clearance cookie, retries the URL, and returns to `running` with a done page when the retry succeeds.
  - A second challenge emits attempt 2; after a second failed consecutive HTTP retry the origin becomes `browser_only` and the triggering page completes through the gateway fetch path; a gateway that is still challenged leads to origin block, queued URLs skipped, and other hosts completing; a browser-only top-level external or excluded redirect records a `kind=redirect` row and never fetches the target.
  - `skip_verification` closes the browser, blocks the origin immediately, and resumes other hosts.
  - Cookie matching tests cover host-only vs domain cookies, path order, Secure on https only, HttpOnly included in HTTP headers, imported cookies marked Secure on https starts and withheld from an `http://` start-host request, imported cookies initially winning same-name collisions on the start host, and cookies harvested by `complete_verification` replacing same-name imported cookies afterward.
  - Session TTL expiry via the test clock triggers a headless profile re-harvest before the next HTTP request; if still challenged, verification restarts at attempt 1, and a successful retry resets the consecutive attempt count.
  - Canary cookie values never appear in `run.db` rows, `run.json`, `run.log`, CSV or JSONL exports; clearing the jar is never called on the browser.
  - A gateway harvest failure emits `verification_resolved(failed)`, keeps the run in `awaiting_verification`, leaves `pending_verification.attempt` unchanged, and allows a later `complete_verification` or `skip_verification` to succeed.
  - With `browser_fallback_enabled` off, a challenge response marks the URL skipped with reason `blocked_challenge`, never emits `verification_required`, never launches a browser, and lets the run finish `completed_with_errors`.
  - Excluding the host with a pending verification closes its browser, clears `pending_verification`, and lets the run continue or finalize; a snapshot loaded before and after a reload returns the same pending record while it is still pending.
  - Opt-in real-browser test: a fixture page sets an HttpOnly cookie, CDP harvest returns it, a second launch with the same profile still sees the profile, and the headful window opens only on the command.
- **Verification:** Challenge tests pass with fake gateway and real HTTP fixture; the ignored real-browser session test passes at the Stage 4 gate.

### U11. Concurrency gates, pause/resume/cancel, and crash/storage recovery

- **Goal:** Enforce per-site, global, pacing, and render limits across concurrent runs and make pause, resume, cancel, crash recovery, and storage-failure recovery share the durable path.
- **Requirements:** R5, R12, R13, R14, R17; KTD2, KTD3, KTD11; KD3, KD9.
- **Dependencies:** U5, U6, U10.
- **Files:** `crawler/src/frontier.rs`, `crawler/src/run.rs`, `crawler/src/store/mod.rs`, `crawler/src/outputs/mod.rs`, `crawler/src/events.rs`, `crawler/tests/stage4_concurrency.rs`, `crawler/tests/stage4_recovery.rs`.
- **Approach:** Finish the dispatcher with a per-run site semaphore, the app-wide `RequestGate` the client shares across every active run (with live limit updates that gate new acquisitions), per-origin pacing, 429/503 cooldown parking, render slot accounting, and fair claim order. Implement pause/resume/cancel via tokens and watch handles, with pause closing any open verification browser while preserving `pending_verification`, quiescing workers, requeuing unleased rows, checkpointing, and exporting; cancel closes run-owned verification browsers; resume and startup recovery share a `resume_from_store` path. Resume seeds the per-run event `seq` from the highest `seq` already persisted in `run_events` so resumed events stay strictly increasing for the frontend's stale-event filter. On storage errors, stop dispatch and enter `paused` with `pause_reason=storage_error`; resume verifies writability. Finalize CSVs/manifest atomically; on recovery regenerate exports when `export_generation` is behind, clean `.tmp-*` files, and delete final files whose artifact rows are still `pending`. Coalesce progress/log/data events per the contract, assign every run-scoped event its per-run monotonic `seq`, and keep per-run ownership locks. Wire the final `Crawler Crate API (v1)` entry points: `CrawlRun::start`, `CrawlRun::resume`, every `CrawlHandle` control and live query method (`config`, `subdomains`, `links`, `matches`, `files`, `logs`, `snapshot`, `wait`), and read-only `RunReader` queries used by the client for reconciliation, history, and post-run views, returning the contract's `CrawlError` variants.
- **Patterns to follow:** KTD2 lease/fencing, KTD3 gate acquisition order, KTD11 lifecycle, stage contract run lifecycle.
- **Test scenarios:**
  - Two fixture runs with per-site cap 2 and global cap 3: server-side in-flight maxima never exceed 2 per site or 3 overall; per-run progress events stay under the coalescing rate and carry strictly increasing `seq` values, with log entries delivered in batches matching `list_logs`.
  - Per-origin pacing with the test clock spaces request starts by `request_delay_ms`; robots Crawl-delay raises it when larger; slots are not held during waiting, proven by a second origin making progress while the first waits.
  - An active browser render holds one global slot and only one render runs per site; HTTP work on another site can still run within the remaining global slots.
  - Pause while slow requests are in flight stops new claims, quiesces within the grace window, leaves no `in_flight` rows, and exports a consistent snapshot with state `paused`; resume finishes the crawl with no duplicate fetches and identical final counts. A run paused while awaiting verification closes its visible browser, keeps `pending_verification`, and on resume re-emits `verification_required` with the same attempt count before proceeding. After any pause/resume or crash recovery, the first run-scoped event carries a `seq` greater than the pre-pause maximum.
  - `CrawlHandle` live query methods (`config`, `subdomains`, `links`, `matches`, `files`, `logs`) return committed rows for a running handle without opening a second supervisor, matching the results of `RunReader` after pause/completion.
  - Cancel mid-crawl stops promptly, closes run-owned verification browsers, finalizes partial CSVs and `run.json` as `cancelled`, and rejects resume. Killing the engine (drop without pause) and reopening the run marks orphaned `in_flight` rows for retry, deletes pending-artifact final paths, cleans temp files, and does not duplicate committed pages or listed files.
  - A forced write failure during export or artifact save moves the run to `paused` with `pause_reason=storage_error`; after the failure is cleared, resume retries the failed step and the run completes instead of claiming `completed` early.
  - Starting with resumable state never makes network requests until `resume` is called.
  - `RunReader::open` on a paused or completed run directory answers snapshot, config, subdomains, links, matches, files, and log pages without starting a supervisor and never writes; `CrawlRun::resume` on a paused run uses the same recovery path as a crash; a row whose directory exists without `run.db` is initialized by a fresh `CrawlRun::start`-style store when resumed.
- **Verification:** Concurrency/recovery tests pass against instrumented fixture counters and clock; manifests reflect `paused`, `cancelled`, `interrupted`, and export generations correctly.

**PR6 — Stage 5: Hardening and release**

Waits on: PR5 (merge order); `crawler` PR6 must merge before the Stage 5 gate; Stage 5 gate waits on the client installer PR and frontend polish PR.

### U12. Hardening, property and security suites, engine documentation

- **Goal:** Close edge cases across earlier stages, add property/security regression coverage, remove abandoned code and unused dependencies, and document the crate's public surface and invariants.
- **Requirements:** R1-R20; KTD2, KTD5, KTD8, KTD9, KTD10, KTD11.
- **Dependencies:** U7, U8, U11.
- **Files:** `crawler/tests/property_url_path.rs`, `crawler/tests/security_redaction.rs`, `crawler/tests/stage5_hardening.rs`, `crawler/README.md`, plus targeted source fixes in `crawler/src/`.
- **Approach:** Add property tests that generated URLs always canonicalize idempotently and generated mirror segments never escape the mirror root or collide case-insensitively; add canary-secret scans across every output including WAL/SHM-free DB snapshots, logs, manifests, CSVs, JSONL, raw files, and mirror files. Run a multi-subdomain fixture covering links, flags, raw, mirror, exclusion, pause/resume, and finish in one flow, plus an opt-in real-browser smoke. Audit dependencies and remove any unused crate; write `crawler/README.md` covering module boundaries, public API, SQLite ownership, and output generation. Fix issues found in earlier units rather than layering workarounds.
- **Patterns to follow:** Existing unit test harness and fixture server; KTDs as the invariant list.
- **Test scenarios:**
  - Property suite over 1,000 generated URLs asserts canonicalization idempotence, query preservation, and stable internal/external classification; property suite over 1,000 hostile path inputs asserts no traversal, no reserved Windows component, and no case-insensitive collision.
  - A canary imported cookie and a canary harvested cookie never appear in logs, manifest, CSV, JSONL, run DB exports, raw files, mirror files, debug errors, or progress events; a deliberate log line containing the canary is redacted.
  - After a mid-run exclusion, `internal.csv` and `external.csv` contain no rows whose source or in-domain target host is excluded, those edges appear in `excluded.csv` with the right `exclusion_reason`, and each file's row count matches its active DB query.
  - A 1,000-page fixture crawl completes through the engine API with expected counts, no leaked permits, and clean shutdown; a second run with the same fixture and different exclusions produces independent outputs.
  - Opt-in real-browser tests for rendering, cookie harvest, and profile persistence pass, and the browser process list shows no leftover test browsers after teardown.
- **Verification:** Full default suite, opt-in browser tests, clippy, and fmt pass; `crawler/README.md` matches the public API and KTD invariants; no debug-only hack, unused dependency, or abandoned module remains.

## Verification Contract

| Check | Command / gate | Applies |
|---|---|---|
| Formatting | `cargo fmt --manifest-path crawler/Cargo.toml -- --check` | Every PR |
| Lints | `cargo clippy --manifest-path crawler/Cargo.toml --all-targets --all-features -- -D warnings` | Every PR |
| Default test suite | `cargo test --manifest-path crawler/Cargo.toml` | Every PR |
| Real-browser smoke | `cargo test --manifest-path crawler/Cargo.toml -- --ignored` with Chrome, Chromium, or Edge installed | Stage 3, 4, 5 PRs and gates |
| Stage 1 gate on `main` | After crawler PR2, client PR2, and frontend PR2 merge: start a fixture root run from the UI and confirm unique run directory, manifest, DB, and finalized CSV headers | Stage 1 |
| Stage 2 gate on `main` | After Stage 2 PRs merge: crawl the multi-subdomain fixture from the UI, exclude one host mid-run, confirm counts and CSV classification, and verify robots on/off | Stage 2 |
| Stage 3 gate on `main` | After Stage 3 PRs merge: run the flag/SPA/assets fixture, confirm findings, coverage, saved and mirrored files, and a real Chromium render | Stage 3 |
| Stage 4 gate on `main` | After Stage 4 PRs merge: run two fixture sites within caps, complete the challenge handshake, pause/resume, and crash-recover a run | Stage 4 |
| Stage 5 gate on `main` | After Stage 5 PRs merge: installed app completes the Stage 1-4 smoke path and crawler README/audit is clean | Stage 5 |

No test may call the public internet. Browser tests use temporary profiles and fixture host-resolver rules; loopback permissions are limited to the test harness.

## Definition of Done

- Every crawler-owned portion of R1-R20 has implementation coverage in the units cited above, with the engine-facing portions of R18 and R19 verified jointly at the stage gates; each stage's units are merged through the matching branch PR with the gate evidence recorded on `main`.
- The stage contract is honored exactly for files, CSV/JSONL fields, command-visible queries, defaults, lifecycle states, exclusion semantics, and event payloads; any approved change is reflected in `docs/architecture/stage-contracts.md` on `main` first.
- Default tests, clippy, fmt, and the relevant opt-in real-browser tests pass on Windows; no live-network test is part of the suite.
- No secret value appears in `run.json`, `run.log`, CSVs, JSONL, `run.db`, raw files, mirror files, events, or debug output; canary tests prove it.
- Output directories from completed, cancelled, and recovered runs parse back with the declared encoding, dialect, and manifest hashes.
- Abandoned experiments, throwaway probes, unused dependencies, dead code, and superseded comments are removed before the stage PR is finished; the fixture server and tests remain purposeful.
- `crawler/README.md` documents the public engine API, module boundaries, run store ownership, and the non-obvious invariants from KTD2, KTD5, KTD6, KTD9, and KTD10.
