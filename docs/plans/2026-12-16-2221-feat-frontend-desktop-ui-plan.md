---
title: MultiCrawler Frontend Desktop UI - Plan
type: feat
date: 2026-12-16
artifact_contract: ce-unified-plan/v1
product_contract_source: ce-plan-bootstrap
execution: code
---

# MultiCrawler Frontend Desktop UI - Plan

## Goal Capsule

- **Objective:** A desktop interface that lets one user save sites and flag pattern sets, launch single runs or batches, watch live progress, exclude subdomains, review links, findings, files, logs, and history, and complete the visible-browser verification handshake without leaving the app.
- **Means:** A single hash-routed App Router page exported with `output: 'export'`, Once UI 3.7.0's `ops` theme with local fonts, a typed `MultiCrawlerApi` adapter with Tauri and mock implementations, and one ordered Tauri `Channel` event reducer backed by command queries (KTD1, KTD2, KTD3, KTD4).
- **Authority:** The Product Contract below owns product behavior; this plan's numbered KTDs own implementation mechanism within that behavior; [the stage contract](../architecture/stage-contracts.md) owns commands, events, defaults, fields, and run behavior. When this plan and the stage contract disagree on an interface, the stage contract wins until amended on `main`.
- **Execution profile:** Deep plan, shipped as six stage PRs from `frontend` into `main`: PR1 = Stage 0 through PR6 = Stage 5. Live stage gates wait on the matching `crawler` and `client` stage PRs; branch work starts against the frozen stage contract and the mock adapter.
- **Stop conditions:** Stop and report rather than improvise if Once UI 3.7.0 or Next 16 static export cannot build offline or load under Tauri without violating the security rules, if Tauri production CSP blocks the exported app and cannot be resolved with self-only scripts and Tauri hashes/nonces, or if a contract command/event lacks a field the UI requires.
- **Finishes and ships:** The implementer on the `frontend` branch owns code, tests, static export output, and branch PRs. Stage gates on `main` are completed jointly with the crawler and client PRs.

## Product Contract

### Summary

MultiCrawler gives one person a local Windows desktop tool for crawling several sites at once, collecting internal and external links and flag matches, and keeping every run isolated in its own output directory. This plan covers the desktop interface: site and pattern-set configuration, batch launch, live run monitoring, the Details tab with subdomain exclusion, link and finding viewers, file and log views, verification prompts, and run history.

### Problem Frame

The engine and Tauri core are only useful if the user can configure a crawl without hand-editing files, see which subdomains are being scraped and stop one immediately, notice a site that needs browser verification, and read results across links, flags, files, and logs without digging through directories. Because crawled text is hostile input and the app has no server runtime, the interface must be a static, self-contained client that treats all Tauri responses as data and keeps every live update recoverable from commands.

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

- KTD1. **The frontend is a single hash-routed Next.js 16.5.2 static export served by Tauri, not a multi-route server app.** Pin `next 16.5.2`, `react 19.3.1`, `react-dom 19.3.1`, and the TypeScript version selected by `create-next-app@16.5.2`; `next.config.ts` sets `output: 'export'`, `images: { unoptimized: true }`, and `trailingSlash: true`, with no `cacheComponents`, `partialPrefetching`, server actions, request-time route handlers, middleware/proxy, rewrites, redirects, or dynamic routes. The app has one `/` route and keeps view state in a small hash router (`#/`, `#/sites`, `#/sites/new`, `#/sites/<id>`, `#/batches/<batch_id>`, `#/runs/<run_id>/<tab>`, `#/history`, `#/patterns`, `#/settings`) so reloads reopen the same view under Tauri's static protocol; unknown hashes fall back to `#/`. Stage 0 runs a Tauri dev spike to verify Next 16.5.2 + Turbopack asset loading; if Tauri dev serves assets incorrectly, apply the documented dev-only `assetPrefix` workaround and record it in the PR. (R18, R19; KD9). *Rejected:* filesystem dynamic routes and a local HTTP server; static export cannot prerender unknown run IDs, and a server adds a whole runtime Tauri does not need.
- KTD2. **Once UI 3.7.0 is pinned exactly and initialized from the package's own starter patterns, with local fonts and the `ops` theme preset.** Scaffold with `create-next-app@16.5.2` and `npm install @once-ui-system/core@3.7.0`; do not use `create-once-ui-app` or the stale GitHub starter that targets 2.x. Copy the in-package starter's `src/` patterns, import `@once-ui-system/core/css/styles.css` and `tokens.css` in the root layout, define `once-ui.config.ts` with `defineConfig` and `next/font/local` carrying bundled `.woff2` files, render `ThemeInit` in `<head>`, and wrap the app in a client `Providers` tree: `LayoutProvider` from `@once-ui-system/core/next`, `ThemeProvider`, `DataThemeProvider`, `ToastProvider`, and `IconProvider`. Use `themePreset("ops", ...)` for a dark, compact operations surface with one brand accent (`solid: "color"` primary buttons) and 3.x component names only. Do not deep-import components; use documented root/subpath entry points. `@once-ui-system/core` is pinned because it shipped nine releases in the three weeks before this plan; if 3.7.0 fails the Stage 0 smoke on a regression, drop to 3.6.1 in a contract-noted PR rather than floating a caret range. (R18, R19). *Rejected:* `next/font/google` (Next 16 builds fail when Google Fonts is unreachable), Tailwind-first layout (unnecessary with Once UI CSS Modules), and Once UI 2.x templates.
- KTD3. **Every backend interaction goes through one typed `MultiCrawlerApi` interface with `TauriApi` and `MockApi` implementations.** `frontend/src/lib/ipc/types.ts` mirrors the stage contract's `DTO Reference (v1)` tables and `AppEvent` union field-for-field using the exact snake_case names (the client declares `rename_all = "snake_case"` on commands and serializes DTOs with snake_case fields, so no field-name translation happens in the adapter); `tauri-api.ts` is the only module that imports `invoke` and `Channel` from `@tauri-apps/api/core`, and `mock-api.ts` implements deterministic in-memory fixtures with controllable event emissions for browser development and tests. Components receive the API through a provider and never call Tauri directly. `TauriApi.subscribeEvents` creates one `Channel<AppEvent>`, handles ordered messages, and re-subscribes after reload; command wrappers pass only IDs, validated form values, and whitelisted subpaths. DTOs are plain JSON data; raw HTML and secrets never cross the boundary. (R18, R11). *Rejected:* calling `invoke` inside components, adding a camelCase/snake_case translation layer, and relying on a separate browser mock server; each makes stage tests and contract drift harder to control.
- KTD4. **One app store reduces commands and channel events; events are hints and commands are authoritative.** A reducer-based store behind React context holds saved sites, pattern sets, runs, active batches, per-run detail caches, paginated tables, and transient UI flags. The store tracks the highest applied per-run event `seq` and discards stale run-scoped events; `run_state_changed` updates state and pause reason, `run_progress` patches counters at most per animation frame, `run_data_changed` marks affected caches stale and refetches the visible tab with debounce, `verification_required` adds a challenge-queue entry, `verification_resolved` resolves it, `run_finished` updates summaries and history, and `batch_progress` updates the batch header. Every view fetches its authoritative snapshot on mount and on resubscribe: `get_run` restores progress and `pending_verification`, `get_batch` restores batch counts and member runs, `list_run_logs` pages older log entries, and log events arrive as batched `entries` kept in a bounded ring. (R14, R18). *Rejected:* mirroring all crawl state from events and holding an unbounded log array; both break on reload and grow without bound.
- KTD5. **The UI is organized as an operations shell with a hash route per task, a persistent recovery/verification surface, and explicit consequence copy on destructive controls.** The shell has a left navigation rail (Dashboard, Sites, Pattern Sets, History, Settings), a top status area showing active-batch shortcuts and a persistent verification alert with pending count that opens the shell-level verification drawer, a recovery banner above the routed view whenever interrupted runs exist, and a main view. Run Details uses tabs (`overview`, `subdomains`, `links`, `findings`, `files`, `log`) encoded in the hash. Site configuration is grouped into Crawl, Rendering, Outputs, and Session sections; each field shows defaults and bounds inline, and server validation errors map back to the field that caused them. Scope text and duplicate-domain checks read the backend-computed `registrable_domain` from site and run summaries; the frontend never parses the Public Suffix List. The Exclude subdomain confirmation states that exclusion is exact-host and permanent for the run, queued work stops, collected link evidence moves to `excluded.csv`, committed files remain and are labeled excluded, any open verification window for that host closes, and there is no re-include. Root host rows show no Exclude button. Paused runs show their `pause_reason`: "Paused by you", "Paused when app closed", or "Paused: storage error" with the failing path, error summary, and guidance to fix it before resuming. Batch launch lists every preflight error per row and blocks Start until fixed. Status tags always pair color with a text label. Window layout rules: the app window has a minimum size of 1024x700 coordinated with the client config; below 1180 px the rail collapses to a compact icon rail with tooltips; wide tables scroll horizontally inside a container with sticky headers; long URLs and hostnames wrap or truncate with accessible full text; dialogs cap their height and scroll internally. (R3, R4, R6, R18, R20; KD1, KD7). *Rejected:* hiding advanced defaults behind unlabelled toggles, parsing PSL rules in TypeScript, and enabling Exclude on the root host; each invites irreversible surprises or scope disagreement.
- KTD6. **Verification is user-driven from a shell-level drawer and run banners, never opened from an event handler, and survives reloads.** The queue is built from `verification_required` events and rebuilt on mount/resubscribe from each run's `pending_verification` in `get_run`; the top-status alert shows the pending count from any route, opens the drawer, and focus returns to the alert when it closes. Each row shows host, origin, attempt (1 or 2), and reason, and offers **Open browser and verify** (`beginVerification`), **I've finished** (`completeVerification`), **Skip this host** (`skipVerification`), **Pause** (`pauseRun`), and **Cancel run**. Opening requires an explicit click, and the UI states that a separate browser window will appear and may be used for login or verification. While the browser is open, the action area switches to "Waiting for you to finish"; outcomes are `resumed`, `browser_only`, `blocked`, `skipped`, and `failed`. A `failed` outcome clears the waiting state, shows an inline error on the row and banner, leaves the attempt count unchanged, and keeps retry/open, Skip, Pause, and Cancel available. Paused runs keep a pending-verification badge without incrementing attempts. When a site has `browser_fallback_enabled` off, challenged URLs are skipped as `blocked_challenge` without entering the queue, and the run view explains that browser fallback is disabled for the site. Excluding a host clears its queue row and banner, and batch siblings keep running. (R10, R14, R18; KD2). *Rejected:* auto-opening a browser on `verification_required`, putting verification controls only inside a transient toast, and deriving the queue from events alone; all lose actions or user control.
- KTD7. **All crawled content is rendered as plain text; the frontend never injects markup, remote assets, or opens crawl-derived URLs.** URLs, titles, anchor text, snippets, log lines, error strings, and file names render as React text nodes; the app never uses `dangerouslySetInnerHTML`, `innerHTML`, `eval`, or a WebView preview of crawled HTML. Crawl-derived URLs and values are non-clickable text and are never opened in a browser from the UI; no backend URL-opening command is assumed. No remote scripts, fonts, styles, or images are loaded by the UI. Imported Cookie headers live in a password-type field that is cleared after save and never prefilled; the UI receives only `cookie_header_present`, `cookie_header_length`, and `profile_exists` from `get_session_status`. Clipboard actions copy exact displayed text after a user click. The production WebView may invoke only stage-contract commands and has no fs, shell, or HTTP plugin permissions; Stage 5 verifies that capability boundary and runs adversarial fixtures inside the installed WebView under the production CSP. (R11, R18, R19; KD2). *Rejected:* a rich HTML preview pane, rendering log HTML, and clickable crawled URLs via `window.open`; each turns attacker-controlled content into WebView or navigation risk.
- KTD8. **Testing and quality gates use Vitest, React Testing Library, jsdom, and a browser-runnable mock adapter; `next build` must succeed offline.** Pin `vitest 5.1.2`, `jsdom`, and `@testing-library/react 16.3.3` as dev dependencies. Component and reducer tests drive `MockApi` fixtures for every stage view, including event sequences, exclusion races, verification outcomes, pause/resume, and error paths; a contract-parity test compares the TypeScript DTO fixtures with the stage contract's DTO field lists; a small adapter test covers `TauriApi` mapping with Tauri's mocks. Next 16 removed `next lint`, so `npm run lint` calls ESLint CLI directly; `npm run typecheck` runs `tsc --noEmit`; `npm run build` emits `frontend/out`; and `npm run check:export` (`node scripts/check-export.mjs`) scans every exported HTML, CSS, and JS file for any remote `http(s)` URL reference (scripts, styles, fonts, images, `srcset`, CSS `url()`, media, fetch/XHR targets) and for missing local assets. jsdom tests cover DOM and ARIA behavior only; real keyboard focus order, dialog focus traps, computed contrast in the `ops` theme, and reduced-motion behavior are checked manually in the installed Tauri/WebView2 app at Stage 5, alongside adversarial fixtures run under the production CSP. Stage 1-4 gates use `npm.cmd --prefix client run build:debug` after the frontend build; Stage 5 uses the installed NSIS app. (R18, R19). *Rejected:* Playwright E2E against a mock web server as a gate requirement; the real integration surface is Tauri IPC and the app window, tested at the stage gates.

### High-Level Technical Design

```mermaid
flowchart TB
  Shell[Operations shell + hash router]
  Views[Dashboard / Site editor / Batch overview / Run detail tabs / Pattern sets / History / Settings]
  Store[AppStore reducer + query cache]
  Api[MultiCrawlerApi interface]
  TauriApi[TauriApi: invoke + Channel]
  MockApi[MockApi: deterministic fixtures]
  Shell --> Views
  Views --> Store
  Store --> Api
  Api --> TauriApi
  Api -. browser dev and tests .-> MockApi
  TauriApi -->|AppEvent stream| Api
  Api -->|typed reducer actions| Store
```

```mermaid
sequenceDiagram
  participant View as Run Detail view
  participant Store as AppStore
  participant Api as MultiCrawlerApi
  participant Core as Tauri core
  View->>Store: select run and subdomains tab
  Store->>Api: subscribeEvents(handler) + listRunSubdomains(runId)
  Api->>Core: subscribe_events(channel) + invoke list_run_subdomains
  Core-->>Api: subdomain records
  Api-->>Store: cache updated
  Core-->>Api: run_progress / run_state_changed / verification_required
  Api-->>Store: coalesced reducer actions
  Store-->>View: selectors re-render affected regions
  View->>Api: excludeSubdomain(runId, host) after confirmation
  Api->>Core: invoke exclude_subdomain
  Core-->>Api: updated host record
  Core-->>Api: run_data_changed event
  Api-->>Store: returned host row + data-change action
  Store->>Api: refetch subdomains and visible links (debounced)
```

```mermaid
stateDiagram-v2
  [*] --> Dashboard
  Dashboard --> SiteEditor: new or edit site
  Dashboard --> BatchComposer: select sites
  Dashboard --> BatchOverview: active batch shortcut
  Dashboard --> History: view history
  Dashboard --> RunDetail: open run
  SiteEditor --> Dashboard: save
  SiteEditor --> RunDetail: start run
  BatchComposer --> BatchOverview: batch started
  BatchOverview --> RunDetail: open child run
  BatchOverview --> Dashboard: back
  History --> RunDetail: open run
  RunDetail --> RunDetail: switch tab
  RunDetail --> Dashboard: back
  Dashboard --> PatternSets: manage patterns
  Dashboard --> Settings: app settings
```

### Risks & Dependencies

| Risk | Effect | Mitigation / decision |
|---|---|---|
| Once UI 3.7.0 was released on plan day and the package moves quickly | A regression or API rename breaks the app mid-stage | Pin exact 3.7.0, scaffold from the in-package starter, smoke-test in Stage 0, and allow only a recorded fallback to 3.6.1 if needed. |
| Next 16.5.2 + Turbopack dev assets do not load inside Tauri without configuration | Blank or unstyled app in `tauri dev` | Stage 0 spike; apply documented dev-only `assetPrefix` if required; production export uses relative paths verified at the gate. |
| CSP vs Next.js inline bootstrap and Once UI `ThemeInit` | Production Tauri window fails to hydrate | Keep all scripts self-hosted, avoid extra inline script injection, test against client's CSP in Stage 0 and Stage 5, use Tauri hash/nonce mechanism; never enable `unsafe-eval` or remote scripts. |
| `next/font/google` or any remote asset in the build | Offline or packaged build fails or violates CSP | KTD2 local fonts and KTD7 no remote assets; test scans exported `out/` for remote URLs. |
| Event bursts or reloads leave stale UI | Counters drift or a challenge prompt disappears | Coalesced events plus resync via commands on mount/resubscribe; command responses replace event-derived state. |
| Crawled HTML/JS used to attack the WebView | Script execution or data exfiltration through the app | Plain-text rendering only, no HTML preview, strict TS and adapter boundary; XSS regression fixtures at Stage 5. |
| Mock adapter diverges from Tauri commands | Tests pass while the app fails at stage gate | Single shared DTO types, adapter contract tests, real Tauri debug-build smoke at every stage gate. |

### Sources

- Stage contract: [docs/architecture/stage-contracts.md](../architecture/stage-contracts.md).
- Next.js 16.5.2 static export guide and v16 upgrade notes (removed `next lint`, Turbopack default, unsupported server features, `images.unoptimized`).
- Once UI 3.7.0 docs and package metadata: `@once-ui-system/core@3.7.0`, `defineConfig`, adapter providers, `themePreset("ops")`, in-package starter, local font requirement, component renames in 3.x.
- Tauri v2 docs: calling frontend via `Channel`, commands/state, Next.js guide staleness note, CSP behavior.
- Vitest 5.1.2, `@testing-library/react 16.3.3`, jsdom, `@tauri-apps/api` mocks.
- Research dossiers used for this plan: `framework-docs.md`, `best-practices.md`, and `spec-flow.md` (planning scratch, not shipped).

## Implementation Units

**PR1 — Stage 0: Foundation**

Waits on: none for branch work; the Stage 0 gate runs after the `crawler` and `client` Stage 0 PRs merge.

### U1. Next.js + Once UI static shell, theme, API adapter, and mock fixtures

- **Goal:** Stand up the static-export app with Once UI 3.7.0, local fonts, the `ops` theme, the operations shell, hash routing, the typed `MultiCrawlerApi` with Tauri and mock implementations, and the Vitest/RTL harness.
- **Requirements:** R18, R19; KTD1, KTD2, KTD3, KTD4, KTD7, KTD8.
- **Dependencies:** None.
- **Files:** `frontend/package.json`, `frontend/next.config.ts`, `frontend/tsconfig.json`, `frontend/eslint.config.*`, `frontend/once-ui.config.ts`, `frontend/src/app/layout.tsx`, `frontend/src/app/page.tsx`, `frontend/src/fonts/` (bundled `.woff2` files), `frontend/src/components/providers.tsx`, `frontend/src/components/app-shell.tsx`, `frontend/src/lib/ipc/types.ts`, `frontend/src/lib/ipc/api.ts`, `frontend/src/lib/ipc/tauri-api.ts`, `frontend/src/lib/ipc/mock-api.ts`, `frontend/src/lib/store/app-store.tsx`, `frontend/src/lib/routing/hash-route.ts`, `frontend/vitest.config.ts`, `frontend/scripts/check-export.mjs`, `frontend/tests/setup.ts`, `frontend/tests/api-adapter.test.ts`, `frontend/tests/app-shell.test.tsx`, `frontend/tests/contract-types.test.ts`.
- **Approach:** Scaffold with `create-next-app@16.5.2` and install the pinned dependencies from KTD1/KTD2/KTD8. Copy the in-package Once UI starter's provider/layout/config patterns, replace remote fonts with local font files, and configure the `ops` theme preset with one accent color. Apply the static export config, build the single-route shell with the hash routes from KTD1 and placeholder views, define every DTO and `MultiCrawlerApi` method from the stage contract's `DTO Reference (v1)`, and implement `MockApi` with deterministic fixture sites/runs/events plus `TauriApi` using `invoke`/`Channel`. Run the Tauri dev asset-loading spike; if dev assets fail, add the documented dev-only `assetPrefix` to `next.config.ts`. Add `scripts/check-export.mjs` and the `check:export` npm script to scan every exported HTML, CSS, and JS file for remote `http(s)` references and missing local assets after each build.
- **Patterns to follow:** KTD1/KTD2/KTD3; stage contract commands/events; in-package Once UI starter `ai/starters/app/`.
- **Test scenarios:**
  - `next build` emits `out/index.html` with linked JS/CSS assets, and `check:export` passes: no remote `http(s)` URL in any exported HTML, CSS, or JS file (scripts, styles, fonts, images, `srcset`, CSS `url()`, media, fetch/XHR targets), no `fonts.googleapis.com`, and every referenced local asset exists.
  - The contract-parity test reads the stage contract's `DTO Reference (v1)` tables and fails if any TypeScript DTO fixture has a missing or extra field relative to its contract object.
  - The app shell renders the navigation rail and display-only Once UI components with the theme class applied; no component imports Tauri APIs except `tauri-api.ts`.
  - `MockApi` implements every command used by the shell, returns typed fixtures, and emits deterministic `AppEvent` sequences through its subscription.
  - `TauriApi` passes the exact contract command names and snake_case argument/field names to `invoke` and forwards channel payloads to the supplied handler in order; resubscribing replaces the previous handler.
  - Hash routing parses `#/runs/<id>/links` into run ID and tab, resolves `#/history`, `#/sites`, `#/batches/<id>`, `#/patterns`, and `#/settings` to their views, falls back to Dashboard for unknown hashes, and updates the hash on navigation.
  - An XSS fixture string in mock data renders as literal text in the shell, not executable markup.
- **Verification:** Typecheck, lint, tests, and static export pass; the frontend exports and the Tauri debug build can load the shell once the Stage 0 client PR is merged.

**PR2 — Stage 1: Single-page run**

Waits on: PR1 (merge order); `crawler` PR2 and `client` PR2 merge before the Stage 1 gate.

### U2. Site editor, single-run launcher, live run overview, log tail, and resync

- **Goal:** Let the user save and manage sites, configure basic crawl limits, start one run, follow live progress and logs, and open the run folder.
- **Requirements:** R1, R2, R5, R13, R14, R18, R20; KTD3, KTD4, KTD5, KTD6, KTD7.
- **Dependencies:** U1.
- **Files:** `frontend/src/features/sites/SiteList.tsx`, `frontend/src/features/sites/SiteEditor.tsx`, `frontend/src/features/sites/DeleteSiteDialog.tsx`, `frontend/src/features/sites/crawl-fields.ts`, `frontend/src/features/runs/RunLauncher.tsx`, `frontend/src/features/runs/RunOverview.tsx`, `frontend/src/features/logs/LogPanel.tsx`, `frontend/src/lib/store/event-reducer.ts`, `frontend/src/lib/ipc/validation.ts`, `frontend/tests/site-editor.test.tsx`, `frontend/tests/run-launcher.test.tsx`, `frontend/tests/event-reducer.test.ts`, `frontend/tests/log-panel.test.tsx`.
- **Approach:** Build the site list and editor for URL, per-site concurrency, request delay, maximum depth, maximum pages, and URL include/exclude patterns, with bounds and helper text matching the stage contract. Show the published scope sentence after save ("crawls the registrable domain and all subdomains; the root host cannot be excluded"). Start a run from the edited site: Start first validates and saves any dirty fields through `saveSite`, then calls `startRun` for the saved site and navigates to `#/runs/<id>/overview`; if validation, save, or start fails, the editor stays open with inline errors and no phantom run is created. Site rows offer Delete with a confirmation naming the site; a backend rejection because a non-terminal run uses the site is shown in the dialog. Implement the app store event reducer and query resync for `run_state_changed`, `run_progress`, batched `run_log` entries, and `run_finished`, discarding run-scoped events whose `seq` is not newer than the highest applied for that run. Show counters, state tag, output path, snapshot summary, and Open folder actions for root and logs. The bounded log panel follows new lines by default, suspends auto-scroll when the user scrolls away from the bottom while showing a "Jump to latest" control with new-line count, preserves scroll position when older pages prepend, and pages older lines through `list_run_logs` cursors. Handle loading, empty, disabled, validation, and command error states with inline messages or toasts.
- **Patterns to follow:** KTD4/KTD5; stage contract config table and Stage 1 commands.
- **Test scenarios:**
  - Site editor shows contract defaults for a new site (4 per site, 0 ms delay, depth 5, 10,000 pages, empty patterns) and displays field errors returned by the backend next to the matching field without losing user input.
  - Invalid URL, concurrency outside 1-32, negative delay, and depth/page bounds disable or reject submission with specific messages; a valid save shows the site in the list and the scope sentence.
  - Editing a saved site's depth field and clicking Start without pressing Save first calls `saveSite` with the dirty values and then `startRun` for that site; if `saveSite` returns a validation error, `startRun` is not called, the editor stays open, and the error appears on the matching field.
  - Deleting a saved site asks for confirmation naming the site, calls `deleteSite` only on confirm, and shows a backend active-run rejection without removing the row.
  - Starting a run disables the button while pending, navigates to `#/runs/<id>/overview` on success, and surfaces a command error without creating a phantom run on failure.
  - Reducer applies queued → running → completed transitions, updates progress counters, appends batched log entries in order, and discards a `run_progress` event whose `seq` is not greater than the last applied `seq` for that run.
  - Reloading/re-mounting a run view resubscribes and calls `getRun` and `listRunLogs`; a missed event is repaired by the command snapshots.
  - Log panel keeps a bounded buffer, renders log text literally, follows new lines while the user is at the bottom, stops auto-scrolling when the user scrolls up, preserves the visible position when `listRunLogs` prepends older entries, and shows "Jump to latest" with the pending new-line count.
  - Open folder calls `openRunFolder` with no subpath for the root and `logs` for the logs action; missing-folder errors show a toast.
- **Verification:** Tests, typecheck, lint, and static build pass; Tauri debug smoke starts a fixture run from the UI and sees live completion.

**PR3 — Stage 2: Recursive crawl and subdomain exclusion**

Waits on: PR2 (merge order); `crawler` PR3 and `client` PR3 merge before the Stage 2 gate.

### U3. Run Details shell, subdomain table, exclusion dialog, and cancel control

- **Goal:** Add the tabbed Run Details view with active and excluded subdomain tables, a consequence-rich Exclude confirmation, live count updates, and run cancellation.
- **Requirements:** R3, R4, R14, R18; KTD4, KTD5; KD1.
- **Dependencies:** U2.
- **Files:** `frontend/src/features/runs/RunDetail.tsx`, `frontend/src/features/runs/RunTabs.tsx`, `frontend/src/features/runs/SubdomainsTab.tsx`, `frontend/src/features/runs/ExcludeSubdomainDialog.tsx`, `frontend/src/features/runs/CancelRunDialog.tsx`, `frontend/src/lib/store/event-reducer.ts`, `frontend/tests/subdomains-tab.test.tsx`, `frontend/tests/exclude-dialog.test.tsx`, `frontend/tests/run-cancel.test.tsx`.
- **Approach:** Extend the hash route to `#/runs/<run_id>/<overview|subdomains|links|findings|files|log>` with accessible tabs. SubdomainsTab loads `listRunSubdomains`, shows active hosts with discovered/crawled counts and an Exclude button for non-root rows, and a separate Excluded section with excluded timestamps and counts. The confirmation dialog carries the KTD5 copy including that any open verification window for that host closes, requires explicit confirm, calls `excludeSubdomain`, applies the returned row immediately, clears that host's verification queue row and banner from the store, and lets `run_data_changed` trigger a debounced refetch. Root rows render a "Root host" tag and no Exclude button. Terminal runs disable Exclude and Cancel controls; cancel uses a confirmation stating partial results are kept and the run cannot be resumed. Surface command errors via toast and keep dialogs open only while pending.
- **Patterns to follow:** KTD4/KTD5; stage contract subdomain and exclusion rules.
- **Test scenarios:**
  - Hash `#/runs/abc/subdomains` opens the Subdomains tab; switching tabs updates the hash; unknown tab falls back to Overview.
  - Active rows show counts and Exclude buttons; the root row shows the root tag and no Exclude button; excluded rows appear in the Excluded section, not the active table.
  - Clicking Exclude opens a dialog containing exact-host, permanent-for-run, queued-work-stops, evidence-moves-to-excluded, committed-files-kept, open-verification-window-closes, and no-re-include statements; Cancel makes no API call; Confirm calls `excludeSubdomain` once and disables the button while pending.
  - After a successful exclusion, the row moves to Excluded immediately; a subsequent `run_data_changed` event refreshes both sections; a failed command keeps the row active and shows the backend message.
  - Excluding a host that has a pending verification entry removes that host's queue row and run banner while leaving verification entries for other hosts untouched.
  - Cancel run opens the confirmation, calls `cancelRun` on confirm, updates the state tag, disables controls, and shows a message when the backend rejects a terminal run.
  - Empty subdomain data shows an explanatory empty state rather than an empty table; very long hostnames truncate with accessible full text.
- **Verification:** Component tests pass with MockApi fixtures and event sequences; the Stage 2 Tauri smoke excludes a fixture subdomain mid-run and sees counts update.

### U4. Links explorer and crawl-scope/robots settings

- **Goal:** Add paginated internal/external/excluded link tables and finish the crawl settings with scope explanation and the default-off robots toggle.
- **Requirements:** R1, R2, R6, R8, R17, R18; KTD4, KTD5; KD7.
- **Dependencies:** U3.
- **Files:** `frontend/src/features/runs/LinksTab.tsx`, `frontend/src/features/runs/LinkClassificationTabs.tsx`, `frontend/src/features/sites/CrawlSettingsSection.tsx`, `frontend/src/features/runs/OverviewWarnings.tsx`, `frontend/tests/links-tab.test.tsx`, `frontend/tests/crawl-settings.test.tsx`.
- **Approach:** Implement the Links tab with sub-tabs for Internal, External, and Excluded, backed by `listRunLinks` cursor pagination and debounced search over source, target, and anchor text. Columns show source URL, target URL, anchor text, kind (`link` or `redirect`), and source depth; excluded adds exclusion reason. External and excluded sub-tabs include the contract explanation (external links are recorded only and never fetched; excluded rows include edges from or to excluded hosts). The site editor Crawl section adds the scope explanation built from the backend-computed `registrable_domain` in the saved-site summary (no PSL parsing in TypeScript), URL include/exclude pattern helper text (exclude wins; Rust regex), and the robots.txt toggle defaulting off with copy that it makes no robots request when off and honors rules plus Crawl-delay when on. Run Overview surfaces effective robots/scope settings from the snapshot and banner-style warnings from manifest counts (robots skips, challenge blocks, patterns); terminal empty states explain when zero links exist because of filters.
- **Patterns to follow:** KTD4/KTD5; stage contract link columns/classification and robots rules.
- **Test scenarios:**
  - Internal, External, and Excluded sub-tabs request the matching classification; rows display exact columns; a `redirect` row shows an empty anchor cell with an em dash and accessible label.
  - Search updates results after debounce; next page sends the previous cursor and appends rows; a new classification resets cursor and rows; loading and end-of-list states are shown.
  - A `run_data_changed` with `kinds` containing `links` refetches the visible tab after debounce; an event for another run does not.
  - A new site form shows the robots toggle off with the "no robots.txt request" explanation; turning it on shows the compliant-mode explanation and saves the updated value; the snapshot summary displays the saved choice.
  - Excluded link rows show the matching `exclusion_reason` text and empty-state copy explains how exclusions affect the files.
  - Scope copy for a saved site uses the `registrable_domain` returned by the backend, including a private suffix such as `foo.github.io`, and the component never loads a PSL library or recomputes the domain from URL labels.
- **Verification:** Component tests pass; the Stage 2 Tauri smoke shows all three link tabs matching the fixture CSVs and toggles robots on a saved site.

**PR4 — Stage 3: Discovery outputs**

Waits on: PR3 (merge order); `crawler` PR4 and `client` PR4 merge before the Stage 3 gate.

### U5. Pattern set library and editor

- **Goal:** Let the user create, edit, validate, and delete reusable named literal/regex pattern sets.
- **Requirements:** R15, R20; KTD3, KTD5, KTD7; KD5.
- **Dependencies:** U4.
- **Files:** `frontend/src/features/patterns/PatternSetList.tsx`, `frontend/src/features/patterns/PatternSetEditor.tsx`, `frontend/src/features/patterns/PatternRow.tsx`, `frontend/src/features/sites/PatternSetSelector.tsx`, `frontend/tests/pattern-sets.test.tsx`.
- **Approach:** Add the Pattern Sets area to the shell and hash route `#/patterns`. The editor supports a set name and a list of patterns with `kind` (`literal`/`regex`), pattern text, and a `case_sensitive` toggle shown only on literal rows. Regex rows hide the toggle, always send `case_sensitive: false`, and show helper text that regex case sensitivity is written inline with `(?i)`; shared helper copy documents Rust regex syntax (linear-time, no look-around or backreferences). Save calls `savePatternSet`; compiler errors from the backend are shown next to the offending pattern row. Delete requires confirmation and shows the backend message when a set is still referenced by a saved site. The site editor gains multi-select pattern-set chips from `listPatternSets`, showing that edits affect future runs only. All pattern text renders literally; no client-side regex execution.
- **Patterns to follow:** KTD3/KTD5/KTD7; stage contract pattern rules.
- **Test scenarios:**
  - Creating a set with literal and regex rows calls `savePatternSet` with exact fields and displays the saved set; the literal row's `case_sensitive` choice is sent, the regex row renders no case toggle, sends `case_sensitive: false`, and shows the inline-flag hint; cancelling returns to the list without a call.
  - A backend field error for look-around `(?=x)` attaches to the right pattern row, marks it invalid, and keeps the form unsaved; fixing it clears the error on next save.
  - Empty set name, zero patterns, empty pattern text, and duplicate pattern rows are rejected with local validation messages before calling the API.
  - Deleting an unreferenced set succeeds after confirmation; deleting a referenced set shows the backend error and leaves the row in place.
  - Site editor selection saves `pattern_set_ids` and the saved site summary lists selected set names; editing the set afterward does not change a run's displayed snapshot in Run Overview.
  - Pattern strings containing HTML/script-like text render literally in lists, editors, and error messages.
- **Verification:** Tests pass with MockApi; the Stage 3 Tauri smoke saves a valid set and sees it rejected when referenced for deletion.

### U6. Findings viewer, output toggles, JS mode, and Files tab

- **Goal:** Make flag matches and scan coverage readable, expose output and JS rendering controls, and add the Files tab for saved and mirrored trees.
- **Requirements:** R7, R15, R16, R17, R18, R20; KTD4, KTD5, KTD7; KD4, KD5, KD6.
- **Dependencies:** U5.
- **Files:** `frontend/src/features/runs/FindingsTab.tsx`, `frontend/src/features/runs/FindingRow.tsx`, `frontend/src/features/runs/ScanCoverageBanner.tsx`, `frontend/src/features/runs/FilesTab.tsx`, `frontend/src/features/sites/OutputSettingsSection.tsx`, `frontend/src/features/sites/RenderingSettingsSection.tsx`, `frontend/tests/findings-tab.test.tsx`, `frontend/tests/files-tab.test.tsx`, `frontend/tests/output-settings.test.tsx`.
- **Approach:** Findings tab loads `listRunMatches` with pattern-set filter, search, and cursor pagination; each row shows pattern set, pattern, URL, matched text, context snippet, and kind, all as plain text. A top coverage banner reads run scan counts (scanned, partial, non-text skipped, failed, matches truncated) and explicitly warns when coverage is partial; an empty findings state distinguishes "scanned nothing matching" from "little or nothing scanned". Site editor Outputs section adds independent `save_raw_responses` and `mirror_site` switches with help copy: raw saves bodies only without headers; mirror saves pages/assets under URL-path folders and does not rewrite links; using both duplicates storage. Rendering section adds `js_mode` (`auto`, `never`, `always`) with helper text describing auto shell detection and blocked out-of-scope requests. Files tab lists `saved/` and `mirror/` entries from `listRunFiles` with directory navigation, sizes, and excluded labels, and offers Open folder for `saved`/`mirror` only when enabled; no file contents are rendered in the WebView.
- **Patterns to follow:** KTD4/KTD5/KTD7; stage contract matches/coverage and file rules.
- **Test scenarios:**
  - Findings tab requests the selected pattern-set filter and search, renders pattern, URL, match, and context as text, and paginates with stable cursors; a script-tag payload in a match renders as literal text.
  - Coverage banner shows exact scanned/partial/non-text counts; partial coverage plus zero matches displays the warning empty state; full coverage plus zero matches says all scanned pages were checked.
  - A `run_data_changed` with `matches` refetches the visible Findings tab; excluded-host matches never appear in fixtures.
  - Output toggles default off, save independently, and show explicit help text; both on shows the duplicate-storage note; `js_mode` defaults to `auto` and shows all three options with explanations.
  - Files tab navigates into `saved` and `mirror`, lists sizes and excluded labels, handles a missing folder with a clear state, calls `openRunFolder` with `saved`/`mirror` subpaths only when the corresponding folder exists, and never displays file contents.
- **Verification:** Tests pass; the Stage 3 Tauri smoke configures patterns/save/mirror/JS mode, views findings with coverage, and browses files.

**PR5 — Stage 4: Sessions, concurrency, and resume**

Waits on: PR4 (merge order); `crawler` PR5 and `client` PR5 merge before the Stage 4 gate.

### U7. Session settings, cookie import, and verification handshake UI

- **Goal:** Let the user manage site sessions securely and guide challenged runs through the visible-browser verification flow.
- **Requirements:** R9, R10, R11, R18; KTD4, KTD5, KTD6, KTD7; KD2.
- **Dependencies:** U6.
- **Files:** `frontend/src/features/sessions/SessionSettingsSection.tsx`, `frontend/src/features/sessions/CookieImportField.tsx`, `frontend/src/features/verification/VerificationAlert.tsx`, `frontend/src/features/verification/VerificationQueue.tsx`, `frontend/src/features/verification/VerificationDialog.tsx`, `frontend/src/features/runs/VerificationBanner.tsx`, `frontend/src/lib/store/event-reducer.ts`, `frontend/tests/session-settings.test.tsx`, `frontend/tests/verification-ui.test.tsx`.
- **Approach:** Add the session section to the site editor: browser fallback toggle with copy explaining that a dedicated browser profile is kept per site, that a visible window opens only after the user asks, and that turning fallback off skips challenged URLs as `blocked_challenge`; a Cookie header import field of type password; and no stored value is ever prefilled. `getSessionStatus` returns `cookie_header_present`, `cookie_header_length`, and `profile_exists`, driving "Stored (N characters)" / "No imported cookie" states with Replace, Save, and Clear actions. Validation errors from `setCookieHeader` render as text; after save the field clears. Build the shell-level verification drawer and pending-count alert, run-level banners, and verification state driven by `verification_required`/`verification_resolved` plus `getRun.pending_verification` on mount and resubscribe. The queue shows host, origin, attempt, reason, and buttons Open browser and verify, I've finished, Skip this host, Pause, and Cancel run, with busy states, inline errors, and clear copy that a separate browser window opens and the user can log in or verify there. Outcomes `resumed`, `browser_only`, `blocked`, `skipped`, and `failed` update the row and run view; `failed` shows an inline error, keeps attempt count unchanged, and leaves retry/open, Skip, Pause, and Cancel available; paused runs keep pending badges. Opening the drawer from the top alert works on any route, and focus returns to the alert on close. Never call `beginVerification` automatically from an event handler.
- **Patterns to follow:** KTD6/KTD7; stage contract session and challenge rules.
- **Test scenarios:**
  - Session settings shows browser fallback on by default and explains the disabled behavior; cookie field starts empty even when status reports `cookie_header_present: true` and `cookie_header_length > 0`; saving calls `setCookieHeader`, clears the input, and refreshes status; clearing calls `clearCookieHeader` after confirmation.
  - Header values with CR/LF/control characters show the backend validation message and do not appear in console logs or toast text.
  - A `verification_required` event adds a queue entry and banner with host, origin, attempt, and reason without invoking `beginVerification`.
  - Re-mounting or reloading with a run whose `getRun` returns `pending_verification` rebuilds the queue row, top-alert count, and banner; opening the drawer from Settings works, traps focus, and restores focus to the alert on close.
  - Clicking Open browser calls `beginVerification` once, shows a waiting state, and keeps I've finished enabled; I've finished calls `completeVerification`; Skip calls `skipVerification`; Pause calls `pauseRun`; Cancel calls `cancelRun` after confirmation.
  - `verification_resolved` outcomes `resumed`, `browser_only`, `blocked`, `skipped`, and `failed` update or clear the entry with the matching status text; `failed` shows an inline error and keeps Open, I've finished, Skip, Pause, and Cancel available without incrementing attempts.
  - Pausing while awaiting verification keeps the pending badge and `pending_verification` without incrementing attempts; a run whose site has `browser_fallback_enabled` off never opens a queue entry and its run view explains that challenged URLs were skipped as blocked because browser fallback is disabled.
  - Other running sites remain interactive and show progress while one run is awaiting verification.
- **Verification:** Component and reducer tests pass; the Stage 4 Tauri smoke completes the fixture challenge handshake from the shell-level queue.

### U8. Batch composer, app-wide concurrency controls, history, and resume/cancel controls

- **Goal:** Launch several independent sites together under one app-wide cap, control run lifecycles from the UI, and recover or review runs from history.
- **Requirements:** R12, R13, R14, R18, R20; KTD4, KTD5; KD3, KD9.
- **Dependencies:** U7.
- **Files:** `frontend/src/features/batches/BatchComposer.tsx`, `frontend/src/features/batches/GlobalConcurrencyField.tsx`, `frontend/src/features/batches/BatchOverview.tsx`, `frontend/src/features/batches/BatchHeader.tsx`, `frontend/src/features/runs/RunControls.tsx`, `frontend/src/features/history/HistoryView.tsx`, `frontend/src/components/RecoveryBanner.tsx`, `frontend/src/features/dashboard/Dashboard.tsx`, `frontend/tests/batch-composer.test.tsx`, `frontend/tests/batch-overview.test.tsx`, `frontend/tests/run-controls.test.tsx`, `frontend/tests/history.test.tsx`.
- **Approach:** Add the Dashboard with saved-site multi-select and a Batch Composer: selected sites list, duplicate-domain warning computed from each saved-site summary's backend `registrable_domain`, active-domain warning from `listRuns`, app-wide concurrency field (default from settings, 1-128), and read-only default output root (no per-batch root override UI in v1). Start is blocked client-side for obvious errors and always shows backend preflight errors per row; on success navigate to `#/batches/<batch_id>`. `BatchOverview` loads `getBatch` on mount and resubscribe, shows `BatchHeader` counts and per-run rows linking to `#/runs/<run_id>/overview`, and treats `batch_progress` as a live hint while refetching when a run finishes; the top-status active-batch shortcut opens the same route. RunControls show Pause for `running` and `awaiting_verification`, Resume for `paused` and `interrupted`, and Cancel with confirmation for every non-terminal state; `completed`, `completed_with_errors`, `failed`, and `cancelled` are terminal with no controls, and every action disables while pending. Paused runs show their `pause_reason` in Overview and History rows: "Paused by you", "Paused when app closed", or "Paused: storage error" with the failing path, error summary, and guidance to fix it before resuming. HistoryView uses `listRuns` with state/host filters (including `completed_with_errors`) and cursor pagination, shows host, state tag, pause reason when paused, started time, counts, output path, and open-folder action. The `RecoveryBanner` lives in the app shell above the routed view, appears on every route (including Dashboard on cold start) whenever `listRuns` reports `interrupted` runs, offers Resume, View partial results, and Cancel, and never resumes automatically. Global concurrency copy explains it applies across every active run and that lowering takes effect as in-flight requests finish.
- **Patterns to follow:** KTD4/KTD5; stage contract lifecycle, batch commands, and events.
- **Test scenarios:**
  - Batch Composer disables Start with fewer than one site; selecting two sites with the same backend `registrable_domain` (including a private-suffix domain such as `foo.github.io` versus `bar.github.io` being distinct) shows the duplicate error before calling the API; selecting a site with an active run shows the active-domain error; backend preflight errors attach to rows and keep the dialog open.
  - A valid two-site batch sends `site_ids` and the entered `global_concurrency`, navigates to `#/batches/<batch_id>`, and `BatchOverview` loads `getBatch`, renders per-run rows with unique status tags, and links each row to its run detail; reloading the same hash restores the header and rows from `getBatch`.
  - Global concurrency field rejects 0, 129, and non-numeric input with inline errors and explains the 1-128 range and app-wide effect.
  - RunControls shows Pause for `running` and `awaiting_verification`, Resume for `paused` and `interrupted`, Cancel for all non-terminal states, and no controls for `completed`, `completed_with_errors`, `failed`, or `cancelled`; it disables while a command is pending, and a failed cancel shows the backend error without changing the tag.
  - Paused rows and Overview show distinct text for `pause_reason` `user`, `app_close`, and `storage_error`; the storage case includes the failing path, error summary, and resume guidance.
  - History filters by every state including `completed_with_errors` and by host, paginates with cursors, and shows the matching status labels; mounting the view never calls resume automatically.
  - A cold start at `#/` with an interrupted fixture run shows the shell recovery banner with Resume, View partial results, and Cancel without navigating to History; confirming Resume calls `resumeRun` once.
  - Batch progress events update header counts; `run_finished` refreshes the overview and history page; a run in another batch updates its own row without disturbing current filters or the visible batch.
- **Verification:** Tests pass; the Stage 4 Tauri smoke launches a two-site batch, opens the batch overview, lowers the global cap, pauses/resumes/cancels, and resumes an interrupted run from the shell recovery banner.

**PR6 — Stage 5: Hardening and Windows release**

Waits on: PR5 (merge order); `crawler` PR6 and `client` PR6 merge before the Stage 5 gate.

### U9. Settings, accessibility and polish, security regressions, and final integration

- **Goal:** Finish app settings, empty/error/permission states, accessibility polish, XSS and offline-build regressions, and verify the exported UI inside the installed Windows app.
- **Requirements:** R11, R18, R19; KTD1, KTD2, KTD4, KTD7, KTD8.
- **Dependencies:** U8.
- **Files:** `frontend/src/features/settings/SettingsView.tsx`, `frontend/src/features/settings/OutputRootField.tsx`, `frontend/src/features/runs/EmptyStates.tsx`, `frontend/src/components/ErrorBoundary.tsx`, `frontend/tests/settings-view.test.tsx`, `frontend/tests/security-rendering.test.tsx`, `frontend/tests/accessibility.test.tsx`, `frontend/scripts/check-export.mjs`, `frontend/README.md`, plus targeted polish across `frontend/src/`.
- **Approach:** Add the Settings view for default output root (read-only current path plus native Change folder action using `pickOutputRoot`; the backend accepts only the saved root or a picker-returned directory) and default app-wide concurrency only, loaded through `getAppSettings` and saved through `saveAppSettings`; no other preference controls are invented. Sweep all views for empty, loading, disabled, partial-coverage, missing-folder, permission-denied, and command-error states, add an error boundary around routes, and ensure status tags pair color with text. Check compact-rail, table-scroll, dialog-height, and narrow-window rules from KTD5. Check DOM and ARIA behavior (labelled controls, live regions, focus restoration) in jsdom tests, and record a manual accessibility verification in the installed Tauri/WebView2 app covering real keyboard focus order, dialog focus traps, computed contrast for the `ops` theme, and `prefers-reduced-motion` behavior. Add XSS/canary fixtures with script tags, event-handler attributes, `javascript:` URLs, and canary cookie strings; prove them inert in jsdom, then exercise the same fixtures inside the installed production WebView under the active CSP and assert no script execution, navigation, or request to a canary origin, and confirm the WebView can invoke only stage-contract commands with no fs, shell, or HTTP plugin permissions. `check:export` scans every exported file for any remote `http(s)` reference. Run the production build under the client's CSP and perform the installed Stage 1-4 smoke on Windows. Write `frontend/README.md` with setup, scripts, architecture boundaries, and mock-adapter usage. Remove placeholder views, unused dependencies, dead CSS, and abandoned mock routes.
- **Patterns to follow:** KTD2/KTD7/KTD8; stage contract settings commands and installer gate.
- **Test scenarios:**
  - Settings loads the saved output root and global concurrency, saves a changed global concurrency in 1-128, rejects out-of-range values, calls `pickOutputRoot` to choose a new root and saves it through `saveAppSettings`, and leaves the saved root unchanged when the picker is cancelled (cancelling returns `path: null`); the root is not freely typed, and no other preference fields are rendered.
  - Adversarial fixtures (`<img onerror>`, `<script>`, `javascript:alert(1)`, canary cookie string) render as literal text in site names, anchor cells, findings, logs, and file names; no script executes in jsdom/RTL checks and no `dangerouslySetInnerHTML` exists in `frontend/src`.
  - `npm run check:export` scans every HTML, CSS, and JS file in `frontend/out/` and finds no remote `http(s)` URL in scripts, styles, fonts, images, `srcset`, CSS `url()`, media, or fetch/XHR targets, and no `fonts.googleapis.com`; build succeeds without network font fetches.
  - jsdom tests cover DOM/ARIA behavior: keyboard traversal reaches navigation, forms, tabs, dialogs, and queue actions; focus restoration and live-region announcements are wired. The Stage 5 manual check records real keyboard focus order, dialog focus traps, computed contrast in the installed WebView2 app, compact-rail behavior below 1180 px, and reduced-motion handling.
  - Error boundary catches a thrown view error and offers return-to-dashboard without blank screen; empty states explain next actions for no sites, no runs, no matches, partial coverage, and no files.
  - Production static export loads inside the installed Tauri app with the configured CSP, Once UI theme applied, channels delivering updates, and no console CSP violations in the smoke run; the installed adversarial-fixture scenario stays inert with no canary-origin request, and the capability check finds only stage-contract commands and no fs, shell, or HTTP plugin permission.
- **Verification:** Typecheck, lint, tests, static export, and Tauri debug/release smoke pass; the installed Windows app completes the Stage 1-4 UI smoke and manual accessibility/security checks with no uncaught errors.

## Verification Contract

| Check | Command / gate | Applies |
|---|---|---|
| Typecheck | `npm.cmd --prefix frontend run typecheck` | Every PR |
| Lint | `npm.cmd --prefix frontend run lint` | Every PR |
| Component and unit tests | `npm.cmd --prefix frontend run test` | Every PR |
| Static export and offline scan | `npm.cmd --prefix frontend run build` then `npm.cmd --prefix frontend run check:export`; verifies `frontend/out/index.html`, local assets, and no remote asset URLs | Every PR |
| Tauri debug integration | After the matching client PR compiles against the frontend export: `npm.cmd --prefix client run build:debug`, launch, exercise the stage flow | Stage 1-4 gates |
| Stage 1 gate on `main` | Hosted in Tauri: save a site, start fixture root run, watch live progress, open output folder | Stage 1 |
| Stage 2 gate on `main` | Crawl fixture subdomains, exclude one via dialog, switch link tabs, confirm CSVs/queries, toggle robots | Stage 2 |
| Stage 3 gate on `main` | Create pattern set, run flag/SPA/assets fixture, inspect findings coverage and Files tab, confirm saved/mirror outputs | Stage 3 |
| Stage 4 gate on `main` | Launch two-site batch, open its batch overview, verify challenge drawer flow, lower global cap, pause/resume/cancel, resume interrupted run from the shell recovery banner | Stage 4 |
| Stage 5 gate on `main` | Installed NSIS build runs Stage 1-4 smoke with CSP active, Once UI theme applied, no console errors, adversarial fixtures inert, and recorded manual accessibility verification (keyboard/focus, contrast, reduced motion, narrow-window layout) | Stage 5 |

Tests run with MockApi and temporary fixtures; they never call the public internet or a real Tauri runtime except controlled adapter mocks. The real Tauri integration proof is the stage-gate smoke on `main`.

## Definition of Done

- Every Requirement R1-R20 that surfaces in the UI is reflected in the views and tests above, and each stage PR merges with the matching stage-gate evidence recorded on `main`.
- The stage contract is honored exactly for command names, DTO fields, event names/payloads, defaults, validation bounds, and status vocabulary; no component calls Tauri APIs outside `tauri-api.ts`.
- Typecheck, lint, tests, and `next build` pass offline; every exported asset is local; `check:export` finds no remote `http(s)` reference in exported HTML, CSS, or JS.
- Crawled content is rendered only as plain text: no `dangerouslySetInnerHTML`, no HTML preview, no `javascript:` navigation, and security regression tests cover XSS and canary-secret fixtures.
- MockApi covers every command and event used by a stage, and real Tauri smoke confirms parity; reload/resubscribe and command resync are verified.
- Empty, loading, error, pending, terminal, paused, interrupted, awaiting-verification, and partial-coverage states are all designed and tested.
- Placeholder views, unused components, unused dependencies, dead styles, and abandoned mock routes are removed before completion; `frontend/README.md` matches the final scripts and architecture.
