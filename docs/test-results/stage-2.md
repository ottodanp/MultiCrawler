# Stage 2 — Recursive Crawl, Links, Robots, and Subdomain Exclusion Test Results

**Status:** In progress
**Last updated:** 2026-12-17
**Main integration commits:** frontend `74b0cb1` merged at `e7ea24d`; docs/contract follow-ups at `db7c5bc` / `3593f9d`; crawler/client Stage 2 pending

**Current testable-build status:** No validated GUI build yet. The existing debug binary predates Stage 2 and real-app bootstrap is blocked by critical frontend finding C1 until the hotfix lands; rebuild and verify after merges. See [current-state.md](../project/current-state.md).

## Merged Branch Work

| Branch | Commit | Scope | Independent review |
|---|---|---|---|
| frontend | `452ff1e` + fix `74b0cb1` | U3/U4: Run Details tabs, Subdomains active/excluded + Exclude dialog, cancel-run control, Links explorer, scope/robots settings, Overview warnings | Independent read-only review found no critical/high defects; three medium live-update issues and two low issues fixed in `74b0cb1`, with regression tests and comments for accepted limitations. |
| crawler | pending | U4–U6: canonicalization edge rules, RFC 9309 robots parser/cache, recursive frontier/link CSVs, subdomain accounting/exclusion, cancel if needed | Agent running; independent review required before merge. |
| client | not started (blocked) | U4: subdomain/link queries, exclude, cancel commands | Waiting for crawler Stage 2 APIs. |

## Checks Executed (Frontend Stage 2 + fixes)

| Check | Command | Result | Run by / where |
|---|---|---|---|
| Frontend typecheck | `npm.cmd --prefix frontend run typecheck` | Passed on `main` after merge `e7ea24d` | Orchestrator on `main` |
| Frontend lint | `npm.cmd --prefix frontend run lint` | Passed (0 errors/warnings) on `main` | Orchestrator on `main` |
| Frontend tests | `npm.cmd --prefix frontend run test` | Passed on `main`: 13 files, 82 tests | Orchestrator on `main` |
| Frontend static build | `npm.cmd --prefix frontend run build` | Passed (Next 16.5.2 Turbopack) | Orchestrator on `main` |
| Export scan | `npm.cmd --prefix frontend run check:export` | Passed: 4 HTML, 4 CSS, 19 JS; 84 local asset refs; no remote refs | Orchestrator on `main` |
| Crawler Stage 2 recovery inspection | fmt / clippy / test in `...\mc-worktrees\crawler\crawler` while uncommitted | Passed on 2026-12-17: fmt/clippy clean; 79 tests (5+7+13+9+17+8+5+8+7), 0 failed. Still uncommitted/needs missing review fixes before merge. | Orchestrator recovery scan |
| Client Stage 2 checks | fmt / clippy / test | Not started | — |
| Tauri build + Stage 2 smoke | debug build + live UI/client flow | Pending client Stage 2 | — |

## Stage Gate

- [x] Frontend Stage 2 merged after review and fixes
- [ ] Crawler Stage 2 reviewed and merged
- [ ] Client Stage 2 implemented, reviewed, and merged
- [ ] Full relevant suites pass on `main` for all three components
- [ ] Stage 2 joint gate and live GeeksforGeeks smoke (robots off and on)
- [ ] Roadmap / known issues updated

**Gate result:** Not yet run.

## Live-Site Smoke

Pending crawler Stage 2. Planned bounded run against `https://www.geeksforgeeks.org/`: small depth/page budget, delay ≥150 ms, once robots off and once robots on; verify internal/external/excluded CSV classifications, subdomain accounting, and no disallowed paths fetched when robots is on. Homepage snapshot for expectations: 90 anchors (82 `www.geeksforgeeks.org`, 1 `practice.geeksforgeeks.org`, 7 external).

## Not Verified / Known Gaps

- Crawler Stage 2 and client Stage 2 not yet complete.
- No clicked-UI Stage 2 smoke yet (KI-2).
- Overview warnings use aggregate `skipped`/`failed` counts; per-reason contract fields absent (KI-5).
- MockApi fixture-only approximations documented in KI-4.
- Observed limitation from frontend fix: 120 ms refetch debounce addresses the contract's 250 ms coalesced cadence; arbitrary sub-120 ms event streams are outside contract behavior. No trailing max-wait was added.

## Related Issues and Decisions

- D15 (bounded challenge-and-defense acceptance); KI-2, KI-4, KI-5.
