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
| 2 — Recursive crawl, subdomain exclusion, links, robots | Completed (gate passed with recorded gaps) | All three branches merged; 97 crawler / 30 client / 104 frontend tests at gate (now grown by Stage 3), Tauri debug build + isolated bootstrap launch smoke, bounded GeeksforGeeks robots off/on smoke passed. Gaps recorded in KI-2..6/8/9/14–18. |
| 3 — Flags, raw saving, mirroring, JS rendering | Completed (gate passed with recorded gaps) | Crawler `a34068e`/`935d681` merged at `14f7e5c`, frontend `36fe9f0` merged at `9070fc5`, client `940d5a5` merged at `940d5a5`. 168 crawler tests + 2 real Chrome opt-in tests, 42 client, 151 frontend; Tauri debug build + launch smoke; bounded GeeksforGeeks flags/raw/mirror smoke passed. Gaps: KI-2/3 clicked-UI/live UI, Edge not separately launched, KI-19/20. |
| 4 — Sessions, concurrency, batches, resume | In progress | Stage 4 agents implementing crawler U10 (session bridge/challenge/browser-only), client U6 (batch/gate, pause/resume, reconciliation, shutdown, history, DPAPI secrets), frontend U7 (session settings/cookie import/verification UI) in parallel. Follow-ups: crawler U11 (pause/resume/crash/storage recovery, concurrency), client U7 (verification commands), frontend U8 (batch composer/overview/history/controls). Carry KI-6/9/14/15/18 and Stage 3 residual lows. |
| 5 — Hardening, installer, release | Planned | NSIS `offlineInstaller`, CSP/console/accessibility/security regressions, final docs, interactive clicked-UI validation (KI-2), carry KI-16 optimization. |

## Completed Work

- Architecture and branch plans written, reviewed with independent document reviews, and merged.
- Stage 0: `crawler/` crate skeleton and frozen `Crawler Crate API (v1)`, `client/` Tauri shell with `get_app_info` and capability manifest, `frontend/` Next.js 16.5.2 + Once UI 3.7.0 static shell with typed API adapter and MockApi.
- Stage 1: per-run SQLite store, atomic exports, reqwest HTTP single-page pipeline and fixture server; app DB with site CRUD/settings, `RunManager`, event pump, directory allocation and folder commands; site editor/run launcher/live overview/log panel/event reducer.
- Stage 2: URL canonicalization/PSL, RFC 9309 robots (`robotxt 0.7.0`), recursive frontier/link CSVs/HTML extraction (`scraper 0.29.0`), subdomain accounting/exclusion/cancel, per-origin pacing/filters, fenced attempts/links, cross-host redirects with persisted hop limit/loop detection (schema v3), critical event delivery, CSV hardening; client U4 commands/permissions + terminal/paused mirror guards + delete/start lock + stderr visibility; frontend Stage 2 UI + Stage 0–1 hotfixes (C1, numeric AppInfo, buffered replay, awaitable resubscription/no-gap handoff, log retention/paging, MockApi scope enum, plain-string errors, pending verification retention, single `get_run`).
- Stage 3 delivery:
  - Crawler U7–U9: bounded flag scanner/matches/coverage + `flags/matches.jsonl`; raw saving + URL-path mirroring/collision ledger/pending artifacts/CSS assets/safe files queries; JS shell classifier + `chromiumoxide` rendering/interception/pacing/cancellation/profile prefs + opt-in real Chrome tests; schema v4. Review fixed cross-host rendered/asset mirror ownership, render+gate deadlock during robots fetch, exclusion/publish race, asset URL patterns, cross-host browser final-host accounting, profile password/autofill prefs, mirror charset metadata, render pacing budget, and lows.
  - Client U5: app DB schema v2 `pattern_sets` CRUD/validation; resolved pattern-set snapshots (KI-10 resolved); `list_run_matches`/`list_run_files` commands + permissions; `save_site` pattern-reference validation/trim; legacy/corrupt-row wording/tests.
  - Frontend U5/U6: real Pattern Sets library/editor/delete/site selector + Findings/coverage/output toggles/JS mode/Files tab; config retry, pattern-set loading/selected IDs/stale guards, load-more and duplicate error fixes, MockApi snapshot/per-run matches/validation parity, `AppInfo.schema_version` 2 fixture.
- Validated builds: fresh Stage 3 Tauri debug binary (`client/src-tauri/target/debug/multicrawler-client.exe`) built on `main`, launched with isolated env; capture showed Dashboard with backend values and no error banner. Interactive clicks/console/visual layout remain unautomated (KI-2).
- Live smokes (engine-level, bounded, temp tests removed):
  - Stage 2 (`%TEMP%\opencode\gfg-smoke-stage2-{off,on}\run`): robots off/on, 20 done, 4 subdomains, 2626 internal/102 external links, robots cache + `/connect/home` robots-disallowed skip on robots-on.
  - Stage 3 (`%TEMP%\opencode\gfg-smoke-stage3\run`): robots on, pattern set literal/regex, raw+mirror on, max_pages 3 → completed, 2 matches over 3 scanned pages, 3 saved raw files, 136 mirrored files, 12 external links, no external host fetched.

## Active Work

**Stage 4 implementation in progress (3 agents in parallel, one writer per branch):**
- crawler U10 merged to `main` `48c0798` (215 tests + 3 ignored). U11 returned `b4f903d` (234 tests + 3 ignored); review found 1 HIGH (verification/retry state unsafe with worker pool), 5 MEDIUM (paused exclude ack timeout, resume session harvest/TTL failure, flaky TTL test/wall fallback, AppClose gap, robots pacing before gate) + lows; contract additive `pause_with_reason` landed; fixes returned `93d58ff` (schema v6 internal trigger URL, 254 tests x3 + 4 ignored real-browser passed); RunReader pre-v6 compat fixed `0a9b764`; delta review accepted and crawler U10+U11 merged to `main` `bddf0ce` (256 tests + 4 ignored real-browser passed, schema v6 internal trigger columns, pause_with_reason + RunReader legacy compat). Client final U11 sync/pause_with_reason `b34a0c9` (AppClose tests pass); delta review found MEDIUM launch_batch TOCTOU (just-finished run rejected domain_in_use); fixed `97b0fa0` (96/96 tests x2, batch_manager 21/21 x5); final delta check then merge client + Stage 4 gate. Client low hardening returned `dc186e4` (88/93 pass, 5 blocked only U11 stubs). After U11 acceptance: merge crawler U11, sync client, rerun all client tests/strengthen paused-resume assertions, merge client, Stage 4 gate.
- client U6 fixes accepted (`b1aa545`); client U7 review found no critical/high/medium; accepted at `00a9301` (81/86 pass, 5 blocked only crawler U11 pause/resume stubs); sync U11 + rerun tests and optional low hardening after crawler merge.
- frontend U7 merged to `main` `10729a6` (`1ab2e64`, 21 files/213 tests, delta review clean). U8 review fixes `55b958f` (26 files/257 tests) accepted on delta review; frontend Stage 4 U7+U8 merged to `main` `db80b6d`. Frontend Stage 4 complete; Stage 5 U9 remains.

Stage 3 gate is complete. Independent read-only review required for each branch before merge; update persistent docs after every return/fix/merge/gate.

## Blocked Work

None for Stage 3. Stage 4 must carry: paused/interrupted cancel/exclude without active handle and startup reconciliation (KI-6/KI-18), typable visible mirror/sync failure visibility + DPAPI canary (KI-8/KI-9), durable parked retries (KI-14), terminal-before-export crash consistency (KI-15), persisted event sequence fencing for resume (KI-18). Stage 3 residual browser lows recorded in KI-20; legacy pattern-set reference rows in KI-19.

## Next Steps

1. Start Stage 4 from `main`: crawler U10–U11 (cookie/session bridge, challenge handshake, browser-only fallback, concurrency gates, pause/resume/cancel, crash/storage recovery, export regeneration, parked retries); client U6–U7 (batch/gate launch, DPAPI cookie secrets, pause/resume/cancel, startup reconciliation, history, verification commands), frontend U7–U8 (session/cookie import + verification UI, batch/history). Read Stage 4 units/KTDs/contracts, sync worktrees, delegate with DeepSeek V4.1 Flash, review independently.
2. Stage 4 gate: real-browser opt-in session/challenge tests, two-site concurrency caps, pause/resume/crash recovery, DPAPI canary tests, full suites, Tauri debug build/launch, bounded GeeksforGeeks smoke, docs update.
3. Stage 5: NSIS installer, CSP/console/interactive clicked-UI validation (KI-2/KI-3), security/accessibility regressions, final docs; retire KI-5/16/19/20 as appropriate.
