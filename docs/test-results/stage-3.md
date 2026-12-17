# Stage 3 — Discovery Outputs (Flags, Raw Save, Mirroring, JS Rendering) Test Results

**Status:** Passed with recorded gaps
**Last updated:** 2026-12-17
**Main integration commits:** frontend `ac8ef4d`/`d2454b9`/`36fe9f0` merged at `7a08a53`/`9070fc5`; crawler `ae462c6`/`6bf7756`/`4abc62f`/`74197d6` + review fixes `a34068e`/`935d681` merged at `14f7e5c`; client `8dc7b9b`/`cc3a821`/`0680897`/`940d5a5` merged at `940d5a5`. Contract update `2adee39` (`AppInfo.schema_version` currently 2).

## Merged Branch Work

| Branch | Commit | Scope | Independent review |
|---|---|---|---|
| crawler | `ae462c6`, `6bf7756`, `4abc62f`, `74197d6`, `a34068e`, `935d681` | U7 flag scanner/matches/coverage (`aho-corasick`, `regex`, bounded decoding), matches JSONL/CSV snapshots/counts; U8 raw save + URL-path mirroring (`paths.rs`, collision ledger, pending artifacts, CSS assets, files queries, safe_fs path containment); U9 JS shell detection + `chromiumoxide` browser rendering/request interception/pacing/cancellation/profile preferences + opt-in real Chrome test; schema v4. | Independent read-only DeepSeek review round 1 found 2 HIGH (cross-host rendered/asset mirror ownership; render+RequestGate deadlock with robots fetch), 5 MEDIUM (exclusion/publish race; HTTP assets ignore URL patterns; cross-host browser final-host accounting; profile password/autofill disable; rendered mirror charset), plus lows. Fix commit `a34068e` verified by delta review except one new MEDIUM (render budget timing out long pacing/Crawl-delay); `935d681` separated pacing from non-pacing budget and passed final delta review with no unresolved critical/high/medium. |
| client | `8dc7b9b`, `cc3a821`, `0680897`, `940d5a5` | U5: app DB schema v2 `pattern_sets` CRUD/validation; resolved pattern-set snapshots (KI-10 placeholder removed); `list_run_matches`/`list_run_files` commands via CrawlHandle/RunReader; save_site pattern reference validation (trim/duplicate/unknown); registrations + generated allow permissions; tests incl. real crawler queries. | Independent read-only DeepSeek review found no critical/high/medium; low hardening (trim/legacy duplicate resolution, corrupt-row error identity, stale test cleanup, legacy migration coverage) fixed in `940d5a5` and accepted by delta review. |
| frontend | `ac8ef4d`, `d2454b9`, `36fe9f0` | U5 Pattern Sets library/editor/delete/validation/error mapping/site selector; U6 Findings tab + coverage banner + filters/search/pagination, output toggles, JS mode radios, Files tab browsing/gating/refresh, SiteEditor integration; MockApi parity/per-run matches; tests. | Independent read-only DeepSeek review found no critical/high; medium config retry (Findings/Files) and pattern-set loading/error/selected-ID handling plus lows L3–L7 fixed in `d2454b9` and verified; final tweaks `36fe9f0` (AppInfo schema_version 2 fixture, sticky loading/unresolved-copy lows) merged after review acceptance. |

## Checks Executed

| Check | Command | Result | Run by / where |
|---|---|---|---|
| Crawler fmt/clippy | `cargo fmt --manifest-path crawler/Cargo.toml -- --check`; `cargo clippy ... --all-targets --all-features -- -D warnings` | Passed | Orchestrator on `main` |
| Crawler tests | `cargo test --manifest-path crawler/Cargo.toml` | Passed on `main`: **168 passed, 0 failed, 2 ignored** (unit 15, api_contract 7, config_contract 13, paths_windows 9, robots 14, shell_detection 6, stage1_single_page 17, stage1_store 12, stage2_exclusion 6, stage2_links_exclusion 17, stage3_flags 9, stage3_outputs 14, stage3_render 22 + 2 ignored, url_scope 7, doc 0) | Orchestrator on `main` |
| Crawler opt-in real-browser tests | `cargo test --manifest-path crawler/Cargo.toml --test stage3_render -- --ignored --nocapture` | Passed on `main`: 2 passed (~11 s) against installed Chrome 159.0.8154.59: SPA shell render/delayed DOM extraction/alert dismissal/in-scope asset + blocked external/robots assets/profile reuse/second render on same profile/no leftover test browser processes; top-level external 302 blocked and not requested | Orchestrator on `main` |
| Frontend install/checks | `npm.cmd --prefix frontend ci`; `typecheck`; `lint` | Passed (ESLint peer warnings only) | Orchestrator on `main` |
| Frontend tests | `npm.cmd --prefix frontend run test` | Passed on `main`: **19 files, 151 tests** | Orchestrator on `main` |
| Frontend build/export | `npm.cmd --prefix frontend run build`; `run check:export` | Passed: 4 HTML, 4 CSS, 19 JS; 84 local asset refs; no remote refs | Orchestrator on `main` |
| Client install/checks | `npm.cmd --prefix client ci`; `cargo fmt --manifest-path client/src-tauri/Cargo.toml -- --check`; clippy `-D warnings` | Passed | Orchestrator on `main` |
| Client tests | `cargo test --manifest-path client/src-tauri/Cargo.toml` | Passed on `main`: **42 tests** (app_contract 5, db_event_guards 1, pattern_sets 9, run_dirs 4, run_manager 7, run_queries 3, sites_store 6, subdomain_commands 7) | Orchestrator on `main` |
| Tauri debug build | `npm.cmd --prefix client run tauri -- build --debug --no-bundle` | Passed; built `client/src-tauri/target/debug/multicrawler-client.exe` with real Stage 3 export (no Cargo.toml rewrite) | Orchestrator on `main` |
| Launch bootstrap smoke | Launch debug exe with isolated `APPDATA`/`LOCALAPPDATA`/`USERPROFILE` under `%TEMP%\opencode\mc-launch-smoke-stage3`; `PrintWindow` capture | Passed: window title `MultiCrawler`, `app.db` created with schema v2, rendered Dashboard `Saved sites 0`, `Pattern sets 0`, `Runs 0`, `Contract v1`, `Offline`, `v0.1.0`, no error/loading banner. No real-WebView clicks automated; sidebar/main overlap seen in capture remains unconfirmed (likely capture artifact); interactive navigation/visual verification remains KI-2/Stage 5 | Orchestrator on `main` |
| Live GfG smoke | Temporary ignored crawler test (removed after run) calling `CrawlRun::start` once; output `%TEMP%\opencode\gfg-smoke-stage3\run` | Passed (details below) | Orchestrator on `main` |

## Stage Gate

- [x] All three stage branches merged to `main`
- [x] Full relevant suites pass on `main`
- [x] Independent review findings resolved or recorded (crawler 2 high + 5 medium + budget medium fixed; frontend/client findings fixed/accepted)
- [x] Opt-in real Chrome/Edge rendering test passed on `main` (Chrome 159; Edge same detection/launch path, not separately launched)
- [x] Tauri debug build + launch bootstrap smoke
- [x] Bounded live-site smoke updated for flags/raw/mirror
- [x] Roadmap / known issues / docs updated
- [ ] Automated clicked-UI E2E (KI-2) and live-site crawl through desktop UI (KI-3)

**Gate result:** Passed with recorded gaps. Stage 3 crawler/engine, client and frontend changes are merged, independently reviewed, and verified through automated suites (crawler 168 tests + 2 real-browser, client 42, frontend 151), a real Tauri debug build launch/bootstrap capture, and bounded GeeksforGeeks smoke; interactive clicked-UI and UI-driven live smoke remain recorded gaps.

## Live-Site Smoke

- **Target URL:** `https://www.geeksforgeeks.org/`
- **Scope/settings:** `max_depth=1`, `max_pages=3`, `request_delay_ms=250`, `js_mode=never`, `respect_robots_txt=true`, `save_raw_responses=true`, `mirror_site=true`, `per_site_concurrency=4`, one pattern set `Stage3Smoke` (`literal` `GeeksforGeeks` case-insensitive, `regex` `(?i)python`).
- **Method:** temporary ignored integration test under `crawler/tests/` with `CrawlRun::start` and `RunSecrets::default()`, removed afterward so the repo stayed clean.
- **Output directory:** `C:\Users\ottod\AppData\Local\Temp\opencode\gfg-smoke-stage3\run`.
- **Observed results:** manifest `state=completed`, `export_generation=1`, `failed=0`, done 3/0/0; progress `done=3, failed=0, skipped=649, excluded=0, active_hosts=4`; counts `links_internal=694`, `links_external=12`, `links_excluded=0`, `matches=2`, `pages_scanned=3`, `pages_partial=0`, `non_text_skipped=0`, `scan_failed=0`, `matches_truncated=0`, `raw_skipped=0`, `robots_skipped=0`, `blocked_challenges=0`, `saved_files=3`, `mirrored_files=136`; `flags/matches.jsonl` has 2 rows (574 bytes, exact fields, one regex match `Python` on `/explore`; literal/regex set name `Stage3Smoke`), 3 saved raw files (1 raw per page under `saved/<artifact-id>`; handle listing total 1,548,616 bytes), mirror tree under `mirror/{www,assets,media}.geeksforgeeks.org/...` (136 committed mirror files, 14,427,279 bytes; manifest files 139 incl. raw), internal/external/excluded CSVs and manifest output hashes present, `excluded.csv` header-only, `browser_version` null (HTTP-only `never` mode). Done URL rows only on `www.geeksforgeeks.org`; no external host fetched.
- **Limitations:** tiny bounded frontier (`max_pages=3`) so only 2 matches/3 scanned pages and `robots_skipped=0` observed in this Stage 3 smoke (Stage 2 smoke already verified robots-disallowed skip and subdomain counts); point-in-time responses; engine-level only (no UI-driven run, KI-3); `js_mode=never` used live—JS rendering verified by deterministic fake-gateway + opt-in real Chrome fixture tests on `main`.

## Not Verified / Known Gaps

- No automated clicked-UI Tauri E2E (KI-2) or live-site run through the desktop UI (KI-3); interactive navigation/console/CSP/visual checks remain Stage 5.
- Real-browser opt-in tests ran with Chrome 159 only; Edge 159 detection/launch shares the same code path but was not separately exercised in the real test; browser version is read from installed version directories with `unknown` fallback; popup/download/permission denial and quiet-render cancellation latency (until settle/hard cap) are not all individually real-tested (see KI-20).
- Legacy pre-v2 saved sites with non-empty dangling `pattern_set_ids` remain preserved after migration and fail typed at run snapshot resolution until re-saved (frontend shows unresolved IDs); corrupt saved-site config rows block pattern-set deletion with typed storage error naming site id (KI-19).
- Stage 4 carryovers: paused/interrupted run recovery/cancel/exclude with no active handle (KI-6/KI-18), DPAPI canary test (KI-8), stderr-only mirror/sync failure visibility (KI-9), retry parking (KI-14), terminal-before-export crash window (KI-15), per-event DB writes/query scan optimization (KI-16), same-host redirect accounting nuance (KI-17).
- Stage 2 recorded gaps remain: aggregate Overview warning counts (KI-5), MockApi fixture-only PSL/domain approximation (KI-4), non-fixture rejection tests retained.

## Related Issues and Decisions

- D4, D6, D9, D15, D16, D17; KI-2, KI-3, KI-4, KI-5, KI-6, KI-8, KI-9, KI-10 (resolved), KI-14, KI-15, KI-16, KI-17, KI-18, KI-19, KI-20.
