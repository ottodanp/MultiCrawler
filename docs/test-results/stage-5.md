# Stage 5 — Hardening, Release, and Windows Installer Test Results

**Status:** Not started
**Last updated:** 2026-12-17

Stage 5 begins after the Stage 4 gate closes. Planned verification:

- Crawler U12: property/security regression suites, canary secret scans, hardening, README.
- Client U8: `save_app_settings`, `pick_output_root`, capability/command manifest validation, CSP validation, shutdown polish, NSIS `offlineInstaller` build, client README.
- Frontend U9: settings view, accessibility/polish, installed-WebView security fixtures and manual accessibility verification, final export checks, README.
- Independent review of all stage diffs and docs; full regression on `main`; NSIS installer built and installed per-user on clean Windows, including offline WebView2 install case; final roadmap/known-issues update.

Record actual commands, results, commits, installer hashes, review findings, and any accepted residual risks here when work begins.
