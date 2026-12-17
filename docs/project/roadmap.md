# MultiCrawler Roadmap and Status

This is the persistent source of truth for project status, active work, blockers, and next steps. Update it after every stage gate, review cycle, or scope decision.

## Operating Rules

- All development follows the [AI Software Development Constitution](ai-software-development-constitution.md). New orchestrators start with the [Orchestration Handbook](orchestration-handbook.md) and [documentation index](../README.md).
- `main` is the integration branch. Branch ownership: `crawler/` on `crawler`, `client/` on `client`, `frontend/` on `frontend`.
- Each stage ships one PR from each branch to `main`. A stage is complete only when all three stage changes are merged, the checks pass on `main`, and the stage gate is verified jointly.
- Implementer agents work in isolated git worktrees. The orchestrator reviews the actual changes, runs checks, and resolves findings before merging; implementation and independent review stay separate.
- Every submission is analysed critically before acceptance: identify material choices and deviations, test the evidence behind them, and require the submitter to defend any non-obvious decision. Challenge only consequential choices, not settled rules or style preferences; once a choice is shown deliberate and correct, accept it and avoid re-litigating or spiralling into unrelated rewrites.
- Automated tests never depend on the public internet. Live-site smoke tests (such as GeeksforGeeks) are run explicitly by the orchestrator against a bounded scope and recorded in [test-results](../test-results/README.md) and here.
- Verification evidence is recorded per stage in [`docs/test-results/`](../test-results/README.md) using the template; update it whenever a branch submission is verified, a finding is resolved, or a gate/live smoke is run.
- Decisions and unresolved issues are recorded in [decisions.md](decisions.md) and [known-issues.md](known-issues.md).

## Current Stage Summary

| Stage | Status | Notes |
|---|---|---|
| 0 — Foundation | Completed | Crawler crate + API skeleton, Tauri shell, Next.js/Once UI shell, contracts; merged to `main`. Checks pass; debug app launches. |
| 1 — Single-page run | Completed (automated + engine live smoke) | Run store, HTTP single-page crawl, app DB, RunManager, event channel, site editor, run launcher, overview, logs; merged to `main`. Full clicked-UI E2E remains a recorded gap (KI-2); Stage 0–1 integration defects fixed in Stage 2 hotfix. |
| 2 — Recursive crawl, subdomain exclusion, links, robots | Completed (gate passed with recorded gaps) | Crawler `c043195`, frontend `4b8a4e1` (+ earlier `74b0cb1`), client `d4fd6a7` all merged; main suites 97 crawler / 30 client / 104 frontend tests, Tauri debug build + isolated bootstrap launch smoke, bounded GeeksforGeeks robots off/on smoke passed. Gaps recorded in KI-2/3/5/6/8/9/10/14–18. |
| 3 — Flags, raw saving, mirroring, JS rendering | Planned | Follows Stage 2 gate. Needs crawler U7–U9, client U5, frontend U5–U6; browser preflight already completed (Chrome 159, Edge 159 present). |
| 4 — Sessions, concurrency, batches, resume | Planned | Follows Stage 3. Browser-assisted challenge/session tests and startup reconciliation/hop-parking/export recovery are the highest-risk work; carry KI-6/9/10/14/15/18. |
| 5 — Hardening, installer, release | Planned | NSIS `offlineInstaller`, CSP validation/accessibility/security regressions, final docs. Carry KI-16 optimization. |

## Completed Work

- Architecture and branch plans written, reviewed with independent document reviews, and merged.
- Stage 0: `crawler/` crate skeleton and frozen `Crawler Crate API (v1)`, `client/` Tauri shell with `get_app_info` and capability manifest, `frontend/` Next.js 16.5.2 + Once UI 3.7.0 static shell with typed API adapter and MockApi.
- Stage 1: per-run SQLite store, atomic exports, reqwest HTTP single-page pipeline and fixture server; app DB with site CRUD/settings, `RunManager`, event pump, directory allocation and folder commands; site editor/run launcher/live overview/log panel/event reducer.
- Stage 0–1 checks and later fixes: crawler suite grew to 97 tests; client 30 tests; frontend 104 tests across 15 files; typecheck/lint/build/check:export; Tauri debug build/launch.
- Stage 2 recovery and delivery:
  - Recovered crawler Stage 2 worktree (`f52d8c6`) and fixed review findings (`5c1866b`, `c043195`): cross-host redirect splits with persisted hop budget/loop limit (schema v3), robots cancellation/pacing/408/oversized-prefix/scope, asset→page upgrade, cleanup retry/order, snapshot/batched link queries, srcset parsing, critical event delivery, formula hardening, Set-Cookie tests.
  - Frontend Stage 0–1 integration hotfix (`6707a5a`, `2050593`, `4b8a4e1`): C1 bootstrap tolerance, numeric AppInfo versions, buffered seq replay, awaitable resubscription with failure visibility/no-gap handoff, log retention/paging, MockApi scope enum/friendly labels/first-8 run-dir suffix, plain-string errors, pending verification retention, duplicate `get_run` removal.
  - Client Stage 2 (`9fb0e67`, `d4fd6a7`): U4 commands/registration/permissions via real crawler APIs + RunReader fallback, typed missing-run/inactive errors, cancel persistence, delete/start serialization, app-DB terminal/paused event guards, stderr visibility for mirror/sync failures, tests.
  - Independent cheap-model reviews accepted all three branches after fix rounds; senior-review partial leads triaged in `docs/project/reviews/2026-12-17-senior-review-partial.md`.
- Live GeeksforGeeks Stage 2 smoke (engine-level, bounded, temp test removed): robots off and on both `completed`, 20 done/0 failed, 4 subdomains (www/assets/media/practice), external links recorded only, robots-on cached rules and skipped `/connect/home` (`robots_disallowed`), no disallowed/external host fetched. Outputs under `%TEMP%\opencode\gfg-smoke-stage2-off\run` and `...-on\run`.
- Validated real build smoke: fresh debug exe built on `main`; isolated-env launch rendered Dashboard with backend contract v1 / counts / version and no error banner (window capture; no clicked UI automation).

## Active Work

**Stage 3 implementation in progress (DeepSeek V4.1 Flash agents):** crawler U7–U9 in `...\mc-worktrees\crawler` (branch `crawler`), frontend U5–U6 in `...\mc-worktrees\frontend` (branch `frontend`), both pushed to origin branches pending review/merge; client U5 queued until crawler Stage 3 merges (then sync client worktree, implement, review, merge). See `current-state.md` for live state.

## Blocked Work

None for Stage 2. Stage 3 agents may start after syncing worktrees with `main`; Stage 4 carries paused/interrupted cancel/exclude and reconciliation gaps until crawler resume/path controls land.

## Next Steps

1. Start Stage 3 from `main`: crawler U7–U9 (flags/matches/coverage, raw save + mirror path safety, shell detection + browser rendering), client U5 (pattern-set persistence/validation, matches/files queries, resolved snapshots — remove KI-10 placeholder), frontend U5–U6 (Pattern Sets, Findings + coverage, output toggles, JS mode, Files).
2. Use DeepSeek V4.1 Flash for implementation/review (free fallback allowed); never rerun the expensive Gemini reviewer; one writer per worktree and independent review before merge.
3. Stage 3 gate: fixture flags/SPA/assets, real Chrome/Edge opt-in render test, full suites, Tauri debug build/launch, bounded GeeksforGeeks smoke per Handbook §8, docs updates.
4. Resolve/retire known issues at their planned stages: KI-6/9/14/15/18 in Stage 4/U11–U12; KI-8 with DPAPI U6; KI-16 optimization after measurement; KI-2/3/5/11/17 remain recorded gaps unless scope changes.
