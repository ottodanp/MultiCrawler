# Current Project State — Read This First

**Last updated:** 2026-12-17 (Stage 4 gate closed; Stage 5 implementation started in parallel on synced worktrees)
**Purpose:** the always-current handoff snapshot for a new orchestrator. Verify live repo/worktree state before acting; update this file after every agent return/failure/review/fix/merge/gate/build.
**Fresh manager:** read [handover-for-new-manager.md](handover-for-new-manager.md), [orchestration-handbook.md](orchestration-handbook.md), and the [constitution](ai-software-development-constitution.md), then verify live state with the commands at the bottom.

## Right Now — No Active Subagents

Stage 4 gate is closed (`main` code `e38f6b7`, docs `b1bc9e6`). Stage 5 implementation agents are running in parallel on synced worktrees (one writer per branch): crawler U12 property/security/hardening/README; client U8 settings/picker/CSP/capability audit/NSIS offline installer/README; frontend U9 Settings view/ErrorBoundary/empty states/accessibility/XSS/CSP regressions/README. Use DeepSeek V4.1 Flash (`opencode-go/deepseek-v4.1-flash` high/max, or free equivalent if paid quota exhausted); **do not spawn expensive models** (the old Gemini reviewer cost $2.24 and did not finish—never rerun it).

**Main code state:** Stages 0–4 are merged on `main` (latest code merge `e38f6b7`; docs commit follows):
- **Stage 4 crawler:** U10 `88a00e7` + fixes `37dff2c` merged `48c0798`; U11 `b4f903d` + fixes `93d58ff`/`0a9b764` merged `bddf0ce`. Run DB schema v6 (additive internal pending trigger URL columns; U10 schema v5 `origin_verification`/`session_state`); U10/U11 real-browser tests included.
- **Stage 4 frontend:** U7 `48b3126`/`eacb260` + fixes `8c2255e`/`829b016`/`1ab2e64` merged `10729a6`; U8 `5c69b9e` + fix `55b958f` merged `db80b6d`.
- **Stage 4 client:** U6 `c96d007` + fixes `b1aa545`; U7 `00a9301`; hardening `dc186e4`; AppClose integration `b34a0c9`; TOCTOU fix `97b0fa0`; test lock-wait fix `67226a2` merged `e8e05d0`/`e38f6b7`. App DB schema **v3** adds `runs.last_event_seq`.
- **Contract updates on `main`:** `36c7a2e` (`AppInfo.schema_version` currently `3`), `4b40953` (additive `CrawlHandle::pause_with_reason`; clean shutdown uses `AppClose`, user pause uses `User`).
- **Worktrees:** crawler `...\mc-worktrees\crawler` at `0a9b764`, frontend at `55b958f`, client at `67226a2` (all clean; branch commits merged to `main`; sync each with `main` before Stage 5). Two `docs/plans/*.md` files show CRLF/Obsidian false-positive modifications—do not commit/discard blindly; `.obsidian/` is ignored and must not be deleted.

**Validated testable build exists:** Tauri debug binary built on `main` `e38f6b7` (`client/src-tauri/target/debug/multicrawler-client.exe`), launched with isolated `APPDATA`/`LOCALAPPDATA`/`USERPROFILE` under `%TEMP%\opencode\mc-launch-smoke-stage4`. Capture at `%TEMP%\opencode\mc-launch-smoke-stage4.png` shows Dashboard + Batch composer + Verification alert, `Saved sites 0`, `Pattern sets 0`, `Runs 0`, `Contract v1`, `Offline`, `v0.1.0`, isolated read-only output root, no error/loading banner. `app.db` created at `user_version 3` with `runs.last_event_seq`. No real-WebView clicks automated (KI-2); rail/header overlap in PrintWindow remains a likely capture artifact.

## Stage 4 Gate Status — Passed with recorded gaps

Full evidence in [docs/test-results/stage-4.md](../test-results/stage-4.md). Highlights:
- **Main checks (sequential):** crawler fmt/clippy + **256 passed, 0 failed, 4 ignored**; opt-in real-browser tests **4 passed** (SPA render/blocked redirect + real CDP HttpOnly harvest/profile persistence/headful verification + real pause/cancel closing visible browser/profile lock) on installed Chrome 159.0.8154.59 (Edge not separately launched). Frontend typecheck/lint + **26 files / 257 tests**, build + `check:export` passed (4 HTML/4 CSS/19 JS, 84 local refs, no remote). Client npm ci + fmt/clippy + **97 passed** (incl. batch_manager 21, recovery 6, secrets_dpapi 10, session_commands 13, batch/verification/AppClose tests). Tauri debug build passed; launch/bootstrap capture passed.
- **Independent reviews:** crawler U10 (1H/5M/5L fixed, delta clean), crawler U11 (1H/5M/lows fixed `93d58ff`; delta found RunReader pre-v6 MEDIUM fixed `0a9b764`; final delta clean), client U6 (2H/3M/5L fixed `b1aa545`; low hardening `dc186e4`; final delta clean), client U7 (no critical/high/medium; host-matched clears, exclusion lock, verification state, cancel ordering hardened), client final/gate (MEDIUM batch-launch TOCTOU fixed `97b0fa0`; transient Windows test lock/artifact wait test-only fix `67226a2`, delta clean), frontend U7 (1H/3M/2L fixed `8c2255e`/`829b016`; delta M4 stale getRun race fixed `1ab2e64`, delta clean), frontend U8 (3M/4L fixed `55b958f`, delta clean).
- **Bounded live GeeksforGeeks engine smoke** (temporary ignored test removed; outputs `%TEMP%\opencode\gfg-smoke-stage4\{pause-resume,cancel}\run`):
  - pause/resume: `max_depth=1, max_pages=4, delay=350ms, robots on, js never, raw/mirror off`; paused after first done (`paused/user`, 0 in_flight, manifest paused), resumed `completed` done 4/0 failed/skipped 716 pages; persisted events seq 1..17, pre-pause max 8, first resumed seq 9 strictly increasing; `export_generation=2`; internal 806/external 18/excluded 0 links, CSVs/log present.
  - cancel: `max_depth=1, max_pages=6, delay=400ms`; `cancelled`, 0 in_flight, partial CSVs/log present, repeat cancel `invalid_state_transition`.
  - No live challenge occurred; verification handshake verified deterministically with local fixture/fake gateway + real-Chrome offline session test.
- **Recorded gaps:** clicked-UI E2E (KI-2), live UI-driven smoke/verification (KI-3), Edge not separately real-tested, all residual lows in KI-20/KI-21/KI-22 (direct missing/no-store cancel history-only; terminal export crash repair only on terminal resume call; manifest stale check not validating manifest.files; throttled event suppression; deferred challenge log; sync inactive RunReader overlay; monitor DB failure no auto-retry; exclude lock up to 15s; recovery banner/history snapshot limits; test timing sensitivity under extreme concurrent load).

## What Landed in Stage 4 (all on `main`)

- **Crawler (`crawler/`):** cookie/session bridge (CDP mapping, RFC 6265 path order/Secure/HttpOnly, imported Secure/host-only precedence until verified harvest, 15m TTL profile re-harvest, UA/client hints, redaction incl. short values, profile prefs disabling password/autofill, OS `fs2` cross-process profile lock); challenge detection + verification command handshake (`begin/complete/skip`, attempts/browser-only/blocked, pending record reload/snapshot, launch/harvest/close failure `failed` retryable, fallback-disabled skip, pending-host exclusion close/clear); concurrent worker pool bounded by per-site + shared app-wide gate with live limit updates, per-origin pacing after gate, fair BFS/host rotation, render slots, durable retry parking; pause/resume/cancel/recovery sharing ownership lock `.crawler.lock`, orphan requeue, pending cleanup, stale export regen, event seq seeding, session restore, `storage_error` recovery, `pause_with_reason`, `RunReader` read-only legacy pre-v6 tolerance, deterministic hidden test hooks; schemas v5/v6 additive.
- **Client (`client/`):** app DB schema v3 `runs.last_event_seq` with seq-fenced state/progress/finish/verification mirroring and pause-reason authority (fresh-store resume resets fence atomically); batch launch/atomic validation/rollback/shared gate/output root retention, `get_batch`/`batch_progress`, `pause_run`/`resume_run`/`cancel_run`, startup reconciliation preserving paused/interrupted diagnostics/pending, concurrent bounded `shutdown()` with `pause_with_reason(AppClose)`, `list_runs` filters/cursors, DPAPI CurrentUser cookie header store/status/clear + profile cleanup with reparse containment and canary tests, `begin/complete/skip_verification` commands/ACL, pending overlays/reload and host-matched exclusion clear, batch launch TOCTOU fix.
- **Frontend (`frontend/`):** SessionSettingsSection/CookieImportField (fallback toggle, password input never prefilled, status/retry/clear), shell VerificationAlert/Dialog/Queue + run VerificationBanner with pending/attempt/actions/waiting/fail states and focus restore, refresh/epoch fencing for list_runs/getRun/getBatch, Dashboard inline BatchComposer + GlobalConcurrencyField (1–128), BatchOverview/BatchHeader/active-batch shortcut, RunControls + pause_reason copy/storage guidance, HistoryView state/host filters/cursor pagination/open folder, shell RecoveryBanner (multi-interrupted, confirm Resume/View partial/Cancel), MockApi Stage 4 fixtures/helpers, tests 257.

## Next Steps (Stage 5, when continuing)

1. Sync all worktrees with `main`; read Stage 5 units: frontend U9 (Settings real save/picker, accessibility/polish, XSS/CSP/export regressions, README), client U8 (security hardening, `save_app_settings`/`pick_output_root`, CSP/capability validation, shutdown polish, NSIS offline installer, README), crawler U12 (property/security suites, redaction/canary, 1,000-page fixture, `crawler/README.md`, cleanup).
2. Stage 5 gate: CSP/capability audit, adversarial fixtures/security regressions, accessibility manual check in real WebView2, offline NSIS installer built/installed per-user on clean Windows, installed Stage 1–4 smoke path, full suites + opt-in real-browser tests (include Edge if practical), bounded GeeksforGeeks smoke, docs/tests update. Retire/resolve KI-2/3/5/8/9/15/16/20/21/22 as appropriate.
3. Persistent docs invariant: update `current-state.md`, `roadmap.md`, `decisions.md`, `known-issues.md`, `docs/test-results/stage-5.md`, README after every return/review/fix/merge/gate/build.

## Useful State Checks

```powershell
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' worktree list
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' log --oneline -6 main
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\crawler' status --short
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\frontend' status --short
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\client' status --short
```

Environment: Windows, Rust/cargo 1.97.1, Node 24.18.0, npm 12.0.1, Chrome 159.0.8154.59, Edge 159.0.4402.55. Use `npm.cmd`/`npx.cmd` (PowerShell blocks npm.ps1). Build frontend export before client cargo checks/Tauri builds. Automated tests never touch public internet; live smoke is explicit and bounded.
