# Current Project State — Read This First

**Last updated:** 2026-12-17 (Stage 2 gate complete; all three Stage 2 branches merged and verified)
**Purpose:** the always-current handoff snapshot for a new orchestrator. Verify live repo/worktree state before acting; update this file after every agent return/failure/review/fix/merge/gate/build.
**Fresh manager:** read [handover-for-new-manager.md](handover-for-new-manager.md), [orchestration-handbook.md](orchestration-handbook.md), and the [constitution](ai-software-development-constitution.md), then verify live state with the commands at the bottom.

## Right Now — Stage 3 Agents Running

Stage 2 is complete and merged. Stage 3 implementation is running in isolated worktrees (all using DeepSeek V4.1 Flash, same model as the orchestrator):
- **crawler Stage 3 agent** on `...\mc-worktrees\crawler` (branch `crawler`): returned commits `ae462c6`/`6bf7756`/`4abc62f`/`74197d6` implementing U7–U9 (145 tests + 2 ignored real-browser Chrome tests passed). Independent review found 2 HIGH (cross-host rendered/asset mirror host ownership mismatch; render+RequestGate deadlock during robots fetch), 5 MEDIUM (exclusion/publish race storage_error; HTTP assets ignore URL patterns; browser cross-host final host accounting; profile password/autofill disable; rendered mirror content-type charset), and real lows; agent is applying fixes + regression tests now. Do not merge until delta accepted.
- **frontend Stage 3 merged**: `ac8ef4d` + fixes `d2454b9` + final tweaks `36fe9f0` merged at `9070fc5`; 19 files / 151 tests, build/export passed; review accepted no critical/high/medium; contract updated (`2adee39`) to `AppInfo.schema_version` currently 2.
- **client Stage 3 (U5) returned** commit `8dc7b9b` (pushed): app DB schema v2 pattern_sets, CRUD/validation, resolved snapshots (KI-10 resolved), matches/files commands/permissions, tests; 6 pattern_sets tests + existing 30 pass; two `run_queries` tests blocked only by the crawler Stage 2 stubs in that worktree. Next: after crawler Stage 3 merges to main, sync client worktree, rerun/complete `run_queries`, independent review, merge.
- **Stage 3 gate** after all three merge: full suites on `main`, opt-in real Chrome/Edge render test, Tauri debug build/launch, bounded GeeksforGeeks smoke per Handbook §8, docs updates.

Earlier Stage 2 recovery note (historical): the quota exhausted earlier agents; work was recovered, reviewed, merged, and the Stage 2 gate passed (see below). Do not rerun the expensive Gemini reviewer ($2.24, incomplete).

**Main code state:** Stage 0, Stage 1, and Stage 2 are merged on `main`:
- Crawler Stage 2: `f52d8c6` + review fixes `5c1866b` + `c043195` (branch `crawler`), merged at `4193593`.
- Frontend Stage 2 hotfix/review fixes: `6707a5a`, `2050593`, `4b8a4e1` (branch `frontend`), merged at `29b9055` (frontend Stage 2 code `74b0cb1` merged earlier at `e7ea24d`).
- Client Stage 2: `9fb0e67` + review fixes `d4fd6a7` (branch `client`), merged at `d4fd6a7`.
- Docs/decisions/known-issues/reviews/test-results entries for Stage 2 are being finalized in a docs commit on `main` (check `git log -1`).
- Worktrees: crawler `...\mc-worktrees\crawler` clean at `c043195`; frontend clean at `4b8a4e1`; client clean at `d4fd6a7`; main has docs edits. Two `docs/plans/*.md` files may show CRLF/Obsidian stat false positives (content matches index; do not commit/discard blindly). `.obsidian/` is ignored and must not be deleted.

**Validated testable build exists now:** a fresh Tauri debug binary was built on `main` (`client/src-tauri/target/debug/multicrawler-client.exe`, after the temporary remote-debug config was reverted) and launched with isolated `APPDATA`/`LOCALAPPDATA`/`USERPROFILE` under `%TEMP%\opencode\mc-launch-smoke-final`. A window capture showed the real app shell rendering the Dashboard with `Saved sites 0`, `Pattern sets 0`, `Runs 0`, `Contract v1`, `Offline`, `v0.1.0`, and no error/loading banner; `app.db` was created. No clicks were automated in the real WebView (clicked-UI E2E remains KI-2), and the capture showed a sidebar/main overlap that could not be confirmed as a real layout defect versus a PrintWindow/WebView2 capture artifact; verify interactively when the user is available. The stale pre-Stage-2 binary warning is superseded.

## Stage 2 Gate Status — Passed with recorded gaps

See [docs/test-results/stage-2.md](../test-results/stage-2.md) for full commands/results, review outcomes, live-smoke observations, and limitations. Highlights:
- Main checks: crawler fmt/clippy/test **97 passed**; frontend typecheck/lint/test **15 files / 104 tests**, build + `check:export` passed; client fmt/clippy/test **30 passed**; Tauri debug build passed; launch bootstrap smoke passed as above.
- Independent reviews: crawler (two rounds + hop-limit follow-up), frontend hotfix (two rounds + edge-case follow-up), client Stage 2 (two rounds) — no unresolved critical/high/medium defects; accepted limitations recorded in `known-issues.md` and the review addendum.
- Bounded live GeeksforGeeks engine smoke (temporary test, removed afterward; outputs under `%TEMP%\opencode\gfg-smoke-stage2-off\run` and `...-on\run`, `max_depth=2`, `max_pages=20`, `request_delay_ms=250`, `js_mode=never`): both runs `completed`, 20 done / 0 failed, 1787 skipped, 4 active subdomains (`www` root 1867 discovered/20 crawled, `assets` 28/0, `media` 151/0, `practice` 1/0), links internal 2626 / external 102 / excluded 0, CSVs exported with headers, done hosts only `www.geeksforgeeks.org` (no external fetch). Robots off: 0 robots requests/cache; robots on: cached `rules` for `www` (681 bytes), `robots_skipped=1` (`https://www.geeksforgeeks.org/connect/home` skipped `robots_disallowed`), no disallowed path fetched, same page/link outputs. Robots-off CSV excluded file is header-only; live exclusion itself was verified offline in crawler/client tests.
- Recorded gaps: clicked-UI E2E (KI-2), live smoke is engine-level not UI-driven (KI-3), aggregate warning counts (KI-5), Stage 4 startup reconciliation / no active handle for paused/interrupted cancel/exclude (KI-6/KI-9/KI-18), deferred retry parking and terminal-before-export crash window (KI-14/KI-15), per-event DB write / query scan performance (KI-16), same-host redirect accounting nuance (KI-17), Stage 3 pattern-set placeholder (KI-10), DPAPI canary follow-up (KI-8), CSP visual/console hardening Stage 5.

## What Landed in Stage 2 (all on `main`)

- **Crawler (`crawler/`):** URL canonicalization/PSL edge rules, RFC 9309 robots via `robotxt =0.7.0` (cached, cookieless, 408/unavailable and oversized-2xx prefix rules, scope-restricted redirects, paced, cancel/exclude-aware), HTML5 link/asset extraction via `scraper =0.29.0`, recursive BFS frontier with depth/page/include/exclude/robots caps and reasons, internal/external/excluded link CSVs with formula hardening (including leading whitespace/control), subdomain accounting and mid-run exact-host exclusion with CSV reclassification and pending-artifact cleanup, cancel, link/subdomain cursor queries with read snapshots, lease-fenced attempts/completion, `CrawlHandle::wait` no lost completion, cross-host in-scope redirects split into target-host claims with persisted `redirect_hops` schema v3 and 10-hop/loop limit, bounded reliable delivery for critical events, robots pacing and request-delay pacing, `wait` and terminal-before-export consistency (crash window tracked for U11).
- **Client (`client/`):** Stage 2 commands `list_run_subdomains`, `exclude_subdomain`, `list_run_links`, `cancel_run` wired to real crawler APIs and registered in manifest/capabilities; active handle vs `RunReader` fallback with typed missing-run errors; cancel persists terminal snapshot; delete_site serialized with start_run via manager lock; app-DB event mirror guards prevent stale terminal/paused overwrites; mirror/sync errors logged to stderr; paused/interrupted inactive runs return typed rejection until Stage 4 recovery.
- **Frontend (`frontend/`):** Stage 2 Run Details tabs, Subdomains active/excluded + consequence-rich Exclude dialog, cancel, Links explorer, scope/robots settings, Overview warnings; Stage 0–1 hotfix: C1 fault-tolerant optional bootstrap commands, numeric `AppInfo` versions (`1`/`1`), pre-snapshot event buffering/replay in seq order (incl. `batch_progress`), awaitable resubscription with retained-previous failure visibility and no handoff gap, log retention/paging beyond 500 entries, MockApi scope enum `registrable_domain`/`host_exact` + friendly labels + first-8 run-ID run dir, plain-string `describeError`, `verification_resolved(failed)` keeps pending verification, single `get_run` on embedded overview (hidden Once UI tabs do not mount), empty/loading/error states.

## Next Steps (Stage 3, when continuing)

1. Keep persistent docs updated after every agent return/gate/merge.
2. Stage 3 planning: crawler U7–U9 (flag scanning/matches/coverage, raw saving + URL-path mirroring with path safety/collision ledger/pending artifacts, JS shell detection + Chromium rendering/request interception + opt-in real-browser tests); client U5 (pattern-set CRUD/validation, matches/files queries, resolved snapshots — resolves KI-10; carry KI-8 for later DPAPI, KI-9/Stage 4, KI-6 Stage 4); frontend U5–U6 (Pattern Sets editor, Findings viewer + coverage, output toggles, JS mode, Files tab). Read the branch plans' Stage 3 units and stage contracts before delegating; sync each worktree with `main` first; one writer per worktree; independent read-only review with cheap DeepSeek model.
3. Stage 3 gate: fixture pages with literal/regex flags, SPA shell, assets produce matches, saved files, mirror paths; auto-render real Chrome/Edge opt-in test; full suites + Tauri debug build/launch smoke; bounded GeeksforGeeks smoke updated per Handbook §8; update `roadmap/known-issues/test-results/stage-3`.
4. Do not rerun the terminated Gemini reviewer. Use DeepSeek V4.1 Flash (paid `opencode-go/deepseek-v4.1-flash` or free `opencode/deepseek-v4.1-flash-free#max` fallback).

## Useful State Checks

```powershell
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' worktree list
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' log --oneline -5 main
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\crawler' status --short
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\frontend' status --short
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\client' status --short
```

Environment: Windows, Rust/cargo 1.97.1, Node 24.18.0, npm 12.0.1, Chrome 159.0.8154.59, Edge 159.0.4402.55. Use `npm.cmd`/`npx.cmd` (PowerShell blocks npm.ps1). Build frontend export before client cargo checks/Tauri builds. Public-internet tests are never part of automated suites; live smoke is explicit and bounded.
