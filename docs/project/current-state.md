# Current Project State — Read This First

**Last updated:** 2026-12-17 (Stage 4 implementation started; crawler U10, client U6, frontend U7 in progress)
**Purpose:** the always-current handoff snapshot for a new orchestrator. Verify live repo/worktree state before acting; update this file after every agent return/failure/review/fix/merge/gate/build.
**Fresh manager:** read [handover-for-new-manager.md](handover-for-new-manager.md), [orchestration-handbook.md](orchestration-handbook.md), and the [constitution](ai-software-development-constitution.md), then verify live state with the commands at the bottom.

## Right Now — Stage 4 Implementation In Progress

Three DeepSeek V4.1 Flash implementation agents are running in parallel on the branch worktrees (one writer per branch, all synced to `main` `c0bd4cd`):
- **crawler agent** (`ses_d7d5b77a4ffeUdRgkIU2udTjz4`): Stage 4 U10 session bridge, challenge handoff, browser-only fallback, schema v5/session persistence, opt-in real-browser session test.
- **client agent** (`ses_d7d5b7799ffehGhoLH2A3vcIfG`): Stage 4 U6 batch launch/app-wide gate, pause/resume/cancel, startup reconciliation, shutdown hook, history/list_runs, DPAPI secret store + session commands, tests. Crawler pause/resume/verification are still stubs on current main; client tests blocked only by those may need a post-merge sync/rerun.
- **frontend agent** (`ses_d7d5b7785ffea1sHdIBpEHWx8f`): Stage 4 U7 session settings/cookie import, shell-level verification alert/queue/dialog, run banner, event reducer, Stage 4 API/mocks/tests.

Stage 3 implementation, review fixes, integration, and gate checks are complete (`main` docs commit `c0bd4cd`). Quota exhaustion from earlier in the session was resolved for the orchestrator and DeepSeek subagents; **do not spawn expensive models** (the old Gemini reviewer cost $2.24 and did not finish—never rerun it). Use DeepSeek V4.1 Flash (`opencode-go/deepseek-v4.1-flash` with high/max reasoning, or the free equivalent `opencode/deepseek-v4.1-flash-free#max` if paid quota is exhausted).

**Main code state:** Stages 0, 1, 2, and 3 are merged on `main` (latest code commit `940d5a5`; docs commit `c0bd4cd`):
- **Stage 3 crawler:** `ae462c6`/`6bf7756`/`4abc62f`/`74197d6` + review fixes `a34068e`/`935d681` merged at `14f7e5c`.
- **Stage 3 frontend:** `ac8ef4d` + review fix `d2454b9` + tweaks `36fe9f0` merged at `7a08a53`/`9070fc5`.
- **Stage 3 client:** `8dc7b9b` + validation `cc3a821` + query test completion `0680897` + low fixes `940d5a5` merged at `940d5a5`.
- Contract update on `main` `2adee39`: `AppInfo.schema_version` currently `2` (client app DB schema v2 adds `pattern_sets`).
- Worktrees: crawler `...\mc-worktrees\crawler`, frontend `...\mc-worktrees\frontend`, client `...\mc-worktrees\client`; each started Stage 4 synced at `c0bd4cd` and is being written by its branch agent. Two `docs/plans/*.md` files may show CRLF/Obsidian stat false positives (content matches index; do not commit/discard blindly). `.obsidian/` is ignored and must not be deleted.

**Validated testable build exists:** fresh Tauri debug binary built on `main` (`client/src-tauri/target/debug/multicrawler-client.exe`) after all Stage 3 merges and launched with isolated `APPDATA`/`LOCALAPPDATA`/`USERPROFILE` under `%TEMP%\opencode\mc-launch-smoke-stage3`. A window capture showed the real app shell rendering Dashboard with `Saved sites 0`, `Pattern sets 0`, `Runs 0`, `Contract v1`, `Offline`, `v0.1.0`, no error/loading banner; `app.db` created with schema v2. No real-WebView clicks were automated (clicked-UI E2E remains KI-2); a sidebar/main overlap seen in the capture could be a PrintWindow/WebView2 capture artifact and was not confirmed interactively.

## Stage 3 Gate Status — Passed with recorded gaps

Full evidence in [docs/test-results/stage-3.md](../test-results/stage-3.md). Highlights:
- Main checks: crawler fmt/clippy + **168 tests passed, 2 ignored**; opt-in real-browser tests **2 passed** against installed Chrome 159.0.8154.59 (SPA render/delayed DOM/alert dismissal/interception/profile prefs+reuse/second render/no leftover browser processes; top-level external 302 blocked/not requested). Frontend typecheck/lint + **19 files / 151 tests**, build + `check:export` passed. Client fmt/clippy + **42 tests** passed. Tauri debug build passed; launch bootstrap capture passed.
- Independent reviews: crawler (round 1 found 2 HIGH + 5 MEDIUM + lows; fixes `a34068e`, then final MEDIUM render pacing budget fixed in `935d681`; final delta review no critical/high/medium); client (no critical/high/medium; low hardening fixed in `940d5a5`; delta accepted); frontend (no critical/high/medium after `d2454b9`; final tweaks `36fe9f0` merged).
- Bounded live GeeksforGeeks Stage 3 smoke (temporary ignored test removed; output `%TEMP%\opencode\gfg-smoke-stage3\run`): `max_depth=1, max_pages=3, request_delay_ms=250, js_mode=never, respect_robots_txt=true, save_raw_responses=true, mirror_site=true`, pattern set `Stage3Smoke` (literal `GeeksforGeeks` + regex `(?i)python`). Completed, 3 done/0 failed/649 skipped; 694 internal links, 12 external, 0 excluded; 2 matches over 3 scanned pages (coverage partial=0, non_text=0, failed=0, truncated=0); 3 saved raw files, 136 mirrored files, manifest 139 files with hashes; no external host fetched; excluded CSV header-only; `browser_version` null (HTTP-only run). Stage 2 smoke separately verified robots-disallowed skip/subdomain counts.
- Recorded gaps: clicked-UI E2E (KI-2), live smoke engine-level not UI-driven (KI-3), real-browser opt-in test used Chrome 159 (Edge 159 shares detection/launch path but not separately launched), quiet-render cancellation latency and robots-fetch edge in KI-20, legacy dangling pattern-set refs/corrupt site rows in KI-19, Stage 4 carryovers KI-6/8/9/14/15/16/17/18, aggregate warnings KI-5, MockApi fixture approximation KI-4.

## What Landed in Stage 3 (all on `main`)

- **Crawler (`crawler/`):** U7 bounded flag scanner (`aho-corasick` literal case-insensitive Unicode offset mapping, Rust `regex` with look-around/backreference rejection and caps, bounded decoding/BOM/meta/chardetng/encoding_rs, visible-text HTML scanning, partial/truncation/skip coverage, excluded-host withholding, exact `flags/matches.jsonl`, manifest/counts/hashes, `matches` queries on handle/reader). U8 raw saving (`saved/<artifact-id>` body-only), URL-path mirroring (`mirror/<host>[~p<port>]/...`, KTD10 path mapping/collision ledger, CSS `url()`/`@import`, in-scope assets through scope/robots/patterns/exclusion/pacing, two-stage pending artifacts with fenced commits/cleanup, excluded labels), safe files queries with traversal/reparse containment, `files` handle/reader. U9 JS shell classifier + `chromiumoxide` render gateway (installed Chrome→Edge→Chromium, profile path `%LOCALAPPDATA%\MultiCrawler\browser-profiles\<site-key>`, preference merge disabling password storage/autofill, CDP interception blocking out-of-scope/excluded/pattern/robots requests, pacing-aware settle with cancellation, redirect classification, DOM links/flags/mirror vs raw HTTP bytes, auto fallback/always failure/two-crash cutoff/raw-skipped/browser_version manifest field), opt-in real-browser tests. Schema v4 (`matches`, `scan_results`, mirror ledger, artifact metadata).
- **Client (`client/`):** app DB schema v2 `pattern_sets` CRUD/validation (`patterns[<i>].pattern` field errors), delete-referenced rejection (`pattern_set_in_use`), UUIDv7/preserved timestamps; `start_run` embeds resolved pattern sets in site order with immutability (KI-10 placeholder removed); `save_site` trims/validates duplicate/unknown references; legacy migration/dangling refs fail typed at start; `list_run_matches` / `list_run_files` commands via active handle or `RunReader`; commands registered in lib/manifest/capabilities with exact allow permissions; `AppInfo.schema_version=2`; mirror/sync stderr logging from Stage 2 retained.
- **Frontend (`frontend/`):** real `#/patterns` library/list/editor/delete, literal/regex rows with case-sensitive literal only, Rust-regex helper copy, local validation, indexed backend row-error mapping, delete conflict handling, site editor PatternSetSelector with loading/error/retry/unresolved-ID reporting; Findings tab with pattern-set filter, search/pagination, ScanCoverageBanner exact counts/warnings/empty states, excluded withholding; output toggles `save_raw_responses`/`mirror_site` independent default off with helper/duplicate copy; `js_mode` auto/never/always radio copy; Files tab browsing saved/mirror with sizes/excluded/missing/empty states, folder-open gating/toasts, files refresh; config retry actions; stale-fetch/load-more/duplicate-error guards; MockApi per-run snapshots/matches, snapshot immutability, pattern reference validation; AppInfo fixture schema_version 2.

## Next Steps (Stage 4, when continuing)

1. Read Stage 4 plan units/KTDs and contracts: crawler U10–U11 (session bridge/challenge handshake/browser-only fallback; concurrency gates, pause/resume/cancel, crash/storage recovery, parked retries, export regeneration, seq persistence); client U6–U7 (batch launch/app-wide gate, DPAPI cookie secrets, pause/resume/cancel, startup reconciliation, run history, verification commands; carry KI-6/8/9/18); frontend U7–U8 (session settings/cookie import, shell-level verification alert/queue/dialog, batch composer/overview, history). Sync worktrees with `main` first; one writer per worktree; delegate with DeepSeek V4.1 Flash; independent read-only review before merge.
2. Stage 4 gate: two-site concurrency caps, real-browser opt-in session/challenge test (Chrome/Edge), pause/resume/cancel/crash recovery, DPAPI canary/roundtrip tests, full suites, Tauri debug build/launch smoke, bounded GeeksforGeeks smoke, docs update.
3. Remember persistent docs invariant: update `current-state.md` plus roadmap/decisions/known-issues/test-results after every agent return/fix/merge/gate/build.

## Useful State Checks

```powershell
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' worktree list
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' log --oneline -6 main
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\crawler' status --short
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\frontend' status --short
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\client' status --short
```

Environment: Windows, Rust/cargo 1.97.1, Node 24.18.0, npm 12.0.1, Chrome 159.0.8154.59, Edge 159.0.4402.55. Use `npm.cmd`/`npx.cmd` (PowerShell blocks npm.ps1). Build frontend export before client cargo checks/Tauri builds. Automated tests never touch public internet; live smoke is explicit and bounded.
