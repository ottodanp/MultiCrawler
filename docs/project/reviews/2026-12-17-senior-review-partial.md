# Senior Cross-Branch Review — Partial Extraction (Interrupted)

**Date:** 2026-12-17
**Status:** **Incomplete / terminated by provider usage limit.** No final report was produced.
**Model requested/served:** `opencode-go/gemini-4-argon` variant `high` (provider OpenCode Go).
**Termination reason:** HTTP 429 `provider.go-limit` — “OpenCode Go 5 hour usage limit reached” (session `idle_outcome: failed`). No active job remains.
**Cost/tokens recorded by the harness:** `$2.2389`; input `361,218`, output `3,224`, reasoning `11,689`, cache read `2,478,919`.
**Activity:** 115 completed read-only tool calls; 0 assistant text/final messages; reviewed docs, plans, contracts, and every committed source file in `crawler/`, `client/src-tauri/`, and `frontend/` on the states available at review start (including frontend Stage 2), plus several test files. No files were modified by the reviewer.

> These are **intermediate observations recovered from the reviewer's partial work**, not an endorsed final review. Each needs code verification before action. Items already covered by the completed Stage 0–1 review are noted.

## Preliminary Findings / Leads (unverified)

### Frontend

1. **Bootstrap calls unregistered commands (already verified as C1 in the completed Stage 0–1 review).** `AppStore` initial load puts `listPatternSets`/`listRuns` in `Promise.all`; Stage 1/2 client lacks them, so real Tauri bootstrap fails. Frontend hotfix was requested.
2. **Verification failure reducer likely clears pending verification incorrectly.** Lead: when a verification resolves as `failed`, the event reducer unconditionally strips `pending_verification` instead of retaining it for retries, which would break the contract's retry/skip flow. Verify `event-reducer.ts` / `app-store.tsx` and fix with a regression test if confirmed.
3. **Possible duplicate `getRun` fetches / hidden tab mounting.** Lead: `RunDetail` and `RunOverview` may both fetch `getRun(runId)`, and Once UI `TabPanel`/hidden tabs may mount and trigger parallel API calls. Verify Once UI tab mounting behavior and consolidate fetches if real (performance + state races).
4. **Production CSP/hydration uncertainty (unresolved).** The reviewer was tracing `tauri-codegen` inline-script nonce/hash injection with Next.js hydration and Once UI `ThemeInit`; it suspected a risk of WebView2 hydration stalling under production CSP. The prior Stage 0–1 reviewer concluded hash injection is compatible, but no real clicked-UI/console smoke has proven it. Needs runtime validation.

### Client

5. **Event-pump vs monitor-task DB write race (high priority to verify).** Lead: `run_event_pump`/`mirror_app_event` DB writes can occur after `monitor_task`/`sync_run_snapshot` finalizes a run; `update_run_state_from_event` reportedly lacks terminal-state and sequence guards. A stale queued/running event could overwrite `completed`/`failed` in `app.db`, leaving a ghost non-terminal row while the active map no longer holds a handle — potentially wedging the domain/site. Verify write ordering/fencing and add a completion-vs-late-event test.
6. **`delete_site` vs run start race / TOCTOU.** Lead: `delete_site` is not synchronized through `RunManager` and `runs.site_id` linkage/foreign keys do not prevent deleting a site while a run is being prepared/started; path canonicalization of not-yet-created directories was also questioned. Route site deletion through the orchestrator lock or enforce in-transaction constraints; test concurrent delete/start.
7. **Pause/storage-error state can be overwritten by late mirror writes.** Same family as item 5: asynchronous event-driven DB mirroring may overwrite a correctly persisted `paused` snapshot with stale `running`. Needs a regression test around pause/storage failure + queued event ordering.

### Crawler

8. **Normal skips may be classified as errors (`completed_with_errors`).** Lead: terminal-state logic reportedly treats `progress.skipped > 0` as errors. If true, robots-disallowed URLs, depth/page caps, and pattern skips would turn normal runs into warning/error runs, contradicting the contract that only real failures produce warnings. Verify `run.rs` final-state logic and test a run whose only non-done rows are policy skips.
9. **Critical events may be dropped by `try_send`.** Lead: supervisor/event emission using non-blocking `try_send` can drop `run_finished`, verification, or state events if the channel is full. Verify all required events (especially terminal/verification) use reliable delivery or persist-and-reconcile; add a saturated-channel test.
10. **Unbatched per-event SQLite writes and duplicated log rows.** Lead: every crawl event appears to duplicate log data and commit its own SQLite write transaction; `run_events` is barely read except for sequence tracking. Evaluate batching/coalescing and whether event/log duplication is necessary; measure before optimizing, but correctness/latency under many URLs is a real risk.
11. **HTTP streaming memory bound + decompression.** Lead: with concurrency, N simultaneous 10 MiB streamed/decompressed bodies could consume large RAM; reqwest auto-decompression also means `Content-Length` is not a reliable decoded-size guard. Confirm decoded-byte cap and peak-memory bounds with tests/measurements; verify truncation/bound behavior.
12. **Redirect/URL protocol and credential normalization.** Lead: redirect `Location` resolution may allow non-HTTP(S) schemes/fragments/credential components to reach stored link rows/logs, and scheme restrictions may be incomplete. Largely overlaps the verified Stage 0–1 review redirect findings (normalize target, HTTP(S) only, drop fragments, reject credentials, current-hop source); verify no remaining bypass.
13. **Response `Set-Cookie`/cookie data may bypass redaction.** Lead: cookies received/set during HTTP exchanges may not be covered by secret-redaction maps in logs or persisted diagnostics. Verify that no cookie header/value can reach logs/manifest/DB, including error paths; add canary tests.
14. **CSV formula neutralization bypasses.** Lead: formula-injection neutralization in CSV output may be bypassable with leading newline/whitespace/control variants. Verify cell-hardening logic against formula-trigger characters including leading whitespace/CR/LF and add table-driven tests.

## Items Already Covered / Confirmed Elsewhere

- C1 bootstrap failure (item 1) was independently verified by the completed Stage 0–1 integration review and routed to the frontend hotfix.
- Item 13 overlaps KI-8/KI-9 secret-hygiene concerns; item 12 overlaps the crawler redirect target normalization finding routed to the crawler agent.
- No final prioritization, severity ranking, or verification was completed by this reviewer. Treat all items above as leads for the next review/fix pass.

## Follow-up

- **Do not rerun the expensive Gemini review.** Gather cheap verification for these leads through targeted tests/reviews on cost-effective models.
- Update `known-issues.md`/`roadmap.md` as each lead is confirmed or dismissed with evidence.

## Cheap Triage Addendum (2026-12-17, verified against code/tests)

| Lead | Disposition | Evidence |
|---|---|---|
| 1. C1 bootstrap unregistered commands | **Confirmed, fixed** | Frontend hotfix `6707a5a`/`4b8a4e1` merged to `main`: optional `listPatternSets`/`listRuns` use `Promise.allSettled` with regression tests; required app info/settings/sites still load. |
| 2. `verification_resolved(failed)` clears pending verification | **Confirmed, fixed** | `event-reducer.ts` retains `pending_verification` on `failed` and keeps seq advancement; regression test in `event-reducer.test.ts`. |
| 3. Duplicate `getRun` / hidden tab mounting | **Confirmed duplicate fetch, fixed; hidden mounts dismissed** | Embedded `RunOverview` no longer calls `get_run`; `run-detail.test.tsx` asserts one fetch. Once UI 3.7.0 `TabPanel` renders `null` when unselected (`keepMounted=false`), verified in installed source and test asserts hidden tabs do not query. |
| 4. Production CSP/hydration uncertainty | **Partially verified; Stage 5 remainder** | Real debug-build launch rendered Dashboard with backend data and no error banner under the production CSP (`docs/test-results/stage-2.md`); clicked navigation and WebView console violation capture were not automated—visual/console hardening remains Stage 5. |
| 5. Client event-pump vs monitor terminal DB write race | **Confirmed, fixed for Stage 2** | `db/runs.rs` terminal guards on state/progress/finish/failed/sync; `db_event_guards.rs` tests stale writes after terminal are ignored. Persisted seq fencing remains Stage 4 (`KI-18`). |
| 6. `delete_site` vs `start_run` TOCTOU | **Confirmed, fixed** | `RunManager::delete_site` uses the same `start_lock` as `start_run`; command routed through manager; concurrent/active-delete tests in `subdomain_commands.rs`. |
| 7. Stale mirror writes overwrite paused state | **Confirmed, fixed for Stage 2** | Paused/interrupted guards reject stale running/queued/awaiting and progress writes; tests in `db_event_guards.rs`. Stage 4 resume needs seq fencing (`KI-18`). |
| 8. Normal skips classified as errors | **Dismissed** | Terminal logic uses `failed > 0 || blocked_challenges > 0` only; depth/page and robots skip tests assert `Completed`. |
| 9. `try_send` drops critical events | **Confirmed, fixed** | State/terminal/verification events use bounded reliable `send` (5 s) before `try_send` fallback; saturation test asserts terminal events arrive. |
| 10. Unbatched per-event DB writes / log duplication | **Confirmed risk, deferred** | Recorded as `KI-16`; correctness unaffected, optimization deferred to Stage 4/5 after measurement. |
| 11. Streamed/decompressed body memory bounds | **Partially confirmed, bounded** | Decoded chunks are capped at 10 MiB per response before buffering; aggregate memory scales with in-flight requests under the gate (documented in `KI-16`). Robots bodies use a 512 KiB truncating fetch. |
| 12. Redirect scheme/fragment/credential normalization | **Verified + hardened** | URL canonicalization tests reject credentials/non-HTTP schemes and drop fragments; cross-host in-scope redirects split into target-host claims with shared 10-hop budget and loop detection (schema v3); tests on `main`. |
| 13. Cookie / `Set-Cookie` redaction | **Verified; test coverage extended** | Secret canary and `Cookie:` redaction tests existed; added `Set-Cookie:` redaction assertion. Harvested-cookie redaction remains Stage 4 U10 work. |
| 14. CSV formula neutralization with leading whitespace/control | **Confirmed, fixed** | `neutralize_formula_cell` checks first significant char plus control prefixes; unit/integration tests cover spaces, newline, CR, tab, vertical tab while SQLite stays raw. |
