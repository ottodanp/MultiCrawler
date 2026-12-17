# Known Issues, Risks, and Technical Debt

Keep this register current. Each item names impact, status, and the intended resolution point.

## Open Defects / Integration Issues

| ID | Issue | Impact | Status / Plan |
|---|---|---|---|
| KI-1 | `get_app_info` returns numeric integer `contract_version: 1`, while `frontend/src/lib/ipc/types.ts` types it as `string` (fixtures/tests mirror the wrong type). | Type-level contract mismatch; future strict use may break. | In progress: contract DTO clarified on `main` (`db7c5bc`); frontend hotfix agent updating types/fixtures/tests. |
| KI-6 | Stage 1–2 client has no startup reconciliation yet: a crashed/forced-exit run can leave a non-terminal row in `app.db` with no active handle, blocking new runs for the domain/site until Stage 4 reconciliation lands. | After a crash in early development builds, a domain/site may be unusable until app data is cleared or Stage 4 is present. | Planned in client U6 (Stage 4); do not treat Stage 1–2 builds as crash-resilient. |
| KI-7 | Stage 1 `request_delay_ms` and URL include/exclude filters were accepted/validated but ignored by the single-page fetch path. | Configured delay/filters did not affect seed fetch/redirects before Stage 2; acknowledged by Stage 0–1 review. | Fix routed to crawler Stage 2 agent with tests; update when merged. |
| KI-8 | Client Stage 1 test `canary_secret...` checks a local canary string that never traverses a secret path. | Gives false confidence in leak coverage. | Replace/rename when client Stage 2–4 secret handling exists (DPAPI cookie storage in U6); do not count it as leak proof. |
| KI-9 | Client RunManager currently ignores app-DB mirror/sync errors in some monitor/event paths, and Stage 1 lacks a terminal-status sync retry path. | Transient app-DB write failures can leave stale non-terminal history; feeds KI-6 until recovery is implemented. | Tighten/propagate errors in client Stage 2/4; expose visible failure rather than silently dropping. |
| KI-10 | Client `start_run` clears resolved `pattern_sets` in the run spec, and snapshot resolution always returns empty sets until Stage 3 pattern-set persistence lands. | No user-visible effect before Stage 3, but must be removed/resolved with real validation when pattern sets are implemented. | Planned client U5 (Stage 3); carry into U5 acceptance. |
| KI-11 | No validated user-testable GUI build exists yet: the old debug binary predates Stage 2 and real-app bootstrap is broken by C1 (frontend calls unregistered Stage 3/4 commands), and the frontend hotfix has not landed. | Running the existing debug exe is expected to show an empty/error boot state; cannot demo real UI yet. | Fixed only after C1 hotfix + Stage 2 crawler/client integration, fresh Tauri debug build, and real bootstrap smoke. Track in `current-state.md`. |
| KI-12 | Go 5-hour usage quota stopped crawler/frontend/reviewer agents on 2026-12-17; crawler Stage 2 changes remain uncommitted in the crawler worktree, frontend hotfix worktree is clean (no fixes landed). | Work must be recovered from worktree after inspecting/tests; do not reset the crawler worktree or assume agent reports; no paid Go agents until quota resets. | See `current-state.md` for recovery steps. |
| KI-13 | Senior reviewer partial leads (unverified) include: client event-pump vs monitor DB write race; `delete_site`/start lock gap; skip-as-error terminal state; `try_send` critical event loss; verification-failed reducer clearing pending record; cookie/CSV redaction; duplicate run fetches/hidden tab mounts; CSP/hydration uncertainty. | Potentially serious correctness/security/performance issues; none verified by that reviewer before quota stop. | Stored in [reviews/2026-12-17-senior-review-partial.md](reviews/2026-12-17-senior-review-partial.md); verify with targeted tests and fix confirmed defects. |
| KI-2 | Full clicked-UI Tauri E2E test does not exist yet. Stage 1 was verified via component/reducer tests, client integration tests against the real crawler, Tauri debug build, and a 5-second app launch smoke. | UI wiring bugs that only appear between WebView2 and Tauri commands could escape automated checks. | Open; candidate for an independent safe-work task (WebView2/WebDriver harness) once Stage 2 stabilizes. |
| KI-3 | GeeksforGeeks live smoke at Stage 1 ran at the engine level (single page, `js_mode=never`, robots off), not through the desktop UI. | Does not yet prove end-to-end UI → Tauri → crawler → GfG. | Open; Stage 2 live smoke and Stage 4/5 gates should exercise the UI path where practical. |
| KI-4 | Frontend MockApi approximates registrable domains with last two labels and ignores the seeded running fixture run in active-domain/site-in-use checks so Stage 1/2 UI tests can coexist. Production UI uses backend-computed `registrable_domain` and backend enforcement; MockApi carve-outs are test-fixture-only. | Mock fixtures could mask PSL edge cases or real active-run rejection unless covered by separate tests; reviewed as a sound fixture compromise with non-fixture rejection tests retained. | Accepted limitation; keep tests that exercise real rejection paths and avoid treating MockApi domain parsing as production logic. |
| KI-5 | `RunSummary`/`RunConfigSnapshot` DTOs expose no per-reason skip/warning counts (`robots_skipped`, `blocked_challenges`, pattern skips), so Stage 2 OverviewWarnings shows aggregate `progress.skipped`/`failed` with copy directing users to the run log. | Users cannot see a per-reason warning breakdown in Overview until the contract adds fields. | Accepted Stage 2 limitation; recorded here. If added later, extend contract on `main` first (crawler manifest counts -> client RunSummary -> frontend warnings). |

## Risks Being Watched

- **Live anti-bot behavior:** GeeksforGeeks currently returns plain 200 HTML, but sites can challenge or fingerprint TLS/HTTP2 differently from `reqwest`. The documented fallback is per-origin `browser_only` mode; local fixtures cannot reproduce real TLS fingerprinting.
- **Browser/CDP drift:** Chrome and Edge update independently of pinned `chromiumoxide 0.9.1`. Real-browser tests are opt-in; Stage 3–5 must run them against the installed browsers (Chrome 159.0.8154.59 / Edge 159.0.4402.55 currently present).
- **CSP compatibility:** Production Tauri CSP with Next.js inline bootstrap and Once UI `ThemeInit` was validated only by debug build/launch so far; real visual/CSP console checks remain part of Stage 5.
- **Tauri CLI Cargo.toml rewrite:** `tauri build` was observed once rewriting `client/src-tauri/Cargo.toml` dependency tables to add empty feature arrays. Check `git status` after Tauri builds and revert auto-formatting if it appears; do not mix unrelated formatting into commits.
- **ESLint peer warnings:** `npm ci` reports peer-dependency warnings because `eslint@10.17.0` is newer than some Next ESLint plugins declare support for. Lint currently passes; revisit if lint behavior regresses.
- **`check:export` allowlist:** The export scanner allows inert framework/doc/test URL literals while rejecting remote resource/network references. New allowlist entries require justification; do not loosen it to hide real remote assets.

## Technical Debt / Planned Gaps (Expected by Stage Plans)

- Crawler `CrawlRun::resume`, pause/verification, subdomain/link/match/file query methods, and later-stage features remain typed `NotImplemented` stubs until their plan units land.
- Client Stage 2–5 commands (subdomains/exclusion, pattern sets, verification, batch/gate controls, DPAPI secrets, settings save/picker, installer) are not yet implemented.
- Frontend Stage 2–5 views (links, findings, files, pattern sets, verification drawer, batch/history, settings) are not yet implemented.
- Automated CI workflow is not configured; checks are currently run locally by agents and orchestrator.
- No automated real-browser test has been run yet; Stage 3/4 must add and run the planned opt-in Chrome/Edge tests.

## Assumptions and Constraints

- Target platform is Windows 10/11 with installed Chrome/Edge/Chromium for browser-assisted features; HTTP-only crawling works without a browser.
- Tests must not depend on the public internet. Live-site smoke tests are explicit orchestrator-run checks against bounded scope, not part of automated suites.
- `robots.txt` defaults off (per user decision); when on, the crawler honors RFC 9309 rules and full `Crawl-delay`.
- External links are recorded only and never fetched; raw saving and mirroring are independent toggles with no link rewriting.
- User is unavailable during this unattended development period; questions are replaced by documented reasonable defaults and explicit risk records.
- The latest stage plan and stage contract remain the normative specification; if implementation reveals an interface gap, update the stage contract on `main` first and notify affected branches.
