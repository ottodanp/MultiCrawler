# Current Project State — Read This First

**Last updated:** 2026-12-17 (Stage 5 gate complete — passed with recorded gaps; all stages 0–5 merged and verified)
**Purpose:** the always-current handoff snapshot for a new orchestrator. Verify live repo/worktree state before acting; update this file after every agent return/failure/review/fix/merge/gate/build.
**Fresh manager:** read [handover-for-new-manager.md](handover-for-new-manager.md), [orchestration-handbook.md](orchestration-handbook.md), and the [constitution](ai-software-development-constitution.md), then verify live state with the commands at the bottom.

## Right Now — Post-Stage-5 Features Merged; Dead-Code Audit Complete

Stages 0–5 remain complete, and the post-gate features, dead-code audit, chart optimization, verification-browser trigger URL fix, full-screen/history chart, dashboard download statistic, and UI automation usage smoke are merged on `main` (latest code `b5db98e`; release installer rebuilt after `b5db98e`):
- **Chart + Active runs + links/badge:** frontend chart view (`#/runs/<id>/chart`, Canvas 2D force graph, tables/details, topology-key no-reheat refetch, stable host colors, retry/zoom/selection preservation, max zoom 32×, 1000-row unbounded cursor pagination with repeated-cursor guard), full-screen chart route (`#/runs/<id>/chart/fullscreen`), run chooser across all history runs + History **View chart**, Links-tab in-place live refresh, “Local only” badge, Active runs page (`#/active`); dead-code cleanup `72102a7`; **376 frontend tests / 37 files** pass.
- **Live telemetry + verification fix:** crawler live `in_flight_requests`/`downloaded_bytes`/`uploaded_bytes` telemetry (`299 passed + 4 ignored real-browser` after e13b85e), client propagation (`114 passed`), Dashboard **Downloaded this session** tile (session cumulative max per run, resets on restart); verification browser now opens the pending host's **triggering URL** (fallback origin root) so path-specific challenges show correctly; crawler/client tests cover trigger URL + fallback.
- **UI automation handles + usage smoke:** stable DOM/`mc-*` handles across shell/views/forms/actions (see `frontend/README.md`), debug-only `MULTICRAWLER_TEST_INSTANCE=1` single-instance bypass, `scripts/usage-smoke.ps1` drives the real debug Tauri app through Windows UIA with isolated app data + loopback fixture site. Full run **passed** (pattern set, settings, site, batch crawl, links/chart/external/full-screen/findings/files/log tabs, dashboard downloaded 1.6 KB, active-runs empty, history view-chart, trigger-URL verification open/skip, pause/resume/cancel, run-chooser switch to past run, settings persistence). Remaining manual gaps: native folder picker, WebView2 console/CSP capture, real keyboard/contrast/reduced-motion checks.
- **Dead-code audit:** authored Rust ~66.2k lines excluding `target/` (the 200k+ figure includes ~152.7k generated dependency `.rs` files under `target/`); 14 unreferenced public items (236 lines) removed; no TODO/FIXME/unimplemented code; only shared test-support modules and one compile-time API signature check use `#[allow(dead_code)]`.
- Use DeepSeek V4.1 Flash for future work; **do not spawn expensive models**. Delegation depth rule (user instruction 2026-12-17): subagents may create child subagents when necessary for efficiency (same approved model; one writer per worktree/branch); grandchildren may not spawn further subagents.

**Final release artifact:** `client/src-tauri/target/release/bundle/nsis/MultiCrawler_0.1.0_x64-setup.exe` — **307,446,303 bytes (293.20 MiB)**, SHA-256 `DFBEC7A0A64F13900EE92F78C19836858CF35D6254AB31E81EBD698B20705D52`, built on `b5db98e` with NSIS `offlineInstaller`, `currentUser`, unsigned.

**Worktrees (clean, all feature commits merged to `main`):**
- crawler `...\mc-worktrees\crawler` at `e13b85e` (trigger-URL verification fix)
- frontend `...\mc-worktrees\frontend` at `70148f1` (fullscreen/chooser/dashboard + automation handles)
- client `...\mc-worktrees\client` at `07e3406` (client telemetry propagation)
- `.obsidian/` is ignored and must not be deleted. Two docs/plans files previously displayed CRLF stat noise but final `main` status is clean.

## Stage 5 Gate Status — Passed with recorded gaps

Full evidence in [docs/test-results/stage-5.md](../test-results/stage-5.md). Highlights:
- **Final main checks (`9329e4b`):** crawler fmt/clippy + **268 passed, 0 failed, 4 ignored**; opt-in real-browser tests **4 passed** (SPA render/external block; real Chrome HttpOnly cookie harvest/profile/headful verification; real pause/cancel closes browser/profile lock; Chrome 159.0.8154.59, Edge not separately launched). Frontend typecheck/lint/test **31 files / 304 tests** + build/`check:export` passed (4 HTML/4 CSS/19 JS, 84 local refs, no remote). Client fmt/clippy + **109 passed** (incl. installer_config 6, settings_commands 5, batch_manager 21, session_commands 13, secrets_dpapi 10). Tauri debug build passed; debug launch isolated capture `%TEMP%\opencode\mc-launch-smoke-stage5.png` styled Dashboard/Batch Composer, app.db schema 3.
- **Release + installed smoke:** release build `npm.cmd --prefix client run build` passed (installer above). Silent install `/S /NS /D=%TEMP%\opencode\mc-nsis-smoke\app` exit 0, installed exe 30,984,704 bytes + uninstaller; installed exe launched with isolated app env, capture `%TEMP%\opencode\mc-installed-smoke.png` styled UI, isolated app.db user_version 3; uninstaller `/S` exit 0 removed install dir/uninstall key and preserved app data. Test install used temp dir/no shortcuts/isolated env, so no real user app data/secrets were touched; leftover HKCU manufacturer/language key was manually cleaned.
- **Security/CSP:** final CSP `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; style-src-attr 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost; object-src 'none'; base-uri 'self'; frame-ancestors 'none'`. HIGH review finding fixed: Tauri style nonce suppresses `style-src 'unsafe-inline'` for inline style attrs; `style-src-attr 'unsafe-inline'` verified by headless Chrome and CSP regression/negative-control tests; script hashes stay self-only, no unsafe-eval/remote. Exact 33-command manifest with `removeUnusedCommands: true`; capabilities only `main` + `core:default` + allow permissions, no fs/shell/http/updater/dialog/opener WebView permissions. XSS/adversarial render/source scans, check-export extended scanner, DPAPI canary/junction tests pass.
- **Independent reviews:** frontend U9 (1M RunLogTab retry fixed + lows, delta clean), client U8 (1H CSP fixed `1ed028b` + lows, delta clean), crawler U12 (1M ordering flake fixed `1a16f62` + lows, delta clean), gate-exposed crawler resume async state race fixed `8ca46fb`/`88f8bf8` (synchronous state/emit before resume return; `stage3_flags` ordering pinned; delta clean), client event-wait race fixed `88f572c` (delta clean).
- **Recorded gaps:** no automated clicked-UI WebView2 E2E, real WebView2 console/CSP capture, native folder picker interaction, real keyboard/contrast/reduced-motion manual check (KI-2/KI-3/KI-23); clean Windows machine with WebView2 absent default-path offline install not available (installer bundles offline WebView2; tested temp-dir per-user install/launch/uninstall); installer unsigned/code signing deferred; Edge real-browser not separately run; residual Stage 4/5 lows in KI-15/16/17/19/20/21/22; Stage 2 `cancel<700ms` timing bound remains sensitive under extreme concurrent load (run gate suites sequentially).

## What Landed in Stages 0–5 (all on `main`)

- **Stages 0–3:** foundation/contracts, single-page run, recursive subdomain crawl/robots/links/exclusion, flags/raw/mirror/JS rendering; gates passed (`stage-1`..`stage-3.md`).
- **Stage 4:** crawler U10/U11 cookie/session bridge, visible user-driven verification handshake, browser-only/blocked lifecycle, worker pool + shared app-wide gate, pacing, durable retry parking, pause/pause_with_reason/cancel/resume, ownership lock/recovery, storage-error recovery, hidden test hooks, run.db schema v6; client U6/U7 app DB schema v3 `last_event_seq` fencing/pause-reason authority, batches/gate/lifecycle/reconciliation/AppClose shutdown/history/DPAPI secrets/verification commands, batch launch TOCTOU fix; frontend U7/U8 session/cookie UI, shell verification queue/drawer/banner, Dashboard Batch Composer, BatchOverview, RunControls, History, RecoveryBanner. Gate evidence `stage-4.md`, including bounded GfG pause/resume/cancel engine smoke.
- **Stage 5:** crawler U12 property/redaction/hardening suites + `crawler/README.md`, removed unused `tracing`/stale `NotImplemented`, resume-state sync fix; client U8 `save_app_settings`/`pick_output_root` + Rust dialog/retained paths, final CSP/capabilities/removeUnusedCommands, NSIS offlineInstaller config/README, release installer built/tested; frontend U9 SettingsView/OutputRootField, ErrorBoundary, EmptyStates/polish, globals CSS/narrow rail/reduced motion, accessibility/XSS/check-export tests/README.

## Next Steps / Follow-ups (no planned stages remain)

1. Optional release hardening: code-sign installer; validate offline NSIS install on a clean Windows 10/11 VM without WebView2 using default per-user path; add real WebView2 E2E/console capture + manual accessibility/focus/contrast/reduced-motion verification; exercise native folder picker manually in installed app (KI-2/3/23).
2. Optional hardening from residual register: terminal export repair on startup (KI-15), coalesced write optimization (KI-16), Edge real-browser coverage (KI-20), manifest.files stale validation/throttle/responder edges (KI-22), clicked UI-driven live GfG verification (KI-3).
3. Keep persistent docs updated after any change: `current-state.md`, `roadmap.md`, `decisions.md`, `known-issues.md`, `docs/test-results/stage-5.md`, README.

## Useful State Checks

```powershell
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' status --short
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' log --oneline -8 main
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' worktree list
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\crawler' status --short
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\frontend' status --short
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\client' status --short
```

Environment: Windows, Rust/cargo 1.97.1, Node 24.18.0, npm 12.0.1, Chrome 159.0.8154.59, Edge 159.0.4402.55. Use `npm.cmd`/`npx.cmd`. Build frontend export before client cargo checks/Tauri builds. Automated tests never touch public internet; live smoke is explicit and bounded.
