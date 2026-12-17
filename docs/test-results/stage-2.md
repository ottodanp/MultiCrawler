# Stage 2 — Recursive Crawl, Links, Robots, and Subdomain Exclusion Test Results

**Status:** Passed with recorded gaps
**Last updated:** 2026-12-17
**Main integration commits:** frontend Stage 2 `74b0cb1` (merged `e7ea24d`), frontend hotfix `4b8a4e1` (merged `29b9055`), crawler Stage 2 `c043195` (merged `4193593`), client Stage 2 `d4fd6a7` (merged `d4fd6a7`).

## Merged Branch Work

| Branch | Commit | Scope | Independent review |
|---|---|---|---|
| crawler | `f52d8c6` + `5c1866b` + `c043195` | U4–U6: canonicalization/PSL, RFC 9309 robots (`robotxt =0.7.0`), recursive frontier/HTML extraction (`scraper =0.29.0`), internal/external/excluded link CSV + queries, subdomain accounting/exclusion, cancel, per-origin pacing/filters, fenced attempts/links, cross-host redirect splits with persisted hop limit/loop detection (schema v3), critical event delivery, CSV hardening. | Read-only DeepSeek review round 1 (H1 cross-host redirects, M1–M6, L1–L2), fix verification round 2, and hop-limit follow-up (N1 resolved) — no unresolved critical/high/medium defects. |
| client | `9fb0e67` + `d4fd6a7` | U4: `list_run_subdomains`, `exclude_subdomain`, `list_run_links`, `cancel_run` via CrawlHandle/RunReader with manifest/capability permissions; app-DB terminal/paused event guards; delete_site/start lock serialization; mirror/sync error stderr visibility; tests. | Read-only DeepSeek review round 1 (no critical/high; paused/interrupted limitation, guard heuristics, timing test) and fix verification round 2 accepted as documented Stage 4 deferrals. |
| frontend | `452ff1e` + `74b0cb1` + `6707a5a` + `2050593` + `4b8a4e1` | U3/U4 Run Details tabs, Subdomains active/excluded + Exclude dialog, cancel, Links explorer, scope/robots settings, Overview warnings; hotfix: C1 bootstrap tolerance, numeric AppInfo versions, buffered seq replay, awaitable resubscription/retained failure UI, log retention/paging, MockApi scope enum/labels/run-dir suffix, plain-string errors, pending verification retention, single `get_run`, hidden tabs verified non-mounting. | Early Stage 2 review + fix round; hotfix review (no critical/high; M1–M3/L1–L5), fix verification, and edge-case verification (`scrollNonce`, concurrent subscribe success, retained banner test) — all resolved. |

## Checks Executed

| Check | Command | Result | Run by / where |
|---|---|---|---|
| Frontend install | `npm.cmd --prefix frontend ci` | Passed (410 packages; ESLint peer warnings; 0 vulnerabilities) | Orchestrator on `main` |
| Frontend typecheck | `npm.cmd --prefix frontend run typecheck` | Passed | Orchestrator on `main` |
| Frontend lint | `npm.cmd --prefix frontend run lint` | Passed (0 errors/warnings) | Orchestrator on `main` |
| Frontend tests | `npm.cmd --prefix frontend run test` | Passed: 15 files, 104 tests | Orchestrator on `main` |
| Frontend build/export | `npm.cmd --prefix frontend run build`; `run check:export` | Passed; 4 HTML, 4 CSS, 19 JS; 84 local refs; no remote refs | Orchestrator on `main` |
| Crawler fmt/clippy | `cargo fmt --manifest-path crawler/Cargo.toml -- --check`; `cargo clippy ... --all-targets --all-features -- -D warnings` | Passed | Orchestrator on `main` |
| Crawler tests | `cargo test --manifest-path crawler/Cargo.toml` | Passed on `main`: 97 tests (6 unit, 7 api_contract, 13 config_contract, 14 robots, 17 stage1_single_page, 10 stage1_store, 6 stage2_exclusion, 17 stage2_links_exclusion, 7 url_scope) | Orchestrator on `main` |
| Client install/checks | `npm.cmd --prefix client ci`; `cargo fmt/clippy --manifest-path client/src-tauri/Cargo.toml ...` | Passed | Orchestrator on `main` |
| Client tests | `cargo test --manifest-path client/src-tauri/Cargo.toml` | Passed on `main`: 30 tests (5 app_contract, 1 db_event_guards, 4 run_dirs, 7 run_manager, 6 sites_store, 7 subdomain_commands) | Orchestrator on `main` |
| Tauri debug build | `npm.cmd --prefix client run tauri -- build --debug --no-bundle` | Passed; built `client/src-tauri/target/debug/multicrawler-client.exe` with real export (no Cargo.toml rewrite) | Orchestrator on `main` |
| Launch bootstrap smoke | Launch debug exe with isolated `APPDATA`/`LOCALAPPDATA`/`USERPROFILE` under `%TEMP%\opencode\mc-launch-smoke-final`; window capture via `PrintWindow` | Passed: window title `MultiCrawler`, `app.db` created, rendered Dashboard `Saved sites 0`, `Pattern sets 0`, `Runs 0`, `Contract v1`, `Offline`, `v0.1.0`, no error banner/loading stuck. No clicks automated; a sidebar/main overlap in the capture could be a PrintWindow/WebView2 artifact and was not confirmed interactively. | Orchestrator on `main` |
| Live GfG smoke | Temporary ignored crawler test (removed after run) calling `CrawlRun::start` twice; outputs under `%TEMP%\opencode\gfg-smoke-stage2-off\run` and `...-on\run` | Passed (details below) | Orchestrator on `main` |

## Stage Gate

- [x] All three stage branches merged to `main`
- [x] Full relevant suites pass on `main`
- [x] Independent review findings resolved or recorded
- [x] Tauri debug build + launch bootstrap smoke
- [x] Live-site smoke (engine-level, robots off/on)
- [x] Roadmap / known issues / README updated
- [ ] Automated clicked-UI E2E (KI-2) and live-site crawl through desktop UI (KI-3)

**Gate result:** Passed with recorded gaps. All Stage 2 features are merged, reviewed, and verified through automated suites, bounded engine live smoke, and a real Tauri debug build launch/bootstrap capture; interactive clicked-UI and UI-driven live smoke remain recorded gaps.

## Live-Site Smoke

- **Target URL:** `https://www.geeksforgeeks.org/`
- **Scope/settings:** `max_depth=2`, `max_pages=20`, `request_delay_ms=250`, `js_mode=never`, `browser_fallback_enabled=true`, `per_site_concurrency=4`; once `respect_robots_txt=false` and once `true`; `RequestGate::new(2)`.
- **Method:** temporary ignored integration test under `crawler/tests/` using `CrawlRun::start`, with `RunSecrets::default()`; test removed so repo stayed clean.
- **Output directories:** `C:\Users\ottod\AppData\Local\Temp\opencode\gfg-smoke-stage2-off\run` and `...\gfg-smoke-stage2-on\run`.
- **Observed results (both cases):** manifest `state=completed`, progress `done=20, failed=0, skipped=1787, excluded=0, active_hosts=4`; active subdomains `www.geeksforgeeks.org` (root, 1867 discovered/20 crawled), `assets.geeksforgeeks.org` (28/0), `media.geeksforgeeks.org` (151/0), `practice.geeksforgeeks.org` (1/0), excluded `[]`; links `internal=2626`, `external=102`, `excluded=0`; CSV files exported with BOM/CRLF (`internal.csv` 2627 lines incl. header, `external.csv` 103 lines, `excluded.csv` header only); done URL rows only host `www.geeksforgeeks.org` (no external hosts fetched).
- **Robots comparison:** off run made no robots request/cache and all 1787 skips were `max_pages`; on run fetched/cached `robots_cache` entry for `https://www.geeksforgeeks.org` (`rules`, 681 bytes; other discovered subdomains got `allow_all` 404/403) and skipped `https://www.geeksforgeeks.org/connect/home` with `robots_disallowed` (1 robots skip, 1786 `max_pages`), with no disallowed path fetched. Same page/link counts.
- **Limitations:** point-in-time homepage/site responses; engine-level only (not through the desktop UI, KI-3); bounded frontier hit `max_pages` cap so most discovered URLs were skipped; live exclusion was not exercised in this smoke (covered by offline fixture/command tests); GfG content can change between runs.

## Not Verified / Known Gaps

- No automated clicked-UI Tauri E2E (KI-2); real-build navigation/clicks and visual console/CSP verification remain interactive/Stage 5 work.
- Live smoke is engine-level, not UI-driven (KI-3); excluded CSV was header-only live (offline tests cover exclusion/mid-run abort/reclassification).
- Overview warnings use aggregate skipped/failed counts (KI-5); MockApi PSL/domain approximation fixture-only (KI-4).
- Stage 2 paused/interrupted rows have no active handle, so cancel/exclude return typed `invalid_state_transition` until Stage 4 reconciliation/path controls (KI-6/KI-18); mirror/sync errors log to stderr only (KI-9).
- Retry parking still sleeps in-process (KI-14); terminal state committed before export leaves a crash window tracked for U11 (KI-15); per-event DB writes/read query scan O(N) deferred (KI-16); same-host redirect discovered-url accounting nuance (KI-17).
- Crawler review residual lows: bounded 5 s critical-event send fallback can still drop under permanently stalled subscriber; read snapshots cover top-level link/subdomain queries; page-first asset role merging remains U8; `RobotsLoader::with_session` test helper has no scope restriction.

## Related Issues and Decisions

- D4, D6, D9, D15, D16; KI-2, KI-3, KI-4, KI-5, KI-6, KI-7, KI-8, KI-9, KI-10, KI-11, KI-14, KI-15, KI-16, KI-17, KI-18.
- Senior-review partial triage addendum in `docs/project/reviews/2026-12-17-senior-review-partial.md`.
