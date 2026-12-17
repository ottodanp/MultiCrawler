# Stage 4 — Sessions, Concurrency, Batches, and Resume Test Results

**Status:** Not started
**Last updated:** 2026-12-17

Stage 4 begins after the Stage 3 gate closes. Planned verification:

- Crawler U10–U11: browser/profile session bridge, challenge detection and user-driven verification handoff, imported cookie handling/TTL/re-harvest, per-site and app-wide concurrency gates, pacing, pause/resume/cancel, crash/storage recovery, browser-only fallback.
- Client U6–U7: batch launch, app-wide gate/controls, startup reconciliation, history, DPAPI secret store, verification commands.
- Frontend U7–U8: session settings/cookie import, verification drawer and banners, batch composer, history, run controls, recovery banner.
- Independent review; full suites on `main`; opt-in real Chrome/Edge session tests (dedicated temp profiles, CDP cookie harvest); Tauri debug smoke; bounded GeeksforGeeks live smoke where safe. Windows DPAPI tests must never touch real user secrets.

Record actual commands, results, commits, review findings, and live-smoke observations here when work begins.
