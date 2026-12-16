---
title: MultiCrawler Client Orchestration - Plan
type: feat
date: 2026-12-16
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-plan-bootstrap
execution: code
---

# MultiCrawler Client Orchestration - Plan

## Goal Capsule

- **Objective:** Users can save sites and pattern sets, run concurrent crawls within configured limits, watch live progress and run history with controls that survive restarts, keep imported cookies protected on their Windows account, and install the app per-user without administrator rights.
- **Means:** Thin async Tauri commands over a `RunManager` and app-database actor, a path dependency on `multicrawler-crawler`, one Tauri `Channel` event pump, Rust-side native dialog/opener calls, DPAPI-encrypted cookie storage, and an NSIS bundle (KTD1, KTD2, KTD3, KTD4, KTD6, KTD9).
- **Authority:** The Product Contract below owns product behavior; this plan's numbered KTDs own implementation mechanism within that behavior; [the stage contract](../architecture/stage-contracts.md) owns cross-branch commands, events, paths, and defaults. When this plan and the stage contract disagree on an interface, the stage contract wins until amended on `main`.
- **Execution profile:** Deep plan, shipped as six stage PRs from `client` into `main`: PR1 = Stage 0 through PR6 = Stage 5. Live stage gates wait on the matching `crawler` and `frontend` stage PRs; branch work starts against the frozen stage contract and the crawler crate API.
- **Stop conditions:** Stop and report rather than improvise if a settled product decision becomes infeasible, if the crawler API cannot satisfy a contract command or event without a stage-contract change, if Tauri production CSP breaks Next.js/Once UI hydration and cannot be resolved without unsafe remote script policy, or if DPAPI storage is unavailable for the current user.
- **Finishes and ships:** The implementer on the `client` branch owns code, tests, security configuration, and branch PRs. Stage gates on `main` are completed jointly with the crawler and frontend PRs.

## Product Contract

### Summary

MultiCrawler gives one person a local Windows desktop tool for crawling several sites at once, collecting internal and external links and flag matches, and keeping every run isolated in its own output directory. This plan covers the desktop core that makes that tool work: Tauri commands and channels, app-state persistence, secret protection, batch and run orchestration, folder handling, and the Windows installer.

### Problem Frame

The crawler crate can run one site, but the user needs a desktop application that remembers sites and pattern sets, starts several independent runs without them interfering, presents live state without flooding the WebView, keeps session secrets out of files and logs, and recovers cleanly when the app closes or crashes. That orchestration belongs in the Tauri core process, where it can own SQLite, DPAPI, the shared concurrency gate, and crawler handles while keeping the WebView behind a small validated command surface.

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

- KTD1. **Use Tauri 2.13.1 with `client/` as the app root and `client/src-tauri/` as the Rust crate.** Pin `tauri 2.13.1`, `tauri-build 2.8.1`, `@tauri-apps/cli 2.13.1`, `@tauri-apps/api 2.13.0`, and use `tauri-plugin-dialog 2.9.0`, `tauri-plugin-opener 2.7.3`, and `tauri-plugin-single-instance 2.5.5`; the client crate depends on `multicrawler-crawler` by path `../../crawler`. `tauri.conf.json` sets `devUrl` to `http://localhost:3000`, `frontendDist` to `../../frontend/out`, main-window `minWidth`/`minHeight` to 1024x700 (matching the frontend layout rules), and `beforeDevCommand`/`beforeBuildCommand` to frontend npm scripts with `cwd: "../../frontend"` (relative to `src-tauri/`). Response and event structs mirror the stage contract's `DTO Reference (v1)` tables field-for-field. Commands are async, validate arguments, and return typed `Result` values; non-`async` commands are avoided for anything touching SQLite or the filesystem. Every command declares `rename_all = "snake_case"` and response/event DTOs serialize with snake_case fields so the WebView passes and receives the exact names in the stage contract without an adapter translation layer. Register the single-instance plugin first so a second launch focuses the existing window instead of opening the same databases and browser profiles. The client calls only the frozen Rust surface in the stage contract's `Crawler Crate API (v1)` section (`RequestGate`, `CrawlRunSpec`, `RunSecrets`, `RunEvent`, `CrawlRun`, `CrawlHandle`, `RunReader`, `CrawlError`). (R18, R19; KD9). *Rejected:* Tauri 3 alpha, a root Cargo workspace shared by all branches, and running dialogs/opener from JavaScript; the first is prerelease, the second creates cross-branch merge conflicts, and the third widens the WebView's filesystem surface.
- KTD2. **The client owns `%APPDATA%\MultiCrawler\app.db` through `rusqlite 0.44` behind a dedicated database actor.** Tables store saved sites (with normalized root URL, registrable domain, config JSON, timestamps), named pattern sets, runs (IDs, batch, site reference, output directory, state mirror, timestamps, summary counts, config snapshot), batches, batch membership, and app settings. WAL, `busy_timeout`, `foreign_keys=ON`, STRICT tables, and `PRAGMA user_version` migrations match the crawler store conventions. Secrets never enter this database. `run.db` inside each run directory remains crawler-owned; the client reads run details through crawler query APIs rather than opening it. (R13, R14, R17, R18, R20). *Rejected:* a shared database across runs and the client; per-run `run.db` makes run directories portable and keeps WAL contention and ownership local.
- KTD3. **`RunManager` owns all active crawler handles, one app-wide adjustable request gate, and every lifecycle transition.** `AppState` holds `Arc<RunManager>`; a map keyed by `run_id` stores each handle's control channel, output directory, and batch membership. `start_run` and `start_batch` resolve saved sites and referenced pattern sets into immutable `CrawlRunSpec` values, reject duplicate registrable domains and any second non-terminal run for a domain, create batch/run rows and directories, and spawn crawler supervisors without blocking the command. Optional `per_site_concurrency` and `output_root` arguments override only that batch's snapshot/output root; a supplied `global_concurrency` updates the app-wide setting and gate. Any `output_root` argument is accepted only when it canonicalizes to the saved app-settings root or a directory previously returned by `pick_output_root` and retained in client state; otherwise it fails validation. Site summaries carry the backend-computed `registrable_domain`, and run summaries carry `registrable_domain`, `pause_reason`, `progress`, and `pending_verification` from the contract DTO tables. The app keeps one shared `RequestGate` (default 8, range 1-128) across every run and batch; `global_concurrency` supplied at batch start or saved in app settings updates that gate, taking effect for new acquisitions while in-flight requests finish. Per-site concurrency remains frozen in each run snapshot. `pause_run`, `resume_run`, `cancel_run`, `exclude_subdomain`, and verification commands look up the handle and forward to the crawler; terminal-state checks happen in `RunManager`, not just in the UI. (R12, R13, R14, R20; KD3, KD9). *Rejected:* a per-batch semaphore and one task per site started directly by the frontend; separate gates could exceed the user's global limit, and frontend-owned tasks lose state when a view unmounts.
- KTD4. **All live updates flow through one `Channel<AppEvent>` and a single event pump; SQLite and commands remain authoritative.** `subscribe_events` stores the latest channel clone in app state. Crawler tasks publish lightweight events into an internal mpsc/broadcast sink; the pump preserves each crawler-assigned per-run monotonic `seq`, coalesces per-run progress, log batches, and data-change notifications (at most four per second per run), tracks batch progress, and forwards ordered `AppEvent` payloads with the exact DTO fields from the stage contract. Channel send failures drop the stale subscriber without affecting runs; a page reload resubscribes and resyncs with commands. Events are never the only record of a state change. (R14, R18). *Rejected:* Tauri's broadcast event system and per-run frontend channels; broadcast events are not ordered or intended for high throughput, and per-component channels go silent when the component unmounts.
- KTD5. **Run directories are created by the client under the configured root, and every path command is confined to a validated run directory.** The default root is `%USERPROFILE%\Documents\MultiCrawler`; a user-chosen root must be absolute, writable, and either returned by `pick_output_root` or equal to the saved root, and every `output_root` accepted by `start_run`, `start_batch`, or `save_app_settings` must canonicalize to the saved root or to a picker-returned path retained in backend state. Directory names use the normalized registrable-domain slug, local timestamp, and first eight characters of the UUIDv7 `run_id`, sanitized against Windows reserved names and trailing dots/spaces, and created with exclusive-create semantics with hex-suffix retries on collision. `open_run_folder` accepts only `run_id` plus an optional whitelist subpath (`links`, `flags`, `saved`, `mirror`, `logs`), canonicalizes the target, verifies it is inside that run's directory, and reveals it through Rust-side opener calls. `pick_output_root` uses a Rust-side native folder picker, retains the selected canonical path in backend state, and returns the contract's `OutputRootChoice` (`{ path: string | null }`). (R17, R18, R19). *Rejected:* accepting arbitrary paths from the WebView, creating directories lazily inside the crawler, and exposing the Tauri fs/opener plugins directly to JavaScript.
- KTD6. **Imported Cookie headers are encrypted at rest with Windows DPAPI in current-user scope and decrypted only in memory.** `set_cookie_header`, `clear_cookie_header`, and `get_session_status` reject any `site_id` that is not a canonical UUIDv7 matching an existing saved-site row before composing, writing, or deleting a path. `set_cookie_header` rejects CR/LF and control characters, trims the value, encrypts it with `CryptProtectData` (CurrentUser, never `LOCAL_MACHINE`), and atomically writes a per-site blob under `%LOCALAPPDATA%\MultiCrawler\secrets\cookies\<site_id>.dpapi`. `get_session_status` reports only `cookie_header_present`, `cookie_header_length`, and `profile_exists`, never the value; `clear_cookie_header` deletes the blob; deleting a site clears its blob and removes its browser profile only while no active run exists. `RunManager` decrypts the value only when building a run's in-memory secret input or resuming it, never serializes it into app DB, logs, errors, events, or manifests. Browser profiles live under `%LOCALAPPDATA%\MultiCrawler\browser-profiles\<site-key>\` and stay outside run directories, where `<site-key>` is the lowercase hex SHA-256 of the normalized registrable domain (or exact start host for IP-address and `localhost` starts), so `get_session_status` checks the same profile directory the crawler uses. (R9, R10, R11; KD2). *Rejected:* plaintext files or app-DB columns, storing arbitrary-length headers in Credential Manager (blob size limits), and caching decrypted secrets in the frontend.
- KTD7. **Startup recovery and clean shutdown are explicit lifecycle flows around the crawler's recovery path.** On launch, after migrations, the client reconciles every non-terminal app-DB run row against its crawler `run.db` before changing state: terminal or paused states already committed in `run.db` are adopted into the app DB, remaining rows in `queued`, `running`, or `awaiting_verification` become `interrupted`, and `paused` stays paused. A row whose run directory exists but whose `run.db` was never created is resumable by initializing a fresh store; a moved or missing run directory stays a typed missing-run error. Startup emits no network activity. Resume creates a fresh crawler supervisor over the existing `run.db` (or initializes it when absent) with the stored snapshot and freshly decrypted secret, using `CrawlRun::resume`. On window close/exit, the client requests pause with `pause_reason=app_close` for active runs, waits a bounded grace period for quiesce/checkpoint, then lets Tauri exit; a forced kill is recovered on next launch as interrupted. Challenge commands (`begin_verification`, `complete_verification`, `skip_verification`) map directly to crawler handle methods and never open a browser from an event handler. (R10, R14, R18; KD2, KD9). *Rejected:* auto-resuming interrupted runs, killing the process without a pause request, and storing active handle state solely in the WebView.
- KTD8. **The WebView gets the smallest possible Tauri surface and a strict CSP.** Capabilities bind only the `main` window and list `core:default` plus the generated allow permissions for every approved app command in the explicit `build.rs` command manifest (for example `allow-get-app-info`); the frontend has no fs, shell, HTTP, dialog, opener, or updater plugin permissions. Dialogs, folder reveal, browser launch, and external URL opening (if added) run through validated Rust commands. `withGlobalTauri` stays off; `build.removeUnusedCommands` and the explicit command manifest keep only registered commands callable. Every command allow permission must be listed alongside `core:default`, or Tauri's ACL will reject the app's own commands when `removeUnusedCommands` is enabled. A CSP is configured in `tauri.conf.json` and validated against the production Next.js export plus Once UI `ThemeInit` in Stage 0 and Stage 5; if Next's inline bootstrap requires adjustment, only Tauri's hash/nonce mechanism or a documented self-only script policy is acceptable—no remote scripts, `unsafe-eval`, or `asset:` protocol broadening. CDP uses an ephemeral loopback endpoint or pipe, never a fixed public port, and the app starts no localhost HTTP server. (R11, R19). *Rejected:* broad fs/shell permissions, `dangerouslySetInnerHTML` previews, and a local HTTP bridge between WebView and Rust.
- KTD9. **The Windows release is an NSIS per-user installer built with Tauri 2.13.1 and validated through staged fixtures.** `bundle.targets` is `["nsis"]`; NSIS uses the default `currentUser` install mode, `webviewInstallMode` uses `offlineInstaller` so a missing WebView2 runtime installs offline (about 127 MB larger installer, since `embedBootstrapper` still downloads the runtime), and the bundle carries app icons, product name `MultiCrawler`, and identifier `com.ottodanp.multicrawler`. Code signing is deferred; the build is tested unsigned on clean Windows machines. Client tests exercise DB, path, manager, DPAPI, and event-pump logic without a WebView; a small `tauri::test` surface checks command validation. The stage-1-4 smoke uses the debug Tauri build; Stage 5 builds the release NSIS installer. (R19). *Rejected:* MSI/WiX (VBSCRIPT dependency), per-machine install (needs elevation and makes app data permissions worse), and updater/signing infrastructure before release processes exist.

### High-Level Technical Design

```mermaid
flowchart TB
  UI[Next.js WebView]
  subgraph Core[Tauri 2 core process]
    Cmd[Async command handlers]
    Pump[Channel event pump]
    RM[RunManager + app-wide RequestGate]
    DB[(app.db actor)]
    Sec[DPAPI secret store]
    Folders[Run directory + folder helpers]
  end
  Crawler[CrawlRun supervisors]
  Runs[(Run directories + run.db)]
  UI -->|invoke commands| Cmd
  Pump -->|ordered Channel AppEvent| UI
  Cmd --> RM
  Cmd --> DB
  RM --> DB
  RM --> Sec
  RM --> Folders
  RM -->|RunSpec + RequestGate + event sink| Crawler
  Crawler -->|RunEvent mpsc| Pump
  Crawler --> Runs
```

```mermaid
sequenceDiagram
  participant UI as Frontend
  participant Cmd as Tauri commands
  participant RM as RunManager
  participant DB as app.db actor
  participant CR as CrawlRun(s)
  participant Ch as Event pump

  UI->>Cmd: subscribe_events(channel)
  Cmd->>Ch: replace subscriber channel
  UI->>Cmd: start_batch(site_ids, global_concurrency?)
  Cmd->>RM: validate sites, duplicates, active domains
  RM->>DB: insert batch + queued runs with snapshot
  RM->>RM: exclusive-create run dirs; update gate limit
  RM->>CR: spawn supervisors with shared RequestGate
  RM-->>UI: batch_id + run summaries
  loop coalesced updates
    CR->>Ch: RunEvent suggestions
    Ch-->>UI: run_state_changed / run_progress / run_data_changed
  end
  UI->>Cmd: list_run_subdomains / list_run_links / get_run
  Cmd->>RM: query crawler run store
  RM-->>UI: authoritative results
```

```mermaid
stateDiagram-v2
  [*] --> queued
  queued --> running: supervisor starts
  queued --> paused: app close before start
  queued --> interrupted: crash before start
  queued --> cancelled: user cancels
  running --> awaiting_verification: challenge detected
  awaiting_verification --> running: verification completed or browser_only
  awaiting_verification --> paused: user pauses
  running --> paused: user pause, storage error, or app close
  paused --> running: resume
  paused --> interrupted: crash
  paused --> cancelled: user cancels
  running --> interrupted: crash
  awaiting_verification --> interrupted: crash
  interrupted --> running: user resumes
  interrupted --> cancelled: user cancels
  running --> completed: frontier drained cleanly
  running --> completed_with_errors: drained with failures
  running --> failed: unrecoverable error
  running --> cancelled: user cancels
  awaiting_verification --> cancelled: user cancels
```

### Risks & Dependencies

| Risk | Effect | Mitigation / decision |
|---|---|---|
| Tauri production CSP conflicts with Next.js inline bootstrap or Once UI `ThemeInit` | Blank page or broken hydration in installed build | Resolve in Stage 0 spike and retest in Stage 5; keep CSP self-only and use Tauri hash/nonce handling; never enable remote scripts or `unsafe-eval`; coordinate with frontend plan KTD2. |
| Frontend static export is missing or broken when the client builds | Tauri build fails or embeds stale assets, and `cargo test`/`cargo clippy` cannot compile `generate_context!` without `frontend/out` | `frontendDist` and `beforeBuildCommand` pinned in config; Stage 0 prepares an untracked `frontend/out/index.html` placeholder before cargo checks; real frontend exports are built at stage gates and Tauri builds. |
| Crawler API changes while branches develop in parallel | Client fails to compile or misses a command field | `Crawler Crate API (v1)` and the DTO Reference freeze the surface the client calls; crawler PRs merge before dependent client PRs; contract changes land on `main` first. |
| Two app processes or overlapping runs corrupt SQLite/profiles | Locked databases, cross-run cookie bleed, duplicate crawling | Single-instance plugin registered first; one non-terminal run per registrable domain in `RunManager`; run-level locks in crawler. |
| DPAPI blob unreadable after OS user change or corrupted file | Cookie import fails for one site | Treat as missing secret with typed error, allow Replace/Clear, never crash startup. |
| Event pump lags or drops channel after WebView reload | UI stale until next command | Events are hints only; resubscribe on mount and resync via commands; logs/state persisted. |
| NSIS installer blocked by unsigned binary reputation or WebView2 missing | Users see SmartScreen warning or offline install failure | Document unsigned build; use `offlineInstaller` (about 127 MB larger installer, removes the internet dependency that `embedBootstrapper` still has); validate installer smoke on clean Windows 10/11; code signing noted as release follow-up. |

### Sources

- Stage contract: [docs/architecture/stage-contracts.md](../architecture/stage-contracts.md).
- Tauri v2 documentation: project structure, develop overview (`beforeDevCommand` cwd), commands/states, calling frontend (channels vs events), capabilities, CSP, single-instance plugin, Windows installer, WebView2 modes; Tauri 2.13 release notes (MSRV 1.92).
- npm registry versions checked 2026-12-16: `@tauri-apps/cli 2.13.1`, `@tauri-apps/api 2.13.0`, Tauri plugins listed in KTD1.
- Microsoft Learn: `CryptProtectData` and `DataProtectionScope`; Windows app best practices (per-user install).
- SQLite WAL, STRICT, `busy_timeout`; `rusqlite 0.44.0` bundled SQLite.
- Research dossiers used for this plan: `framework-docs.md`, `best-practices.md`, and `spec-flow.md` (planning scratch, not shipped).

## Implementation Units

**PR1 — Stage 0: Foundation**

Waits on: none for branch work; the Stage 0 gate runs after the `crawler` and `frontend` Stage 0 PRs merge.

### U1. Tauri shell, command skeleton, and security baseline

- **Goal:** Create the Tauri 2 project under `client/` with a thin Rust library, a working `get_app_info` command, minimal capabilities, single-instance registration, placeholder CSP, and NSIS bundle configuration.
- **Requirements:** R18, R19; KTD1, KTD8, KTD9.
- **Dependencies:** None.
- **Files:** `client/package.json`, `client/src-tauri/Cargo.toml`, `client/src-tauri/build.rs`, `client/src-tauri/tauri.conf.json`, `client/src-tauri/capabilities/default.json`, `client/src-tauri/icons/` (placeholder app icon), `client/src-tauri/src/main.rs`, `client/src-tauri/src/lib.rs`, `client/src-tauri/src/app_info.rs`, `client/src-tauri/src/commands/mod.rs`, `client/src-tauri/tests/app_contract.rs`.
- **Approach:** Pin Tauri crate and CLI versions from KTD1; path-depend on `../../crawler`; configure `frontendDist`, `devUrl`, `beforeDevCommand`, and `beforeBuildCommand` per KTD1. Define the `multicrawler_client_lib` library target for tests and the binary entry point. Register `single-instance` before any other plugin and configure NSIS options from KTD9. `get_app_info` returns app version, contract version `1`, and schema version constants. Bind `capabilities/default.json` to `main` with `core:default` plus the generated allow permission for each command in the explicit `build.rs` command manifest (`allow-get-app-info` at this stage), and no fs, shell, HTTP, dialog, opener, or updater plugin permissions. Add a placeholder CSP that will be validated against the exported frontend. Stage 0 setup creates an untracked `frontend/out/index.html` placeholder before cargo checks so `generate_context!` compiles before the real frontend export exists.
- **Patterns to follow:** KTD1/KTD8/KTD9; stage contract command table.
- **Test scenarios:**
  - A config test parses `tauri.conf.json` and asserts `frontendDist` is `../../frontend/out`, main-window `minWidth`/`minHeight` are 1024/700, `beforeBuildCommand` targets the frontend build script, `bundle.targets` is exactly `["nsis"]`, `webviewInstallMode` is `offlineInstaller`, `withGlobalTauri` is false, and a CSP value exists.
  - A capability test asserts the only window is `main`, every command in the `build.rs` manifest has its generated allow permission alongside `core:default`, and no filesystem, shell, HTTP, dialog, opener, or updater permission is granted to the WebView.
  - `get_app_info` returns non-empty app version, contract version `1`, and schema version `1`.
  - The library and binary targets compile with no Tauri runtime initialized in unit tests.
- **Verification:** `cargo test` passes; after the frontend Stage 0 export exists, a debug Tauri build embeds it and opens the app window without console errors.

**PR2 — Stage 1: Single-page run**

Waits on: PR1 (merge order); `crawler` PR2 and `frontend` PR2 merge before the Stage 1 gate.

### U2. App database, site persistence, and settings

- **Goal:** Persist saved sites and app settings in `app.db` through a database actor, expose validated CRUD commands, and provide immutable configuration snapshots for runs.
- **Requirements:** R1, R2, R5, R13, R18, R20; KTD2, KTD3.
- **Dependencies:** U1.
- **Files:** `client/src-tauri/src/db/mod.rs`, `client/src-tauri/src/db/schema.rs`, `client/src-tauri/src/db/sites.rs`, `client/src-tauri/src/db/settings.rs`, `client/src-tauri/src/commands/sites.rs`, `client/src-tauri/src/commands/settings.rs`, `client/src-tauri/tests/sites_store.rs`.
- **Approach:** Implement the KTD2 actor over `rusqlite 0.44` with versioned migrations. Define site config records matching the crawler `SiteConfig` fields and call the crawler's normalization/validation to compute registrable domain and slug before insert. Site commands: `list_sites`, `save_site`, `delete_site`; Stage 1 reads settings through `get_app_settings`, returning seeded defaults (output root under Documents, global concurrency 8) until U8 in Stage 5 adds `save_app_settings`. Store no secrets; reject delete while a non-terminal run references the site. Expose a `resolve_run_snapshot(site_id)` helper that parses stored config into a validated snapshot without mutating saved defaults.
- **Patterns to follow:** KTD2 schema conventions; stage contract config table and site commands.
- **Test scenarios:**
  - Running migrations on a new database creates all Stage 1 tables at version 1; reopening is idempotent; an old-version fixture upgrades forward.
  - Saving a valid URL and settings then listing returns the saved site with normalized root URL, registrable domain, and slug; updating changes only the saved defaults, not past run snapshots.
  - Invalid URLs, out-of-range concurrency/delay/depth/page values, and non-http(s) schemes return field-specific command errors and write nothing.
  - Deleting a site with no active runs removes its saved-site row; deleting a site referenced by an active run is rejected; global app settings are unaffected by site deletion.
  - `get_app_settings` returns the seeded default output root under Documents and global concurrency 8 on a fresh database, and values persist across a new database handle; Stage 5's `save_app_settings` validation is covered in U8.
  - Reading the raw SQLite file text never contains a configured canary secret from another subsystem (the schema simply has no secret column).
- **Verification:** Store tests pass against temporary app databases with no WebView required.

### U3. Run manager, output directories, event channel, and single-run lifecycle

- **Goal:** Start one run from a saved site, allocate its output directory, supervise the crawler, forward coalesced channel events, expose run lookup commands, and open the run folder.
- **Requirements:** R13, R14, R17, R18, R20; KTD3, KTD4, KTD5, KTD7; Stage 1 gate.
- **Dependencies:** U2.
- **Files:** `client/src-tauri/src/manager/mod.rs`, `client/src-tauri/src/manager/run_handle.rs`, `client/src-tauri/src/manager/dirs.rs`, `client/src-tauri/src/events.rs`, `client/src-tauri/src/commands/runs.rs`, `client/src-tauri/src/commands/logs.rs`, `client/src-tauri/src/commands/events.rs`, `client/src-tauri/src/commands/folders.rs`, `client/src-tauri/tests/run_dirs.rs`, `client/src-tauri/tests/run_manager.rs`.
- **Approach:** Build `RunManager` with active-handle map, UUIDv7 generation, exclusive run-directory creation, and a shared `RequestGate` initialized from app settings. `subscribe_events` stores the latest channel; the event pump preserves crawler-assigned per-run `seq`, coalesces run progress/log/data events, and forwards ordered `AppEvent` values. Implement `start_run`, `get_run` (including `progress` and `pending_verification` from the live handle or run store), `get_run_config`, `list_run_logs` (cursor-paged from the crawler log store, newest page when no cursor), `open_run_folder`, and the internal runner that invokes crawler APIs and updates app DB state on transitions and finish. Every response and event struct serializes the exact fields in the stage contract's DTO Reference; per-batch `output_root` overrides do not change the saved app default. `open_run_folder` validates `run_id` and optional whitelist subpath, canonicalizes, and asserts containment before calling Rust-side opener helpers. Register the single-instance callback so a second launch focuses the existing window per KTD1; no extra stream event is added.
- **Patterns to follow:** KTD3/KTD4/KTD5; stage contract run layout and Stage 1 commands.
- **Test scenarios:**
  - Directory allocation creates `<slug>_<timestamp>_<runid8>` exclusively; a forced collision produces the next hex suffix; reserved device-name hosts and trailing-dot hosts sanitize safely; two rapid calls always create different directories.
  - Starting a fixture site creates a queued/running run row, a distinct directory, and eventually a completed run with link CSVs; `get_run` reports live counters and final summary; `get_run_config` returns the immutable snapshot without secret fields.
  - Starting a second run for the same registrable domain while the first is non-terminal is rejected; a run for a different domain is accepted.
  - `subscribe_events` delivers ordered `run_state_changed` and `run_finished` events; a burst of 100 fixture progress updates is coalesced to four or fewer per second; dropping the channel does not stop the run; resubscribing replaces it.
  - `list_run_logs` without a cursor returns the newest entries oldest-to-newest within the page; passing `next_cursor` pages back through older entries with no duplicates or gaps, and `get_run` returns the exact DTO fields including `registrable_domain`, `progress`, and `pending_verification` (null before Stage 4).
  - `open_run_folder` succeeds for the run root and `links`; rejects `..`, absolute paths, unknown names, and another run's path; missing folder returns a typed not-found error.
  - An unwritable output root makes `start_run` fail with a storage error and leaves no orphan app-DB run row; an optional per-batch `output_root` is accepted only when it canonicalizes to the saved root or a retained picker-returned directory, writes only to that batch without changing app settings, and any other path returns a validation error before directory creation.
- **Verification:** Manager tests pass with the real crawler crate and fixture server; debug Tauri build launches and completes the Stage 1 UI gate.

**PR3 — Stage 2: Recursive crawl and subdomain exclusion**

Waits on: PR2 (merge order); `crawler` PR3 and `frontend` PR3 merge before the Stage 2 gate.

### U4. Subdomain, link, exclusion, and cancel commands

- **Goal:** Expose authoritative run-detail queries and controls for recursive crawls, including live subdomain records, paginated link tables, exclusion, cancellation, and the robots toggle path.
- **Requirements:** R3, R4, R6, R8, R17, R18; KTD3, KTD4.
- **Dependencies:** U3.
- **Files:** `client/src-tauri/src/manager/queries.rs`, `client/src-tauri/src/commands/subdomains.rs`, `client/src-tauri/src/commands/links.rs`, `client/src-tauri/src/commands/runs.rs`, `client/src-tauri/tests/subdomain_commands.rs`.
- **Approach:** Implement `list_run_subdomains`, `list_run_links`, `exclude_subdomain`, and `cancel_run` by resolving the run's directory/handle and calling crawler query/control APIs. Active runs use live handles; paused/interrupted/terminal runs use crawler read APIs over `run.db`. Map crawler errors to typed command errors and update app-DB run state on cancel or completion. Exclusions call the crawler and let its `run_data_changed` event trigger UI refresh; do not compute counts in the client.
- **Patterns to follow:** KTD3/KTD4; stage contract commands and subdomain rules.
- **Test scenarios:**
  - `list_run_subdomains` returns root flagged non-excludable plus child hosts with discovered/crawled counts; `exclude_subdomain(root)` returns a validation error, and excluding a child updates its record and emits a data-change event.
  - Link queries for `internal`, `external`, and `excluded` classifications paginate with stable cursors and search; they read committed SQLite rows while a run is active and match finalized CSV rows after completion.
  - `cancel_run` on a running fixture crawl transitions to `cancelled`, keeps partial outputs, updates app DB, and rejects a second cancel cleanly; commands on unknown run IDs return not-found.
  - Commands on a run whose directory was moved or deleted return a typed missing-run error without deleting app history.
  - Saving a site with `respect_robots_txt` false (default) then starting a run snapshots `respect_robots_txt: false` and the fixture server receives no `robots.txt` request; saving it true and starting a new run snapshots `true`, and the Stage 2 fixture gate observes robots-disallowed URLs skipped while external link rows remain recorded-only in `external.csv`.
- **Verification:** Command-level tests pass against real crawler runs with fixture subdomains and exclusion.

**PR4 — Stage 3: Discovery outputs**

Waits on: PR3 (merge order); `crawler` PR4 and `frontend` PR4 merge before the Stage 3 gate.

### U5. Pattern sets, findings, files, and output-setting wiring

- **Goal:** Persist validated named pattern sets, expose findings and files queries, and resolve pattern sets and output toggles into run snapshots.
- **Requirements:** R7, R15, R16, R17, R18, R20; KTD2, KTD3, KTD4.
- **Dependencies:** U4.
- **Files:** `client/src-tauri/src/db/pattern_sets.rs`, `client/src-tauri/src/commands/pattern_sets.rs`, `client/src-tauri/src/commands/findings.rs`, `client/src-tauri/src/commands/files.rs`, `client/src-tauri/src/manager/run_handle.rs`, `client/src-tauri/tests/pattern_sets.rs`, `client/src-tauri/tests/run_queries.rs`.
- **Approach:** Add pattern-set CRUD commands (`list_pattern_sets`, `save_pattern_set`, `delete_pattern_set`) using the crawler validation API; store set metadata and patterns, return field-level regex errors, and reject deleting a set referenced by a saved site until the user removes the reference. Extend snapshot resolution to embed the resolved sets (name, version/hash, patterns) and `save_raw_responses`, `mirror_site`, and `js_mode`. Implement `list_run_matches` and `list_run_files` via crawler queries, keeping values as plain data and pagination bounded. Map run-config changes so editing a site or set affects only future snapshots.
- **Patterns to follow:** KTD2/KTD3/KTD4; stage contract commands and pattern rules.
- **Test scenarios:**
  - Saving a set with an invalid regex or look-around returns a field error and persists nothing; a valid mixed literal/regex set lists with stable IDs and round-trips.
  - Deleting a set referenced by a saved site is rejected with a clear error; unreferenced sets delete; deleting a site referenced by a run's snapshot does not alter past run queries.
  - Starting a run with a set and output toggles embeds a resolved copy in the snapshot; later edits to the set or site do not change `get_run_config` for the run.
  - `list_run_matches` filters by pattern set and search, paginates, and returns coverage counts; an excluded host's matches are absent from active results.
  - `list_run_files` lists `saved`/`mirror` entries with sizes and excluded labels, rejects `..`/absolute subpaths, and returns an empty state when neither toggle was enabled.
- **Verification:** Pattern-set and query tests pass against real crawler fixture runs with flags and outputs enabled.

**PR5 — Stage 4: Sessions, concurrency, and resume**

Waits on: PR4 (merge order); `crawler` PR5 and `frontend` PR5 merge before the Stage 4 gate.

### U6. Batch launch, app-wide gate, run controls, reconciliation, history, and DPAPI secret store

- **Goal:** Run multiple sites concurrently under one app-wide gate, support pause/resume/cancel, reconcile state against crawler stores on startup and clean shutdown, list run history, and store imported Cookie headers with Windows DPAPI so resume can decrypt them.
- **Requirements:** R9, R11, R12, R13, R14, R18, R20; KTD3, KTD4, KTD6, KTD7; KD2, KD3, KD9.
- **Dependencies:** U5.
- **Files:** `client/src-tauri/src/manager/batch.rs`, `client/src-tauri/src/manager/lifecycle.rs`, `client/src-tauri/src/manager/recovery.rs`, `client/src-tauri/src/secrets.rs`, `client/src-tauri/src/commands/runs.rs`, `client/src-tauri/src/commands/batches.rs`, `client/src-tauri/src/commands/history.rs`, `client/src-tauri/src/commands/session.rs`, `client/src-tauri/src/lib.rs`, `client/src-tauri/tests/batch_manager.rs`, `client/src-tauri/tests/recovery.rs`, `client/src-tauri/tests/secrets_dpapi.rs`.
- **Approach:** Implement `start_batch` with atomic validation (all sites exist, no duplicate registrable domains, none already active), batch/run row creation, directory allocation, shared-gate limit update, and concurrent crawler supervision; a per-batch `output_root` is accepted only when it canonicalizes to the saved root or a retained picker-returned directory. Add `get_batch` returning `BatchSummary` with member `RunSummary` values (including `progress`, `pause_reason`, `pending_verification`, and `registrable_domain`) for reload-safe batch overviews, plus `pause_run`, `resume_run`, `cancel_run`, and `list_runs` (state filter includes `completed_with_errors`). Resume reloads the stored snapshot, decrypts any stored Cookie header through the DPAPI store in the same unit, and calls `CrawlRun::resume`. Implement KTD6 in `secrets.rs`/`commands/session.rs`: `set_cookie_header` validates a canonical UUIDv7 `site_id` against saved sites, rejects CR/LF/control characters, encrypts with `CryptProtectData` (CurrentUser only), and atomically writes `%LOCALAPPDATA%\MultiCrawler\secrets\cookies\<site_id>.dpapi`; `get_session_status` returns only `cookie_header_present`, `cookie_header_length`, and `profile_exists`; `clear_cookie_header` deletes the blob; corrupt blobs return a typed missing-secret error with Replace/Clear recovery and never crash startup. Startup reconciliation opens each non-terminal row's run directory with `RunReader`: it adopts committed terminal or paused states from `run.db`, marks remaining non-terminal rows `interrupted` without auto-starting, lets rows whose directory exists but `run.db` is missing initialize a fresh store on resume, and keeps moved or missing directories as typed errors. An exit hook pauses active runs with `app_close` and waits for quiesce. Keep batch progress in app DB and emit `batch_progress` with `total_runs` and active/queued/completed/failed counts. Wire app settings changes to update the shared gate.
- **Patterns to follow:** KTD3/KTD4/KTD6/KTD7 and the stage contract's `Crawler Crate API (v1)`, lifecycle, session, and batch commands.
- **Test scenarios:**
  - A batch containing a duplicate registrable domain or an already-active domain is rejected atomically: no batch, run rows, or directories are created; a valid two-site batch creates both runs and starts them concurrently.
  - Lowering `global_concurrency` from 8 to 2 while two batches are active limits new acquisitions across all of them; raising it lets waiting work proceed; fixture server counters never exceed the current limit; per-site caps stay in force.
  - `start_batch` rejects any `output_root` that is neither the saved root nor a retained picker-returned directory before creating a batch or directory.
  - Pause stops dispatch and persists `paused` with `pause_reason=user`; resume completes with identical final results; cancel finalizes partial outputs as cancelled and cannot resume; paused runs survive a new manager construction unchanged.
  - Startup reconciliation opens each non-terminal row's `run.db`: a run whose crawler store already holds `completed` adopts `completed` instead of `interrupted`; a `paused` run stays paused; a `running` row with a live store becomes `interrupted`; a row with a run directory but no `run.db` is resumable via a fresh store; a missing directory remains a typed missing-run error; zero crawler tasks start automatically.
  - Clean exit hook pauses active runs with `pause_reason=app_close` and waits for quiesce before returning; resuming an active run with a stored secret passes the decrypted secret in memory and nowhere else.
  - DPAPI roundtrip on Windows returns the exact header without plaintext bytes appearing in the `.dpapi` file; a canary value is absent from app DB, logs, events, and error strings; `set_cookie_header` rejects CR, LF, NUL, and over-long values with a field error; non-UUID or unknown `site_id` values are rejected before any path is composed; clearing removes the blob and updates status; deleting a site clears its secret and removes its profile directory only when no active run exists.
  - `get_batch` returns the batch's `total_runs`, active/queued/completed/failed counts, `global_concurrency`, and member run summaries, including `completed_with_errors` children; calling it after a simulated reload reproduces the same overview state as live `batch_progress` events.
  - `list_runs` filters by every contract state (including `completed_with_errors`) and by host, paginates, and reports output directory plus summary counts; `batch_progress` emits accurate counts as children finish or fail.
- **Verification:** Manager, recovery, and DPAPI tests pass with fixture sites, real temp run stores, and instrumented counters; a debug Tauri build exercises pause/resume/crash and cookie import flows through commands.

### U7. Browser verification commands and session event handling

- **Goal:** Wire begin/complete/skip verification plus session event handling on top of the U6 secret store and crawler verification API.
- **Requirements:** R9, R10, R11, R18; KTD6, KTD7, KTD3; KD2.
- **Dependencies:** U6.
- **Files:** `client/src-tauri/src/manager/verification.rs`, `client/src-tauri/src/commands/verification.rs`, `client/src-tauri/tests/session_commands.rs`.
- **Approach:** Add `begin_verification`, `complete_verification`, and `skip_verification`, forwarding each to the active `CrawlHandle` and rejecting missing, terminal, or non-awaiting runs with typed errors. Forward `verification_required`/`verification_resolved` events through the existing pump, preserve `pending_verification` in `get_run` and `get_batch`, and use the U6 secret store when a verification flow resumes a run. Never launch a browser from an event handler; a `failed` resolution keeps the run awaiting and the actions available. Clear a site's secret and profile on delete when safe.
- **Patterns to follow:** KTD6/KTD7; stage contract challenge and session commands.
- **Test scenarios:**
  - `begin_verification` calls the crawler handle only on command; `complete_verification` triggers harvest/retry and relays `verification_resolved(resumed)`; a second challenge relays attempt 2; `skip_verification` relays `blocked` or `skipped` and returns the run to work.
  - A `verification_resolved(failed)` event leaves the run `awaiting_verification`, keeps `pending_verification` and its attempt count unchanged, and lets a later `complete_verification` or `skip_verification` succeed.
  - Pausing while awaiting verification leaves the pending challenge stored in `get_run`; resuming re-emits `verification_required` without incrementing the attempt; canceling closes the verification flow.
  - Excluding the pending host clears `pending_verification` from `get_run` and the subsequent verification command returns a typed not-pending error.
  - A batch with one challenged run keeps its sibling running; the channel emits verification events only for the affected run.
- **Verification:** Session/verification command tests pass; a debug Tauri build completes the Stage 4 verification flow with the fixture challenge.

**PR6 — Stage 5: Hardening and Windows release**

Waits on: PR5 (merge order); `crawler` PR6 and `frontend` PR6 merge before the Stage 5 gate.

### U8. Security hardening, settings commands, folder picker, shutdown polish, NSIS installer, and docs

- **Goal:** Finalize the WebView security boundary, implement `save_app_settings` and native output-root selection, finish clean shutdown handling, produce the offline-capable NSIS installer, and document the client architecture.
- **Requirements:** R11, R18, R19; KTD1, KTD5, KTD8, KTD9.
- **Dependencies:** U7.
- **Files:** `client/src-tauri/capabilities/default.json`, `client/src-tauri/tauri.conf.json`, `client/src-tauri/build.rs`, `client/src-tauri/icons/*`, `client/src-tauri/src/commands/settings.rs`, `client/src-tauri/src/commands/folders.rs`, `client/src-tauri/src/manager/shutdown.rs`, `client/src-tauri/tests/installer_config.rs`, `client/src-tauri/tests/settings_commands.rs`, `client/README.md`.
- **Approach:** Run the CSP/capabilities validation against the finished frontend export and lock the final policy in `tauri.conf.json`; enable `removeUnusedCommands` with the explicit list of every stage-contract command in `build.rs`; list `core:default` plus the generated allow permission for every command in that manifest in `capabilities/default.json`. Implement `save_app_settings` with validation (global concurrency 1-128, output root canonical and equal to the saved root or a retained path previously returned by `pick_output_root`), app-DB persistence, and immediate shared `RequestGate` update; there are no other preference fields. Implement `pick_output_root` with the Rust dialog plugin, retain the canonical selected directory in backend state, and return `OutputRootChoice { path }` (null on cancel). Finalize the exit hook, window title, icons, app metadata, and NSIS settings with `offlineInstaller`. Write `client/README.md` covering setup, commands, security boundaries, app-data locations, build/install steps, and the larger installer size from bundling WebView2 offline. Remove dead commands, unused plugins, debug hooks, and abandoned code.
- **Patterns to follow:** KTD8/KTD9; stage contract commands, `OutputRootChoice`, and installer expectations.
- **Test scenarios:**
  - `save_app_settings` persists a picker-returned or already-saved absolute output root and a global concurrency of 1-128, returns the saved `AppSettings`, and immediately updates the shared `RequestGate` limit; relative roots, directories never returned by the picker, and out-of-range values are rejected with field errors and write nothing.
  - `pick_output_root` retains the selected canonical directory and returns `OutputRootChoice { path: "<dir>" }`; cancelling returns `{ path: null }`; a later `save_app_settings` with the retained directory succeeds, while an unapproved path fails.
  - Config test asserts NSIS target, `currentUser` install mode, `offlineInstaller`, CSP string, `withGlobalTauri` false, explicit capability file list, and no fs/shell/updater/HTTP/dialog/opener plugin permissions.
  - Command manifest/capability test asserts every registered command is in the approved stage-contract list, every one has its generated allow permission in `capabilities/default.json` alongside `core:default`, and no debug/administrative command is registered; a removed command cannot be invoked.
  - Production static frontend loads under Tauri with CSP enabled: app shell renders, Once UI styles apply, channels work, and no CSP violation appears in the WebView console.
  - Release build produces `client/src-tauri/target/release/bundle/nsis/*-setup.exe`; installing per-user on a clean offline Windows 10/11 machine with WebView2 absent succeeds using the bundled runtime, launches the app, and completes the Stage 1-4 UI smoke path; uninstalling leaves `Documents\MultiCrawler` outputs intact.
- **Verification:** Cargo checks pass, frontend production export plus Tauri debug and release builds succeed, installer exists and passes the Windows smoke gate, including an offline install case.

## Verification Contract

| Check | Command / gate | Applies |
|---|---|---|
| Formatting | `cargo fmt --manifest-path client/src-tauri/Cargo.toml -- --check` | Every PR |
| Lints | `cargo clippy --manifest-path client/src-tauri/Cargo.toml --all-targets --all-features -- -D warnings` | Every PR |
| Client tests | `cargo test --manifest-path client/src-tauri/Cargo.toml` | Every PR |
| Frontend export prerequisite | Before cargo checks on a fresh client branch, create an untracked `frontend/out/index.html` placeholder so Tauri's `generate_context!` compiles; at stage gates and Tauri builds, replace it with the real `npm.cmd --prefix frontend run build` export | Cargo checks, Tauri builds, gates |
| Tauri debug smoke | `npm.cmd --prefix client run build:debug` after the frontend export exists; launch the debug binary and check the app window | Stage 1-4 gates |
| Release installer | `npm.cmd --prefix client run build`, then install `client/src-tauri/target/release/bundle/nsis/*-setup.exe` per-user | Stage 5 |
| Stage 1 gate on `main` | Start a fixture root run from the UI; verify unique directory, manifest, DB, finalized CSV headers, event stream, and Open folder | Stage 1 |
| Stage 2 gate on `main` | Crawl multi-subdomain fixture, exclude one host, inspect subdomain counts and link queries/CSV files, and verify robots toggle | Stage 2 |
| Stage 3 gate on `main` | Configure pattern set, save/mirror toggles, and JS mode; confirm findings, files queries, and coverage in UI | Stage 3 |
| Stage 4 gate on `main` | Launch two-site batch under app-wide cap, complete verification handshake, pause/resume/cancel, and recover a crash-interrupted run | Stage 4 |
| Stage 5 gate on `main` | Installed NSIS app runs Stage 1-4 smoke on clean Windows with CSP active and leaves no leftover browser processes | Stage 5 |

Tests use `tempfile`-style temporary app-data and output roots; no test touches real user app data or the public internet. DPAPI tests run only on Windows and never replace the user's real credential material.

## Definition of Done

- Every Requirement R1-R20 that depends on orchestration is covered by the units above, and every stage PR merges with the matching stage gate evidence recorded on `main`.
- The stage contract is honored exactly for commands, payload fields, event names/payloads, run directory names, app-data paths, defaults, and lifecycle states; contract changes land on `main` before branch code relies on them.
- `cargo test`, clippy, and fmt pass; the frontend production build embeds cleanly in the Tauri debug and release builds; Stage 5 produces an installable NSIS executable.
- No cookie or imported header value appears in app DB, logs, errors, events, manifests, CSVs, or the WebView; DPAPI canary tests prove it.
- The WebView has only the approved minimal capability surface and a verified CSP; no arbitrary path, shell, fs, or opener plugin access is exposed to JavaScript.
- Abandoned probes, temporary debug commands, unused plugins/dependencies, and dead code are removed before each stage PR is finished; README instructions match the final build commands and app-data locations.
