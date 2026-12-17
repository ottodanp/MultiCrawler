# Stage 3 — Flags, Raw Saving, Mirroring, and JS Rendering Test Results

**Status:** Not started
**Last updated:** 2026-12-17

Stage 3 begins after the Stage 2 gate closes. Planned verification (see [frontend plan](../plans/2026-12-16-2221-feat-frontend-desktop-ui-plan.md), [crawler plan](../plans/2026-12-16-2221-feat-crawler-engine-plan.md), [client plan](../plans/2026-12-16-2221-feat-client-orchestration-plan.md)):

- Crawler U7–U9: literal/regex pattern scanning and coverage counts, raw saving, URL-path mirroring with Windows path safety, JS shell detection and browser rendering.
- Client U5: pattern-set persistence, findings/files queries, output and JS-mode wiring.
- Frontend U5–U6: pattern-set library/editor, findings viewer with coverage, save/mirror/JS settings, Files tab.
- Independent review of each submitted diff; full suites on `main`; opt-in real Chrome/Edge render smoke (installed Chrome `159.0.8154.59`, Edge `159.0.4402.55`); bounded GeeksforGeeks live smoke updated for Stage 3 features.

Record actual commands, results, commits, review findings, and live-smoke observations here when work begins.
