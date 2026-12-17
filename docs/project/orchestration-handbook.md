# MultiCrawler Orchestration Handbook

This handbook lets another orchestration agent continue the project without the previous chat transcript. **Start with [current-state.md](current-state.md)** (the always-current handoff snapshot), then read this handbook with the [development constitution](ai-software-development-constitution.md), [roadmap](roadmap.md), [decisions](decisions.md), [known issues](known-issues.md), [test results](../test-results/README.md), and [stage contracts](../architecture/stage-contracts.md) before acting.

**Documentation invariant:** after every agent return, review outcome, fix, merge, gate, live smoke, build, or decision, update `current-state.md` plus whichever of roadmap / decisions / known-issues / test-results / README changed. If it is not in `docs/`, the next orchestrator does not know it.

## 1. Authority and Working Rules

- The [AI Software Development Constitution](ai-software-development-constitution.md) is binding on the orchestrator and every subagent.
- The orchestrator owns planning, delegation, integration, review resolution, acceptance, and persistent documentation. Delegation transfers work, not responsibility.
- User is unavailable during unattended development and asked for no questions: resolve minor ambiguities with conventional choices and record them in [decisions.md](decisions.md) or [known-issues.md](known-issues.md). Do not stop for non-blocking uncertainty; stop and report only if genuinely blocked by an unsafe or infeasible requirement.
- Every submission gets a critical-but-bounded analysis: inspect the actual diff/tests, require evidence or a defense for material/non-obvious choices, fix real defects, then accept sound choices without re-litigating them or spiralling into unrelated rewrites.
- At every stage, check whether safe independent work exists (reviews, QA tooling, docs, cleanup) and delegate it only if it does not touch files being modified by an active agent.
- Delegation depth: implementation/review subagents may create their own child subagents when necessary for efficiency (same approved model only, e.g. DeepSeek V4.1 Flash; one writer per worktree/branch still applies); grandchild agents may not create further subagents. Parent agents remain responsible for their children's work and handover/report to the orchestrator.

## 2. Repository, Branches, and Worktrees

- Repo: `https://github.com/ottodanp/MultiCrawler` (private, MIT). Local main checkout: `C:\Users\ottod\Big Projects\MultiCrawler`.
- `main` is the only integration branch. Long-lived working branches and ownership:
  - `crawler` owns `crawler/` (Rust crate `multicrawler-crawler`)
  - `client` owns `client/` (Tauri 2 app in `client/src-tauri/`)
  - `frontend` owns `frontend/` (Next.js 16 + Once UI 3 static app)
- Worktrees used for agent isolation (paths have no spaces):
  - `C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\crawler` → branch `crawler`
  - `C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\client` → branch `client`
  - `C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\frontend` → branch `frontend`
- One writer per worktree. Never run two implementation agents in the same worktree/branch or touch another branch's owned directory from an agent.
- Before starting a new stage in a worktree: inspect `git -C <worktree> status --short` (must be clean; investigate before discarding anything), then `git -C <worktree> merge main --no-edit` so the branch has the latest contract/plans/shared code. After the agent commits and pushes, inspect the commit and diff.
- Branch sync note: after main advances (e.g., another branch merged), future stages should merge main into their worktree before starting. Do not rewrite shared history.
- `git worktree list` shows current worktrees and HEADs. Worktree/branch refs are shared with the main repo; `git log --oneline -5 <branch>` shows committed state.
- Tauri CLI sometimes rewrites `client/src-tauri/Cargo.toml` dependency feature tables when running `tauri build`; check `git status` afterward and restore unrelated auto-formatting rather than committing it.
- Docs may be open in Obsidian (`.obsidian/` is ignored, do not delete it). If `git status` reports a docs markdown file as modified but `git diff` is empty and `git hash-object --path=<file> <file>` equals `git rev-parse HEAD:<file>`, it is a CRLF/stat-cache false positive: do not commit or discard it; `git add` only files with real content changes.

## 3. Environment and Tooling

- Windows 10/11, PowerShell. PowerShell blocks `npm.ps1`/`npx.ps1`: always use `npm.cmd` / `npx.cmd` (or `cmd /c`) for Node work.
- Installed tools (verified): Rust/cargo `1.97.1`, Node `v24.18.0`, npm `12.0.1`, Chrome `159.0.8154.59`, Edge `159.0.4402.55`. `cargo tauri` is not installed globally; use `@tauri-apps/cli` via `client/package.json` scripts.
- Reproducible installs: `npm.cmd --prefix frontend ci`, `npm.cmd --prefix client ci`. Lockfiles are committed.
- Pinned versions live in the branch plans/KTDs and package manifests; do not upgrade unrelated dependencies during focused work.

## 4. Stage Lifecycle (Orchestrator Procedure)

For every stage:

1. **Inspect state:** read roadmap/known-issues, check `git status`/worktree list, verify prior stage gate is actually complete (not just reported).
2. **Plan/delegate implementation:** one agent per branch worktree with bounded unit scope, exact files permitted, dependencies, contract and plan paths, required checks, commit/push-only-to-branch instruction, and handover requirements. Long stages should commit at coherent checkpoints, not strand all work in one end-of-stage commit.
3. **Handover gate:** verify the agent's commit exists, worktree is clean, only owned paths changed, tests were actually run (re-run key checks yourself), and any material choice/deviation has a defense.
4. **Independent review:** spawn a separate read-only reviewer on significant changes (actual diff + surrounding files + tests + plan/contract). Ask it to report concrete defects/findings and whether defenses hold. Do not use the implementer as sole authority.
5. **Resolve findings:** send precise, minimal fix requests to the implementation agent (or fix small docs/integration issues directly). Re-run checks. Do not merge with unresolved high/critical findings, failing checks, secret exposure, or weakened tests.
6. **Integrate on `main`:** merge the reviewed branch commit into main, push, then run the full relevant suite on main. Sync other worktrees from main before their next stage.
7. **Joint stage gate:** run the gate specified in the plans/stage contracts. For UI-observable behavior, use both automated tests and a real debug build/launch check where practical; record exactly what was and was not verified.
8. **Live-site gate:** once crawling features for the stage are merged, run the bounded GeeksforGeeks smoke described in §8; never add live-network calls to automated test suites.
9. **Update persistent docs before/after acceptance:** roadmap, decisions, known issues, README if commands/setup changed, and `docs/test-results/stage-N.md` with actual commands/results, review outcomes, live-smoke observations, and gate status. Use `docs/test-results/TEMPLATE.md`; never record unexecuted checks as passed. A stage is not complete until docs match reality.

### Independent review checklist

- Correctness and edge cases against the plan/contract; DTO/command/event names and snake_case shapes match the stage contract.
- Cross-branch integration (Tauri command args/DTOs vs frontend adapter; crawler API/types vs client).
- Security: untrusted crawled input rendered as plain text; no secret/credential leakage; path traversal/containment; least-privilege capabilities; no silent network egress beyond policy.
- Data integrity: migrations, transactions, fencing, atomic writes, bounded queries, idempotency.
- Resource bounds: timeouts, caps, queues, pagination, backpressure.
- Tests are meaningful, not weakened/deleted; happy path, edge, failure, and integration coverage; nothing claims to be tested without executed results.
- Scope discipline: no unrelated formatting, speculative abstractions, placeholders or fake-success responses outside explicitly planned stage placeholders.
- Constitution obligations, including handover limitations/assumptions.

### Challenge standard

For every material/non-obvious choice (schema, dependency, contract deviation, test fixture carve-out, error/retry behavior, scope shortcut), require an evidence-backed defense: alternatives considered, why correct under the plan/contract, and tests proving it. Accept sound choices promptly; issue a focused correction only for real defects or unsupported choices. Never turn review into open-ended refactoring.

## 5. Delegation Prompt Template

Every implementation agent prompt must include:

- Worktree absolute path, branch, plan path, stage/unit IDs, stage contract path, and constitution path.
- Bounded objective and in-scope features; explicit out-of-scope list; allowed directory/files and "do not touch docs/other branches/plans/contract".
- Relevant integration notes and current API facts (e.g., crawler `CrawlRunSpec` optional `run_id`/`site_id`/`batch_id`).
- Windows tooling commands and required checks (`cargo fmt/clippy/test`; `npm.cmd` scripts; Tauri debug build if in scope).
- No fake success, no placeholder implementations beyond planned stage placeholders, no weakening tests, no unrelated changes, explicit error handling, input validation, secret hygiene.
- Commit message expectations, push to `origin/<branch>`, no merge to main/no PR, clean `git status` (note ignored build output/untracked placeholder exceptions).
- Handover format: what/why, files changed, tests added/changed, exact commands and results, deviations with defense, known limitations/risks/remaining work/blockers.

Reviewer prompts must be read-only, point to the exact branch/worktree and diff range, list the key requirements, and ask for prioritized actionable findings (file:line, defect, consequence, minimal fix) plus verified-OK items and an assessment of material choices.

If an agent runs out of context or stalls: treat repository state as truth; inspect worktree status/commits/diff/tests; preserve useful uncommitted work; write a compact handover (done/remaining/failures/decisions); start a fresh agent with bounded scope; never rely on an unavailable transcript.

## 6. Contract Change Procedure

1. Change `docs/architecture/stage-contracts.md` on `main` first (DTO Reference, command/event tables, run rules, API surface), with matching plan updates where needed.
2. Commit/push `main`, then merge `main` into affected worktrees before their agents rely on the change, or send the exact contract delta to active agents.
3. Notify affected branch agents of exact field/command changes. Do not let branches invent mismatched fields.
4. Additive changes preferred; preserve existing fields/behavior. Keep frontend `types.ts`, client structs, crawler DTOs, and tests in lockstep.

## 7. Stage Gate Quick Reference

| Stage | Required integration gate |
|---|---|
| 0 | All branch builds/tests pass; Tauri debug build embeds frontend and launches. |
| 1 | Fixture root run from engine/client layers produces manifest/DB/CSVs/logs; UI tests pass; debug app launches with the real Stage 1 frontend; live GfG single-page engine smoke passes (done at Stage 1). Full clicked-UI automation still tracked as KI-2. |
| 2 | Fixture crawl produces correct internal/external/excluded CSVs, robots off/on behavior, subdomain counts + exclusion, cancel/finalization; client commands wired; frontend Run Details/Links UI verified; bounded live GfG recursive smoke with robots off and on. |
| 3 | Flag matches + coverage, raw/mirror outputs + path safety, opt-in real Chrome/Edge auto-render, UI findings/files; GfG smoke updated. |
| 4 | Per-site/app-wide concurrency, batches, cookie import/DPAPI, visible verification handshake, pause/resume/crash recovery; opt-in real browser session test; GfG smoke. |
| 5 | CSP/capability audit, accessibility manual check, security regression, NSIS offline installer on clean Windows, docs complete. |

Run full regression (`crawler` tests, `client` tests, `frontend` typecheck/lint/test/build/check:export, Tauri debug build) before declaring a stage accepted. Record exact commands/results in the handover/roadmap.

## 8. Live-Site Smoke Testing (GeeksforGeeks)

- Automated suites must stay offline. Live-site checks are orchestrator-run, bounded, and must not hammer the site.
- Target: `https://www.geeksforgeeks.org/`. Observed 2026-12-17: HTTP 200, `text/html; charset=utf-8`, ~120–123 KB, CloudFront; `robots.txt` disallows `/wp-admin/`, `/community/`, `/search/`, `/connect/`, `/content-override.php`, `/wp-content/plugins/`, some AI crawler UAs, and allows the root for `*`.
- Stage 1 live smoke (done): engine-level single seed, `max_pages=1`, `js_mode=never`, robots off → Completed, HTTP 200, 122,598 bytes; outputs under `C:\Users\ottod\AppData\Local\Temp\opencode\gfg-smoke-stage1\run`.
- Homepage anchor snapshot (for expectations, not exact assertions): 90 HTTPS anchors — 82 `www.geeksforgeeks.org`, 1 `practice.geeksforgeeks.org` (internal second host), 7 external (`geeksforgeeksapp.link` ×2, LinkedIn, Instagram, Twitter/X, Facebook, YouTube).
- How to run a bounded live smoke when no CLI exists: create a temporary integration test under the relevant worktree/crate (e.g., `crawler/tests/…_live_smoke.rs`) using `CrawlRun::start`, short timeouts, bounded `max_depth`/`max_pages`/delay, run it with `--nocapture`, inspect `run.json`/`run.db`/CSVs, then delete the temporary test so git stays clean. For Stage 2, run once with `respect_robots_txt: false` and once with `true` on a small budget (e.g., max depth 1, max pages ~15–25, delay ≥150 ms), compare internal/external/excluded CSV counts and subdomain accounting, and verify disallowed paths are not fetched when robots is on.
- Respect site terms/authorization; no CAPTCHA-solving or aggressive load; stop if blocked/challenged and record the outcome.

## 9. Current Program Snapshot (verify against repo/worktrees before acting)

**Always-current handoff lives in [current-state.md](current-state.md); read it before this section.** As of 2026-12-17, Stages 0–5 are merged, reviewed, gate-verified, and documented on `main` (final code merge `9329e4b`); no subagents are running. Remaining items are recorded optional release/manual gaps in `known-issues.md` (clicked-UI WebView2/console capture, clean-VM offline install, signing, manual accessibility/picker, Edge tests). Earlier quota/recovery notes are historical. Prior snapshot retained for context:

Earlier (pre-quota) snapshot:

- **`main`:** `c366212` (plus any later doc commits); includes merged Stage 0 and Stage 1 work from all three branches, Stage 0–1 project docs, and contract updates.
- **Stage 0:** completed and verified on `main`.
- **Stage 1:** merged and verified on `main` (crawler 49 tests, client 22 tests, frontend 49 tests, static build/check:export, Tauri debug build + 5 s launch smoke; GfG live engine smoke passed). Open limitation: no automated clicked-UI E2E (KI-2).
- **Stage 2:**
  - `crawler` branch: Stage 2 agent (U4–U6: canonicalization edge rules, RFC 9309 robots parser/cache, recursive frontier/links CSVs, subdomain stats/exclusion, cancel if needed for gate) was still running when this snapshot was written. Verify `git -C <crawler worktree> log --oneline -3` and clean status; review diff before merge.
  - `frontend` branch: Stage 2 commit `452ff1e` passed independent review with no critical/high defects. Fixes were requested for three medium live-update issues (duplicate subscribe_events on embedded RunDetail, 250 ms debounce starvation, stale pre-exclusion refetch overwriting excluded row) and two low issues (Excluded search empty-state precedence, ARIA tab completeness). A fix commit from the frontend agent is expected; verify it landed, review the diff, re-run checks, then merge. Accepted limitations: aggregate-only Overview warnings (KI-5), MockApi fixture carve-outs/approximate domain (KI-4).
  - `client` branch: Stage 2 (U4: subdomain/link queries, exclude, cancel) is blocked until crawler Stage 2 APIs land; sync client worktree with main and delegate once crawler Stage 2 is merged.
  - Stage 0–1 integration reviewer was still running; read its findings, apply client/other fixes where safe, and record unresolved items in known-issues.
- **Stages 3–5:** planned; see plans and roadmap. Next-stage agents should not start until the Stage 2 gate closes and their prerequisites (crawler APIs, frontend export) are on main.
- **Safe-work policy:** when blocked on active agents, look for independent safe tasks (read-only review, QA runbook/scripts, docs updates, test harnesses, dependency audits) and delegate/execute without touching active worktrees.

## 10. Useful Commands

```powershell
# State
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' status --short
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' worktree list
git -C '<worktree>' status --short
git -C '<worktree>' log --oneline -5

# Sync a worktree before a new stage (only when clean)
git -C '<worktree>' merge main --no-edit

# Reviewer diff (example)
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\frontend' diff 2934205..452ff1e -- frontend/

# Checks on main — build frontend/out BEFORE client cargo checks (generate_context! embeds it)
npm.cmd --prefix frontend ci
npm.cmd --prefix frontend run typecheck
npm.cmd --prefix frontend run lint
npm.cmd --prefix frontend run test
npm.cmd --prefix frontend run build
npm.cmd --prefix frontend run check:export

cargo fmt --manifest-path crawler/Cargo.toml -- --check
cargo clippy --manifest-path crawler/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --manifest-path crawler/Cargo.toml

npm.cmd --prefix client ci
cargo fmt --manifest-path client/src-tauri/Cargo.toml -- --check
cargo clippy --manifest-path client/src-tauri/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --manifest-path client/src-tauri/Cargo.toml
npm.cmd --prefix client run tauri -- build --debug --no-bundle

# Merge a reviewed branch into main (from main worktree)
git merge --no-edit <branch>
git push origin main
```

Clean up temporary live-smoke test files and output only after recording results; output directories under `%LOCALAPPDATA%\Temp\opencode\...` are external scratch, not committed.
