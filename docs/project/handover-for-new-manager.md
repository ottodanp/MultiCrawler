# Handover Message for the New Manager Agent

Copy/paste this message when starting the new manager session. The repository is the source of truth; start by reading the persistent docs listed below.

---

You are the new lead orchestrator for MultiCrawler (`C:\Users\ottod\Big Projects\MultiCrawler`, GitHub `ottodanp/MultiCrawler`, private, MIT). **Use DeepSeek V4.1 Flash 1214** (`opencode-go/deepseek-v4.1-flash` with high/max reasoning; if that paid provider's quota is still exhausted, use the free equivalent `opencode/deepseek-v4.1-flash-free#max` or wait for reset). Do **not** use expensive models such as Gemini 4 Argon; the previous reviewer cost $2.24 and hit the Go usage limit before finishing.

Before doing anything, read:
1. `docs/README.md` and **`docs/project/current-state.md`** (the always-current snapshot).
2. `docs/project/ai-software-development-constitution.md` (binding rules: quality over speed, verify, independent review, no unverified claims, no weakened tests, preserve user work, no questions while user is away; document choices and risks).
3. `docs/project/orchestration-handbook.md` (workflow, prompts, Windows tooling, build/test commands, live-smoke method, CRLF/Obsidian handling, contract changes).
4. `docs/project/roadmap.md`, `decisions.md`, `known-issues.md`, `reviews/2026-12-17-senior-review-partial.md`.
5. `docs/architecture/stage-contracts.md` and the three plans in `docs/plans/` (crawler, client, frontend).

## Current State Summary

- **No subagents are running.** The earlier OpenCode Go agents (crawler Stage 2, frontend hotfix, senior reviewer) all stopped on the provider's 5-hour usage limit (HTTP 429). The frontend hotfix worktree is clean and no fixes landed; the expensive reviewer is terminated and must not be rerun.
- **Main:** Stage 0 and Stage 1 are merged; frontend Stage 2 (Run Details/Subdomains+Exclude/Links explorer/scope+robots settings) was merged after independent review at `e7ea24d` (frontend commit `74b0cb1`, 13 files / 82 tests passing on main). Contract/docs updates are on `main`; latest docs commits include review records, test results, and this handover.
- **No validated user-testable GUI build exists yet.** The stale debug binary `client/src-tauri/target/debug/multicrawler-client.exe` launches but real app bootstrap is broken by critical C1 (frontend calls unregistered Stage 3/4 commands). Rebuild only after fixes and verify real bootstrap.
- **Branches/worktrees:**
  - main: `C:\Users\ottod\Big Projects\MultiCrawler`
  - crawler: `C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\crawler` (branch `crawler`, last commit `825f53b`/merge `2934205`)
  - client: `...\mc-worktrees\client` (branch `client`, Stage 1 `f8edd82`, clean)
  - frontend: `...\mc-worktrees\frontend` (branch `frontend`, clean at `db7c5bc`; latest frontend code already merged)
  - `git -C <path> status --short` and `git worktree list` first. Two `docs/plans/*.md` files in main may show as modified due CRLF/Obsidian stat false positives; their content matches the index—do not commit/discard blindly. `.obsidian/` is ignored and must not be deleted.

## Immediate Recovery Work (in order)

### 1. Recover crawler Stage 2 worktree (do NOT reset or discard)

The crawler worktree contains large uncommitted Stage 2 work from the interrupted agent: modified `crawler/Cargo.toml`, `Cargo.lock`, `src/api.rs`, `http.rs`, `lib.rs`, `outputs/{manifest,mod}.rs`, `run.rs`, `store/{mod,queries,schema}.rs`, `url_scope.rs`, fixture/stage1 tests; untracked `src/extract/{html,links,mod}.rs`, `src/frontier.rs`, `src/robots.rs`, `tests/{robots,url_scope,stage2_links_exclusion,stage2_exclusion}.rs`.

Recovery scan verified in that worktree: `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test` all pass (79 tests). Dependencies added: `robotxt =0.7.0` (chosen after evaluating crates) and `scraper =0.29.0`. Stage 2 mostly exists: canonicalization/PSL, robots cache, recursive frontier/link extraction, subdomain stats/exclusion, cancel, link queries, per-origin pacing/filters, links inserted inside fenced completion.

**Still missing/needs fixing before commit/merge:**
- `CrawlHandle::wait` lost-completion race: `run.rs` still calls `let _ = completion_tx.send(Some(result));` with no receiver. Use `send_replace`/retain receiver; add test where run finishes before `wait()`.
- `record_attempt` is still unfenced (`queries.rs` ~872, run helper ~1444): make attempt insert + URL counter/next_attempt update check `state='in_flight' AND lease_token=?`; stale returns must not write. Handle stale result in run loop without further mutations.
- Retry still sleeps in `process_claim` via `wait_duration` (~run.rs 1100). If a safe parked-retry design (queued + `next_attempt_at` + persisted retry/hop state) is not quick/safe, explicitly defer to Stage 4/U11 and record it—do not destabilize Stage 2.
- External redirect `LinkRow` still uses `claim.canonical_url`/`claim.host` (~run.rs 918) instead of `current_url`/`current_host` for the hop that emitted the redirect; fix + multi-hop external redirect test.
- `insert_link_row_count` still `ON CONFLICT DO NOTHING` (~queries.rs 940); on conflict fill empty anchor from later non-empty anchor (preserve first non-empty) + test.
- Terminal-before-export consistency (commit terminal before export): fix if feasible, else record remaining risk for U11.
- After fixes: run fmt/clippy/test; commit on `crawler`; push `origin crawler`; obtain independent read-only review (use a free/DeepSeek-cheap reviewer); merge to main only after acceptance; re-run tests on main.

### 2. Apply frontend integration hotfix (recreate; worktree is clean at `db7c5bc`)

In `...\mc-worktrees\frontend` (sync with main first if needed), fix with regression tests:
- **Critical C1:** `src/lib/store/app-store.tsx` bootstrap calls `listPatternSets()`/`listRuns()` in `Promise.all`; real Tauri only has Stage 1/2 commands, so bootstrap fails. Make optional commands settled independently/fault-tolerant while required app-info/settings/sites still load; test rejections; no premature feature UI.
- Numeric `AppInfo.contract_version`/`schema_version` in `types.ts`, fixtures, tests (`1`/`1`); contract clarified at `db7c5bc`.
- Event/snapshot ordering race: buffer events until initial snapshot loads and replay in `seq` order (or authoritative reconcile); test terminal event before snapshot resolves.
- Awaitable resubscription + failure visibility; no event drop gap between old/new channels; preserve single subscriber on embedded RunDetail (`74b0cb1`).
- Log panel >500 older pages discarded while cursor advances: retain/page explicitly loaded older pages; test capacity+1 + older page.
- MockApi `scope` should be enum `registrable_domain`/`host_exact` with friendly UI label mapping; run-directory suffix must use first 8 run-ID chars; keep naive MockApi PSL derivation documented as fixture-only.
- Handle plain-string Tauri errors in `describeError`; test unknown command/deserialization-style errors.
- Verify senior-review lead: `event-reducer` may clear `pending_verification` on `verification_resolved(failed)`; contract says keep it and keep actions available. Fix + test if confirmed.
- Run `npm.cmd --prefix frontend run typecheck`, `lint`, `test`, `build`, `check:export`; commit/push `frontend`; review/merge to main.

### 3. Produce and verify a real testable build

After frontend C1 + relevant fixes and clean main:
- Build frontend export first (`npm.cmd --prefix frontend ci`, `run build`).
- Run client checks: `npm.cmd --prefix client ci`; `cargo fmt/clippy/test --manifest-path client/src-tauri/Cargo.toml`; `npm.cmd --prefix client run tauri -- build --debug --no-bundle`.
- Tauri CLI can rewrite `client/src-tauri/Cargo.toml` dependency feature tables; check `git status` and revert unrelated auto-formatting.
- Launch `client/src-tauri/target/debug/multicrawler-client.exe` and verify real UI bootstrap (sites/settings load, no error/empty state). Record exactly what was clicked/observed or what remains unverified.

### 4. Client Stage 2 (U4) once crawler Stage 2 APIs are merged

Sync client worktree with main, then implement U4 from client plan: subdomain/list queries, link queries, exclude_subdomain, cancel_run wired to real crawler APIs, commands registered with generated allow permissions in capabilities/manifest, tests. Carry client review follow-ups: pattern-set wipe fix wait for Stage 3 (KI-10), vacuous canary test (KI-8), mirror/sync error handling (KI-9), confirm startup reconciliation remains U6/Stage 4 (KI-6). Commit/push `client`, review/merge.

### 5. Stage 2 gate + testing

- Run full suites on main: crawler fmt/clippy/test, client fmt/clippy/test (after frontend/out exists), frontend typecheck/lint/test/build/check:export, Tauri debug build + launch smoke.
- Bounded live GeeksforGeeks smoke when crawler Stage 2 is merged, per Handbook §8: start `https://www.geeksforgeeks.org/`, small budget (e.g., max_depth 1, max_pages ~15–25, delay ≥150ms), run once robots off and once robots on; verify internal/external/excluded CSVs, subdomain counts, no robots-disallowed paths fetched when on, no external hosts fetched. Homepage snapshot: 90 anchors (82 www, 1 practice subdomain, 7 external). Use a temporary test, inspect `run.json`/`run.db`/CSVs, then remove temp test; record output dir, results, limitations in `docs/test-results/stage-2.md`.
- Update `current-state.md`, roadmap, known-issues, test-results after every merge/gate.

### 6. Triage senior-review leads with cheap verification

`docs/project/reviews/2026-12-17-senior-review-partial.md` lists unverified leads from the interrupted expensive reviewer. Verify and fix confirmed issues with targeted tests, especially:
- Client event-pump/mirror DB writes racing `monitor_task` terminal sync (missing terminal/seq guards; potential ghost non-terminal row blocking a domain/site); stale events overwriting paused state.
- `delete_site` vs start_run locking/TOCTOU.
- Crawler terminal classification treating normal skips as errors; `try_send` dropping critical events under channel saturation; per-event unbatched DB writes/log duplication; decompressed streamed body memory bounds.
- CSV formula neutralization with leading whitespace/newline; cookie header/Set-Cookie redaction paths; redirect scheme/fragment/credential normalization (partly covered).
- Frontend duplicate `getRun` fetch/hidden tab mounting, production CSP/hydration uncertainty.
Do not chase low-value speculation; fixes need tests/evidence. Never rerun the expensive reviewer.

## Working Rules / Conventions

- Follow `docs/project/ai-software-development-constitution.md`: inspect actual code, keep scope bounded, no fake success/placeholders beyond planned stage placeholders, no weakened tests, actual commands/results in handover, explicit errors, never log secrets, preserve unrelated/user work, commit focused changes, update persistent docs.
- Every stage checks for safe independent work (reviews, QA, docs) and delegates only non-conflicting work. No two agents edit same worktree/branch.
- Windows PowerShell blocks npm.ps1: use `npm.cmd`/`npx.cmd`. Frontend export must be built before client cargo checks/Tauri builds because `generate_context!` embeds `../../frontend/out`.
- No automated tests against public internet; live smoke is explicit/bounded. Tests use temp dirs, never real user secrets; Windows DPAPI tests must not touch real credential stores.
- No user questions while unattended: make conventional safe choices, record them in `decisions.md`/`known-issues.md`; escalate only genuine blockers.
- Keep `docs/project/current-state.md` updated after every agent return/failure/fix/merge/gate/build; it is the first file a fresh orchestrator reads.

---

End of handover.
