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

- **Crawler Stage 2 agent:** U4–U6 implementation plus Stage 0–1 review fixes routed to it (`CrawlHandle::wait` lost-completion race, retry parking/`next_attempt_at`, lease-fenced attempts/links, multi-hop redirect source URL/canonicalization, first non-empty anchor merge, seed/redirect pacing & filters, terminal-before-export consistency). Includes tests and per-finding disposition.
- **Frontend hotfix agent:** fixing Stage 0–1 review defects that survived Stage 2 — critical real-Tauri bootstrap calling unregistered Stage 3/4 commands in `Promise.all`, numeric `contract_version`, pre-snapshot event ordering race, awaitable/failure-visible resubscription, >500 log older-page loss, MockApi scope enum/run-dir suffix divergences, and plain-string Tauri errors; tests required.
- **Stage 0–1 integration review:** completed; critical/high/medium findings routed to crawler/frontend hotfixes or recorded in `known-issues.md` (KI-1, KI-6..KI-10). Re-verify after fixes land.
- **Stage 2 progress:** frontend Stage 2 fixes (`74b0cb1`, 13 files/82 tests) merged at `e7ea24d`; main checks passed (typecheck, lint, 82 tests, build, check:export). `known-issues`/test-results updated (`b618079`). Contract DTO types clarified (`db7c5bc`).

## Blocked Work

- **Client Stage 2 (U4):** depends on crawler Stage 2 `CrawlHandle`/`RunReader` subdomain, link, exclusion, and cancel APIs.
- **Stage 2 integration gate:** pending both active Stage 2 agents and independent review.
- **Stages 3–5:** depend on earlier stage gates.

## Next Steps

1. Review and integrate crawler Stage 2 and frontend Stage 2 after their agents finish; run independent review before merging.
2. Launch client Stage 2 once crawler Stage 2 is merged; run the full Stage 2 gate on `main`.
3. Run a bounded recursive live smoke against GeeksforGeeks (robots off and robots on) and record results.
4. Resolve Stage 0–1 review findings and the `AppInfo.contract_version` type mismatch.
5. At each stage boundary, reassess whether independent safe work (review, QA tooling, docs) can be delegated in parallel without file conflicts.
