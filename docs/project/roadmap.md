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
| 1 — Single-page run | Completed (automated + engine live smoke) | Run store, HTTP single-page crawl, app DB, RunManager, event channel, site editor, run launcher, overview, logs; merged to `main`. Crawler live smoke against GeeksforGeeks passed. Full automated clicked-UI E2E is still a gap. |
| 2 — Recursive crawl, subdomain exclusion, links, robots | In progress | `crawler` agent implementing U4–U6; `frontend` agent implementing U3–U4. `client` Stage 2 is blocked until crawler Stage 2 APIs land. Gate pending. |
| 3 — Flags, raw saving, mirroring, JS rendering | Planned | Follows Stage 2 gate. Needs browser preflight already completed (Chrome 159, Edge 159 present). |
| 4 — Sessions, concurrency, batches, resume | Planned | Follows Stage 3. Browser-assisted challenge/session tests are the highest-risk area. |
| 5 — Hardening, installer, release | Planned | NSIS `offlineInstaller`, CSP validation, accessibility and security regressions, final docs. |

## Completed Work

- Architecture and branch plans written, reviewed with independent document reviews, and merged.
- Stage 0: `crawler/` crate skeleton and frozen `Crawler Crate API (v1)`, `client/` Tauri shell with `get_app_info` and capability manifest, `frontend/` Next.js 16.5.2 + Once UI 3.7.0 static shell with typed API adapter and MockApi.
- Stage 1: per-run SQLite store, atomic exports, reqwest HTTP single-page pipeline and fixture server; app DB with site CRUD/settings, `RunManager`, event pump, directory allocation and folder commands; site editor/run launcher/live overview/log panel/event reducer.
- Stage 0–1 checks on `main`: crawler 49 tests, client 22 tests, frontend 49 tests, typecheck, lint, static build, `check:export`, Tauri debug build and 5-second launch smoke.
- Live engine smoke (Stage 1, orchestrator-run): `https://www.geeksforgeeks.org/` returned HTTP 200 (122,598 bytes), run completed with 1 done, 0 failed; manifest and outputs validated.
- Stage 2 preparation: installed Chrome `159.0.8154.59` and Edge `159.0.4402.55`; GeeksforGeeks homepage captured with 90 HTTPS anchors (82 `www.geeksforgeeks.org`, 1 `practice.geeksforgeeks.org`, 7 external).

## Active Work

**No active subagents.** All OpenCode Go agents stopped on 2026-12-17 due the 5-hour provider usage limit (HTTP 429). See [current-state.md](current-state.md) for the live recovery queue.

- **Stopped — Crawler Stage 2 + Stage 0–1 review fixes:** extensive uncommitted work remains in the crawler worktree; recovery scan confirms fmt/clippy/tests pass (79) with `robotxt 0.7.0` + `scraper 0.29.0`, but review fixes for `wait` completion, fenced attempts, redirect source hop, and non-empty anchor merge are still missing (retry parking may defer to U11). Not committed; must be finished, reviewed, merged; do not reset/discard.
- **Stopped — Frontend hotfix:** no commits; worktree clean. Critical C1 (real-Tauri bootstrap calling unregistered Stage 3/4 commands), numeric `contract_version`, event/snapshot race, resubscription await/errors, log older-page loss, MockApi scope/run-dir suffix, and plain-string error handling are still open.
- **Stopped — Senior cross-branch reviewer (`gemini-4-argon#high`):** ended at 429 before a final report; cost `$2.2389`. Partial intermediate leads are saved in [reviews/2026-12-17-senior-review-partial.md](reviews/2026-12-17-senior-review-partial.md). Do not rerun that expensive agent.
- **Completed earlier:** frontend Stage 2 (`452ff1e` + fixes `74b0cb1`) merged at `e7ea24d`, 13 files / 82 tests passing on `main`; Stage 0–1 integration review findings recorded in KI-1, KI-6..KI-13; contract DTO clarifications at `db7c5bc`.

## Blocked Work

- **Crawler Stage 2:** stalled by quota; uncommitted work must be recovered/verified first.
- **Frontend hotfix:** stalled by quota; critical C1 remains unfixed on `main`.
- **Client Stage 2 (U4):** blocked on crawler Stage 2 APIs.
- **Stage 2 gate and stages 3–5:** blocked until recovery completes.

## Next Steps

1. Recover/verify crawler worktree partial Stage 2 work (compile/tests/diff review) and finish it with cost-effective/free agents or directly; do not discard.
2. Re-run/replace the frontend integration hotfix; verify C1 and other Stage 0–1 fixes on `main`.
3. Merge crawler Stage 2, sync client worktree, delegate client Stage 2 (U4) within quota/cost limits.
4. Run Stage 2 gate + fresh Tauri bootstrap smoke + bounded GeeksforGeeks recursive smoke (robots off/on).
5. Verify senior-review partial leads with targeted tests and fix confirmed defects (event-pump/monitor DB race, skip-as-error, `try_send` loss, reducer pending clearing, cookie/CSV redaction, duplicate fetch/tab mounting).
6. At each boundary, prefer safe parallel work using cost-effective models; keep docs/current-state updated.
