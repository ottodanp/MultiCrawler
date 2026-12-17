# Stage 1 — Single-Page Run Test Results

**Status:** Passed with recorded gaps (automated suites, Tauri build/launch, and engine live smoke passed; full clicked-UI E2E and UI live-site smoke not automated)
**Last updated:** 2026-12-17
**Main integration commits:** `825f53b` (crawler), `f8edd82` (client), `8be4511` (frontend); merged into `main` via `7f4bfb7`, `2934205`, `193d803`

## Merged Branch Work

| Branch | Commit | Scope | Independent review |
|---|---|---|---|
| crawler | `825f53b` | Per-run SQLite store/writer actor/lease fencing, atomic exports, logs paging, reqwest single-page HTTP fetcher with manual redirects/retries/compression/body cap, fixture server, seed supervisor and event stream | Agent ran full suite; orchestrator re-ran crawler suite on `main` at Stage 2 merge: 49 tests passed. Stage 0–1 integration review commissioned (see roadmap). |
| client | `f8edd82` | App DB actor + v1 schema, site CRUD/settings, `RunManager`, shared `RequestGate`, event pump/channel, run-directory allocation, `start_run`/`get_run`/`get_run_config`/`list_run_logs`/`open_run_folder`, real crawler integration | Independent Stage 0–1 review commissioned; orchestrator ran 22 tests, fmt/clippy, and Tauri debug build on `main`. |
| frontend | `8be4511` | Site list/editor, validation + save-before-start, delete dialog, run launcher, live Run Overview, log panel with cursor paging/follow-tail, event reducer with `seq` stale-drop and resync | Orchestrator re-ran all checks on `main`; 8 files / 49 tests passed. |

## Checks Executed

| Check | Command | Result | Run by / where |
|---|---|---|---|
| Crawler fmt/clippy | `cargo fmt --manifest-path crawler/Cargo.toml -- --check`; `cargo clippy ... --all-targets --all-features -- -D warnings` | Passed | Crawler agent in worktree; orchestrator verified compile/tests on `main` |
| Crawler tests | `cargo test --manifest-path crawler/Cargo.toml` | Passed on `main`: 49 tests (5 lib, 7 API contract, 13 config contract, 17 stage1 single-page, 7 stage1 store) | Agent in worktree + orchestrator re-run on `main` |
| Client fmt/clippy | `cargo fmt --manifest-path client/src-tauri/Cargo.toml -- --check`; `cargo clippy ... -- -D warnings` | Passed | Orchestrator on `main` |
| Client tests | `cargo test --manifest-path client/src-tauri/Cargo.toml` | Passed on `main`: 22 tests (5 `app_contract`, 4 `run_dirs`, 7 `run_manager`, 6 `sites_store`) | Orchestrator on `main` |
| Frontend typecheck/lint | `npm.cmd --prefix frontend run typecheck`; `run lint` | Passed | Orchestrator on `main` |
| Frontend tests | `npm.cmd --prefix frontend run test` | Passed on `main`: 8 files, 49 tests | Orchestrator on `main` |
| Frontend build/export | `npm.cmd --prefix frontend run build`; `run check:export` | Passed: 4 HTML, 4 CSS, 19 JS; 84 local refs; no remote refs | Orchestrator on `main` |
| Tauri debug build | `npm.cmd --prefix client run tauri -- build --debug --no-bundle` | Passed; binary built with real Stage 1 frontend export | Orchestrator on `main` |
| App launch smoke | Start debug binary, wait 5 s, confirm alive, stop | Passed (`alive_after_5s=True`) | Orchestrator on `main` |

## Stage Gate

- [x] All three stage branches merged to `main`
- [x] Full relevant suites pass on `main`
- [x] Tauri debug build + launch smoke
- [x] Engine-level live-site smoke
- [x] Roadmap / known issues updated
- [ ] Automated clicked-UI E2E (KI-2)
- [ ] Live-site crawl through the desktop UI (KI-3)

**Gate result:** Passed with recorded gaps. Component/unit/integration layers and the engine live smoke are verified; the UI-to-Tauri-to-crawler path is covered by client/crawler integration tests and component tests, with a debug-build launch smoke rather than an automated clicked-UI test.

### Post-Gate Correction — Stage 0–1 Integration Review (2026-12-17)

The later independent Stage 0–1 review found defects that the original gate did not catch:

- **C1 (frontend, critical):** initial app bootstrap calls `listPatternSets`/`listRuns` in `Promise.all`, but the client only registers Stage 1 commands until Stages 3/4. The real Tauri app would reject those commands and display an empty/error state; MockApi masked this. Frontend hotfix agent is fixing and adding regression tests.
- **C2 (crawler, critical):** `CrawlHandle::wait()` completion can be lost if the run finishes before a receiver subscribes; routed to crawler agent.
- H3 (`contract_version` type), H4 (event/snapshot race), resubscription drop gap, Stage 1 delay/URL-filter no-ops, redirect-overwrite/anchor-merge defects, and others were routed or recorded in `known-issues.md` / `decisions.md`.

**Build status correction:** the Stage 1 debug binary launches but is **not a validated user-testable build** because of C1; no GUI build should be handed to the user until the frontend hotfix + Stage 2 client/crawler fixes are merged and a fresh debug build passes a real bootstrap smoke. The Stage 1 gate is therefore treated as **partial** pending the hotfix verification.

## Live-Site Smoke

- **Target URL:** `https://www.geeksforgeeks.org/`
- **Scope/settings:** single seed page, `max_pages=1`, `max_depth=0`, `per_site_concurrency=2`, `request_delay_ms=150`, `js_mode=never`, `browser_fallback_enabled=true`, `respect_robots_txt=false` (Stage 1 has no robots implementation yet; root is allowed by robots.txt for `*`).
- **Method:** temporary engine integration test using `CrawlRun::start` with `RunSecrets::default()` and `RequestGate::new(2)`; test file removed after run so repository stayed clean.
- **Output directory:** `C:\Users\ottod\AppData\Local\Temp\opencode\gfg-smoke-stage1\run`
- **Observed results:**
  - Terminal state `Completed`; progress `done=1, failed=0, skipped=0, excluded=0`, active hosts `1`.
  - Log: `Fetched https://www.geeksforgeeks.org/ -> HTTP 200 (122598 bytes)`.
  - `run.db` URL row: canonical/final URL `https://www.geeksforgeeks.org/`, state `done`, HTTP `200`, content type `text/html; charset=utf-8`, depth `0`, no error.
  - Manifest fields: `registrable_domain=geeksforgeeks.org`, `scope=registrable_domain`, `psl_snapshot_date=2026-12-16`, `export_generation=1`, outputs hashed for all three CSVs, `flags/matches.jsonl`, and `logs/run.log`.
  - Link CSVs contained headers only (no redirect edges on this response), as expected for the single-page Stage 1 extraction scope.
- **Limitations:** engine-level only, robots/recursive crawling not yet present at Stage 1; no UI interaction; response values are point-in-time.

## Not Verified / Known Gaps

- No automated clicked-UI Tauri E2E (KI-2).
- GeeksforGeeks was not crawled through the desktop UI at Stage 1 (KI-3).
- `AppInfo.contract_version` numeric-vs-string mismatch between client Stage 1 and frontend Stage 1 found during integration (KI-1); scheduled fix after frontend Stage 2 work settles.
- Interaction between real Next.js dev assets and Tauri dev mode not separately exercised.

## Related Issues and Decisions

- D3–D6, D9–D11; KI-1, KI-2, KI-3.
