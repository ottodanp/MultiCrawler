# Current Project State — Read This First

**Last updated:** 2026-12-17 (Stage 5 gate complete — passed with recorded gaps; all stages 0–5 merged and verified)
**Purpose:** the always-current handoff snapshot for a new orchestrator. Verify live repo/worktree state before acting; update this file after every agent return/failure/review/fix/merge/gate/build.
**Fresh manager:** read [handover-for-new-manager.md](handover-for-new-manager.md), [orchestration-handbook.md](orchestration-handbook.md), and the [constitution](ai-software-development-constitution.md), then verify live state with the commands at the bottom.

## Right Now — Post-Stage-5 Features Merged; Dead-Code Audit Complete

Stages 0–5 remain complete, and the requested post-gate features, dead-code audit, and chart link-pagination optimization are merged on `main` (code `e5cab6f`):
- **Chart + Active runs + links/badge:** frontend chart view (`#/runs/<id>/chart`, Canvas 2D force graph, tables/details, topology-key no-reheat refetch, stable host colors, retry/zoom/selection preservation), Links-tab in-place live refresh (no row clear/loading/scroll jump), “Local only” sidebar badge, and Active runs page (`#/active` across all batches with complete snapshot reconciliation, bootstrap/resubscribe top count, live progress/controls, empty/error states); **357 tests / 34 files** pass; reviewed with no critical/high/medium after fixes.
- **Live telemetry:** additive contract fields `in_flight_requests`, `downloaded_bytes`, `uploaded_bytes`; crawler RAII HTTP/render counters, decoded/upload byte accounting, idle-emission suppression, identity-scoped bounded metrics registry (**296 passed + 4 ignored real-browser**, twice); client `AppEvent::RunProgress` serde-default mapping, live overlays, stored/history zeros, fixtures/tests (**114 passed**); both reviewed with no critical/high/medium (2 low test-window timing notes on client).
- **Dead-code audit (2026-12-17):** the “200k+ lines” count includes ~152,707 generated dependency `.rs` files under `target/` (e.g. repeated `web_atoms` named_entities.rs); authored non-target Rust is **116 files / ~66,234 lines** (~29.8k production, ~36.4k tests). `cargo clippy --all-targets --all-features -- -D warnings` passes for both crates, no `TODO`/`FIXME`/unimplemented code, and a cross-reference scan found 14 unreferenced public items (236 lines) removed in `72102a7` (dead Store wrappers/queries, duplicate constants, unused test-hook cleanup fns, client settings/secrets helpers). Remaining `#[allow(dead_code)]` is only in shared integration-test support modules (each test binary compiles them separately) and one compile-time API signature check.
- **Chart pagination optimization (`8dec4f2`/`943ca80`, merge `e5cab6f`):** `ChartTab` requests backend max `limit: 1000` per page (10× fewer IPC calls), loops unbounded until `next_cursor === null` with repeated-cursor guard, and has a 501-page regression test; crawler `query_links_snapshot` sizes fetch batches to the requested limit (`clamp(256, 1000)`) with >1000-row pagination boundary coverage. **358 frontend tests**, **297 crawler passed + 4 ignored**, **114 client passed**; release installer rebuilt below.
- **Installer/testable build:** frontend typecheck/lint/test/build/`check:export` passed (clean export, no stale `/debug`); debug and release Tauri builds passed; final release installer rebuilt after cleanup and chart pagination fix.
- **Crawler/telemetry residual notes:** fresh-process resume starts byte counters at 0 (by contract); stored/history snapshots report 0 telemetry; metrics registry cap 1024 may evict idle paused entries' in-process overlay; URL-counter-only transitions during pre-request waits are eventual-consistency; manual Stage 5 WebView2 checks still deferred. Dashboard in-flight/bandwidth summary UI is not yet built (types/events/overlays are ready).
- Use DeepSeek V4.1 Flash for any future work; **do not spawn expensive models**. Delegation depth rule (user instruction 2026-12-17): subagents may create child subagents when necessary for efficiency (same approved model; one writer per worktree/branch); grandchildren may not spawn further subagents.

**Final release artifact:** `client/src-tauri/target/release/bundle/nsis/MultiCrawler_0.1.0_x64-setup.exe` — **307,441,205 bytes (293.20 MiB)**, SHA-256 `F7D57A07E3CF505DBE77F2619FB996DC9967861FD77595CD77C642667F2EE303`, built on `e5cab6f` with NSIS `offlineInstaller`, `currentUser`, unsigned.

**Worktrees (clean, all feature commits merged to `main`; sync with `main` before further work):**
- crawler `...\mc-worktrees\crawler` at `20cd48a` (live telemetry + idle suppression)
- frontend `...\mc-worktrees\frontend` at `b1bfd66` (chart/active-runs review fixes + telemetry types)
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
