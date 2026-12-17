# Current Project State — Read This First

**Last updated:** 2026-12-17 (after Go 5-hour usage limit stopped all active subagents)
**Purpose:** the always-current handoff snapshot for a new orchestrator. Verify live repo/worktree state before acting; update this file after every agent return/failure/review/fix/merge/gate/build.
**Fresh manager:** start with [handover-for-new-manager.md](handover-for-new-manager.md) — the copy/paste brief with the complete recovery queue and working rules.

## Right Now — No Active Subagents

All three running OpenCode Go subagents hit the provider's **5-hour usage limit (HTTP 429, `provider.go-limit`)** at roughly the same time and are stopped/idle-failed. **No agents are currently running.** Do not spawn paid `opencode-go` agents until quota resets or billing changes; `opencode/*-free` models exist but must be chosen deliberately (and the expensive Gemini reviewer must not be rerun). Treat repository/worktree state as the source of truth.

**Main code state:** latest merged frontend Stage 2 commit is `e7ea24d`; Stage 0–1 contract/docs updates and review records are on `main` (latest docs commits logged in `git log`). Uncommitted docs changes in the main worktree (current state/test results/etc.) need committing; two `docs/plans/*.md` files also show CRLF/Obsidian stat false positives (see Handbook §2).

**No validated user-testable GUI build exists.** The older debug binary launches but predates Stage 2 and real-app bootstrap is blocked by critical C1 (frontend calls unregistered Stage 3/4 commands). Do not hand it to the user as working. Rebuild and verify only after C1 hotfix + Stage 2 client/crawler merges.

## Partial Work Stranded by the Usage Limit (do not discard)

1. **Crawler worktree (`...\mc-worktrees\crawler`, branch `crawler`, last commit `825f53b`/merge `2934205`, unpushed/uncommitted Stage 2):**
   - `git status` shows extensive uncommitted work: modified `Cargo.toml/Cargo.lock`, `src/api.rs`, `http.rs`, `lib.rs`, `outputs/{manifest,mod}.rs`, `run.rs`, `store/{mod,queries,schema}.rs`, `url_scope.rs`, fixture/stage1 tests; untracked `src/extract/`, `src/frontier.rs`, `src/robots.rs`, `tests/{robots,stage2_exclusion,stage2_links_exclusion,url_scope}.rs`.
   - **Verified during recovery scan:** in the crawler worktree, `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test` all currently pass (79 tests: 5+7+13+9+17+8+5+8+7; includes new robots/url_scope/stage2 links/exclusion suites). Dependencies added: `robotxt =0.7.0` (chosen after evaluation; texting_robots failed percent normalization) and `scraper =0.29.0`. Stage 2 includes extract/frontier/robots modules, per-origin pacer/filters, subdomain stats/exclusion, cancel, link/CSV queries, and link inserts are already inside the lease-fenced `commit_page_result` transaction.
   - **Still missing from the Stage 0–1 review-fix list (confirmed by inspection; uncommitted/unfinished):**
     - `CrawlHandle::wait` race remains: `run.rs` still calls `let _ = completion_tx.send(Some(result));` (~line 288) and drops receiver; use `send_replace`/retained receiver + regression test where run completes before `wait()`.
     - `record_attempt` remains unfenced (`queries.rs` ~872 and run helper ~1444 update URL/attempts without lease/state check); add lease fencing and handle stale returns without further mutation.
     - Retry still sleeps in `process_claim` (run.rs ~1100 via `wait_duration`); proper parking back to `queued` with `next_attempt_at`/persisted retry state is not implemented. Defer to Stage 4/U11 if a safe redesign would risk Stage 2; record explicitly.
     - External redirect `LinkRow` still uses `claim.canonical_url`/`claim.host` (~run.rs 918) instead of current hop `current_url`/`current_host`; fix + multi-hop test.
     - `insert_link_row_count` still uses `ON CONFLICT DO NOTHING` (~queries.rs 940); change to preserve first non-empty anchor when first is empty + test.
     - Delay/include/exclude enforcement and robots/Stage 2 queries/cancel are present; verify via tests. Terminal-before-export consistency remains as tracked risk (U11).
   - Do not reset, delete, or assume the work is done. Finish the above, run full checks, commit on `crawler`, independent-review the diff, merge, then update docs.
2. **Frontend hotfix agent (worktree `...\mc-worktrees\frontend`, branch `frontend`):** stopped before committing; worktree is clean at `db7c5bc` (docs only) / latest frontend code `74b0cb1` already merged. **None of the requested Stage 0–1 fixes landed:** C1 bootstrap missing commands, numeric `contract_version`, pre-snapshot event race, resubscribe await/error visibility, >500 log older-page loss, MockApi scope enum/run-dir suffix, plain-string errors. These remain open and must be re-delegated (prefer free/cheap model) or fixed directly.
3. **Senior cross-branch reviewer (`gemini-4-argon#high`):** terminated by Go usage limit before producing a final report; cost `$2.2389`. Partial findings extracted and persisted in [reviews/2026-12-17-senior-review-partial.md](reviews/2026-12-17-senior-review-partial.md) — **do not rerun this expensive agent**. Its leads need cheap verification/tests.
4. **Client:** worktree `...\mc-worktrees\client` clean at Stage 1 `f8edd82`; Stage 2 (U4) never started (blocked on crawler Stage 2 APIs).

## Latest Completed

- Stage 0 merged/verified; Stage 1 engine/component/build checks passed (engine live GfG smoke verified); **Stage 0–1 integration review** completed and findings recorded in `known-issues.md` (KI-1, KI-6..KI-10).
- Frontend Stage 2 (Run Details tabs, Subdomains + Exclude, cancel, Links explorer, scope/robots settings) reviewed, fixed (`74b0cb1`), merged at `e7ea24d`; on `main`: typecheck, lint, 13 files / 82 tests, build, `check:export` passed. Docs/test results committed (`b618079`, `3593f9d`).
- Contract updates on `main`: DTO Reference, frozen crawler crate API, challenge/session rules, `CrawlerHandle` live queries, `AppInfo` integer versions + `scope` enum (`db7c5bc`).
- Persistent docs package complete: `docs/README.md`, `docs/project/current-state.md` (this file), `orchestration-handbook.md`, `roadmap.md`, `decisions.md`, `known-issues.md`, `ai-software-development-constitution.md`, `reviews/`, `docs/test-results/stage-0..5.md`.
- Live smoke Stage 1 (engine): `https://www.geeksforgeeks.org/` → HTTP 200, 122,598 bytes, Completed; outputs at `C:\Users\ottod\AppData\Local\Temp\opencode\gfg-smoke-stage1\run`.

## Immediate Next Steps (No User Questions; Use Safe/Cost-Effective Execution)

1. Finish committing the pending docs/current-state updates on `main`.
2. Check/recover the **crawler Stage 2 worktree** first without discarding anything: inspect `git -C <crawler-worktree> status`, compile/tests, complete/fix unfinished parts, commit to `crawler`; use a free/cheap implementation agent if needed. Independently verify the diff before merging to `main`.
3. Apply the **frontend integration hotfix** (C1 bootstrap etc.) in the frontend worktree; run frontend checks, review diff, merge.
4. With crawler Stage 2 APIs merged, sync client worktree and implement **client Stage 2 (U4)**; include client review follow-ups (KI-6..KI-10 as relevant).
5. Run Stage 2 gate on `main`, including a final real-Tauri bootstrap smoke with a fresh debug build, then bounded GeeksforGeeks recursive smoke (robots off and on). Update `current-state.md`, `roadmap.md`, `known-issues.md`, `test-results/stage-2.md`.
6. Triage senior-review leads in `reviews/2026-12-17-senior-review-partial.md` with targeted tests/code checks (especially event-pump vs monitor DB race, skip-as-error classification, `try_send` event loss, reducer clearing pending verification, site-delete/start race, cookie/CSV redaction, tab duplicate fetch). Fix confirmed bugs.
7. Only after Stage 2 gate closes, consider Stage 3 agents; at every boundary assess safe parallel work and update docs.

## Useful State Checks

```powershell
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' worktree list
git -C 'C:\Users\ottod\Big Projects\MultiCrawler' log --oneline -5 main
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\crawler' status --short
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\frontend' status --short
git -C 'C:\Users\ottod\AppData\Local\Temp\opencode\mc-worktrees\client' status --short
```

Environment: Windows, Rust/cargo 1.97.1, Node 24.18.0, npm 12.0.1, Chrome 159.0.8154.59, Edge 159.0.4402.55. Use `npm.cmd` (PowerShell blocks npm.ps1). Build frontend export before client cargo checks/Tauri builds.
