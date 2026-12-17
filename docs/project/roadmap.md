# MultiCrawler Roadmap and Status

This is the persistent source of truth for project status, active work, blockers, and next steps. Update it after every stage gate, review cycle, or scope decision.

## Operating Rules

- All development follows the [AI Software Development Constitution](ai-software-development-constitution.md). New orchestrators start with the [Orchestration Handbook](orchestration-handbook.md) and [documentation index](../README.md).
- `main` is the integration branch. Branch ownership: `crawler/` on `crawler`, `client/` on `client`, `frontend/` on `frontend`.
- Each stage ships one PR from each branch to `main`. A stage is complete only when all three stage changes are merged, the checks pass on `main`, and the stage gate is verified jointly.
- Implementer agents work in isolated git worktrees; orchestrator reviews actual changes, runs checks, and resolves findings before merging. Implementation and independent review stay separate.
- Every submission is analysed critically before acceptance: identify material choices/deviations, test evidence, and require defense of non-obvious decisions; once a choice is shown deliberate and correct, accept it without re-litigating into unrelated rewrites.
- Automated tests never depend on the public internet. Live-site smoke tests (bounded GeeksforGeeks) are run explicitly by the orchestrator and recorded in [test-results](../test-results/README.md) and here.
- Verification evidence is recorded per stage in [`docs/test-results/`](../test-results/README.md) using the template; update it whenever a branch submission is verified, a finding is resolved, or a gate/live smoke is run.
- Decisions and unresolved issues are recorded in [decisions.md](decisions.md) and [known-issues.md](known-issues.md).

## Current Stage Summary

| Stage | Status | Notes |
|---|---|---|
| 0 — Foundation | Completed | Crawler crate/API skeleton, Tauri shell, Next.js/Once UI shell, contracts; merged to `main`. Checks pass; debug app launches. |
| 1 — Single-page run | Completed (automated + engine live smoke) | Run store, HTTP single-page crawl, app DB, RunManager, event channel, site editor, launcher, overview, logs; merged. Clicked-UI E2E remains KI-2; Stage 0–1 integration defects fixed in later hotfixes. |
| 2 — Recursive crawl, subdomain exclusion, links, robots | Completed (gate passed with recorded gaps) | All branches merged; 97 crawler / 30 client / 104 frontend tests at gate (grown later); Tauri debug build + launch smoke; bounded GeeksforGeeks robots off/on smoke. Gaps KI-2..6/8/9/14–18. |
| 3 — Flags, raw saving, mirroring, JS rendering | Completed (gate passed with recorded gaps) | Crawler `a34068e`/`935d681` merged `14f7e5c`, frontend `36fe9f0` merged `9070fc5`, client `940d5a5`; 168 crawler + 2 real Chrome, 42 client, 151 frontend; Tauri build/launch; bounded GfG flags/raw/mirror smoke. Gaps KI-2/3, Edge not separately launched, KI-19/20. |
| 4 — Sessions, concurrency, batches, resume | Completed (gate passed with recorded gaps) | Final code merge `e38f6b7`: crawler U10/U11 (`88a00e7`/`37dff2c`/`b4f903d`/`93d58ff`/`0a9b764`), frontend U7/U8 (`1ab2e64`/`55b958f`), client U6/U7 (`b34a0c9`/`97b0fa0`/`67226a2`). 256 crawler + 4 real Chrome, 97 client, 257 frontend; Tauri debug build + isolated launch capture (schema v3); bounded GfG pause/resume + cancel smoke. Gaps: clicked-UI/live verification KI-2/3, Edge real tests, KI-21/22 residuals. |
| 5 — Hardening, installer, release | In progress | Stage 5 agents running in parallel on synced worktrees `b1bc9e6`: crawler U12 (property/security/1,000-page/reconciliation hardening, README), client U8 (`save_app_settings`/`pick_output_root`, CSP/capability audit, shutdown polish, NSIS `offlineInstaller`, README), frontend U9 (Settings view save/picker, ErrorBoundary/empty states/polish, accessibility/XSS/CSP regressions, README). Carry KI-2/3/5/8/9/15/16/20/21/22. |

## Completed Work

- Architecture, branch plans, and shared contracts written/reviewed/merged.
- Stages 0–3 complete with gates passed and documented (see [stage-3.md](../test-results/stage-3.md) and earlier).
- **Stage 4 delivery:**
  - **Crawler U10–U11:** cookie/CDP session bridge, imported-cookie precedence/TTL profile re-harvest/UA replay, secret redaction, challenge detection + user-driven visible verification handshake/attempts/browser-only/blocked-origin lifecycle, pending verification persistence; worker pool bounded by per-site + shared RequestGate with live limit updates, pacing after gate, fair BFS/host rotation, render slot accounting, durable retry parking, pause/pause_with_reason/cancel/resume, ownership lock, orphan/artifact/tmp recovery, stale export regen, event seq seeding, session restore, storage-error recovery, hidden deterministic test hooks; run.db schemas v5/v6 additive.
  - **Client U6–U7:** app DB schema v3 `runs.last_event_seq` fencing + pause-reason authority, batch launch/atomic validation/rollback/shared gate/output root retention, get_batch/batch_progress, pause/resume/cancel, startup reconciliation, concurrent bounded AppClose shutdown, list_runs history pagination/filters, DPAPI CurrentUser cookie store/session status/clear/profile cleanup with reparse containment and canary/junction tests, verification commands/ACL, pending overlays and host-matched clearing, batch launch TOCTOU fix, test lock/artifact wait hardening.
  - **Frontend U7–U8:** site Session settings/cookie import/status, shell verification alert/drawer/queue/run banner, waiting/failed/retry states, refresh/epoch fencing for list_runs/getRun/getBatch, Dashboard inline Batch Composer/GlobalConcurrencyField, BatchOverview/BatchHeader/active-batch shortcut, RunControls + pause_reason copy/storage guidance, HistoryView filters/pagination/open folder, shell RecoveryBanner across routes with confirm Resume/View partial/Cancel, MockApi Stage 4 fixtures, 257 tests.
- **Validated build:** Tauri debug binary built on `main` after Stage 4 merges (`client/src-tauri/target/debug/multicrawler-client.exe`), launched isolated; capture at `%TEMP%\opencode\mc-launch-smoke-stage4.png` showing Dashboard + Batch composer + Verification alert with backend values and no error banner; app.db user_version 3 with last_event_seq. Interactive WebView checks remain KI-2.
- **Live smokes:** Stage 4 engine-level GfG pause/resume (`%TEMP%\opencode\gfg-smoke-stage4\pause-resume\run`: paused after first done -> resumed completed, done 4, 0 in_flight, events seq 1..17 pre-max 8 -> resumed 9, export_generation 2, internal 806/external 18 links) and cancel (`...\cancel\run`: cancelled, done 1, 0 in_flight, partial CSVs/log, repeat cancel rejected). No live challenge occurred.

## Active Work

**Stage 5 implementation in progress (3 agents in parallel, one writer per branch):**
- crawler U12 returned `292e055`/`60e3392` (property/redaction/1000-page/multi-subdomain hardening tests, README, removed unused tracing + stale NotImplemented variant; 265 passed + 4 ignored real-browser passed); review found MEDIUM flaky stage2_exclusion ordering; fixed `1a16f62` (per_site_concurrency=1 + delay, 10/10 isolated + 3x full 265 pass; 1000-page timeout 120s; README wording; real-browser helper teardown wait 20s); delta accepted, merged to `main` `a166521`. Gate rerun exposed crawler resume-state async transition race + client event-wait race; crawler fixed `8ca46fb`/`88f8bf8` (synchronous state/emit before resume return + tests, stage3_flags ordering flake pinned; 268 pass x2 + 4 real-browser); delta clean, merged `1358fb6`. Client event-wait test hardening returned `88f572c` (109/109 x3, isolated flakes x5 each pass); delta check then merge + release rebuild + installed smoke.
- client U8 returned `645567f` (`save_app_settings`/`pick_output_root`, final CSP/capabilities, removeUnusedCommands, NSIS offlineInstaller, README; 107 tests, debug build+isolated capture passed, release NSIS `MultiCrawler_0.1.0_x64-setup.exe` 307,396,200 bytes built); review found HIGH CSP style-nonce/unsafe-inline interaction blocking inline style attrs; fixed `1ed028b` with `style-src-attr 'unsafe-inline'` + CSP regression/negative-control/debug styled launch (109 tests); delta review clean, merged to `main` `ac4da53`. Final CSP/export revalidation, release rebuild, installed smoke remain gate work.
- frontend U9 returned `0decff6`/`0708794`, review fix `a3a78b2` (304 tests) delta clean; merged to `main` `1298f6a`. Frontend Stage 5 complete.

Stage 4 gate is complete; independent review, fixes, integration, release installer/installed smoke, and Stage 5 gate follow. Update persistent docs after every agent return/fix/merge/gate.

## Blocked Work

None for Stage 4. Stage 5 must carry: clicked-UI Tauri E2E and interactive WebView verification (KI-2/KI-3), Edge-specific real-browser coverage and quiet-render/robots timing edges (KI-20), residual Stage 4 lows (KI-21/KI-22), aggregate warning counts contract gap if desired (KI-5), legacy pattern-set/site repair edge (KI-19), per-event SQLite optimization (KI-16), terminal-before-export repair path on startup (KI-15), same-host redirect accounting nuance (KI-17).

## Next Steps

1. Stage 5 from `main`: crawler U12 (property/security suites, canary scans, 1,000-page fixture, README); client U8 (`save_app_settings`/`pick_output_root`/Settings commands, CSP/capabilities audit, clean shutdown polish, NSIS `offlineInstaller`, installer/README); frontend U9 (Settings view real save/picker, error boundary/empty/polish, XSS/CSP/accessibility regressions, README). Sync worktrees, delegate with DeepSeek V4.1 Flash, independent read-only review before merges.
2. Stage 5 gate: CSP/capability/security regression audit, adversarial fixtures in jsdom + installed WebView, accessibility manual check, offline NSIS installer built/installed per-user on clean Windows, installed Stage 1–4 smoke path, full suites + opt-in real-browser (Chrome/Edge), bounded GfG smoke, docs update; retire KI-2/3/5/8/9/15/16/20/21/22 where resolved.
3. Persistent docs invariant: update `current-state.md` plus roadmap/decisions/known-issues/test-results/README after every return/fix/merge/gate/build.
