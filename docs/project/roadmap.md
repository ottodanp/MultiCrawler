# MultiCrawler Roadmap and Status

This is the persistent source of truth for project status, active work, blockers, and next steps. Update it after every stage gate, review cycle, or scope decision.

## Operating Rules

- All development follows the [AI Software Development Constitution](ai-software-development-constitution.md). New orchestrators start with the [Orchestration Handbook](orchestration-handbook.md) and [documentation index](../README.md).
- `main` is the integration branch. Branch ownership: `crawler/` on `crawler`, `client/` on `client`, `frontend/` on `frontend`.
- Each stage ships one PR from each branch to `main`. A stage is complete only when all three stage changes are merged, the checks pass on `main`, and the stage gate is verified jointly.
- Implementer agents work in isolated git worktrees; orchestrator reviews actual changes, runs checks, and resolves findings before merging. Implementation and independent review stay separate.
- Every submission is analysed critically before acceptance: identify material choices/deviations, test evidence, and require defense of non-obvious decisions; once a choice is shown deliberate and correct, accept it without re-litigating into unrelated rewrites.
- Automated tests never depend on the public internet. Live-site smoke tests (bounded GeeksforGeeks) are run explicitly by the orchestrator and recorded in [test-results](../test-results/README.md) and here.
- Verification evidence is recorded per stage in [`docs/test-results/`](../test-results/README.md) using the template; update it whenever a branch submission is verified, a finding is resolved, or a gate/live smoke is run.
- Decisions and unresolved issues are recorded in [decisions.md](decisions.md) and [known-issues.md](known-issues.md).

## Current Stage Summary

| Stage | Status | Notes |
|---|---|---|
| 0 — Foundation | Completed | Crawler crate/API skeleton, Tauri shell, Next.js/Once UI shell, contracts; checks pass; debug app launches. |
| 1 — Single-page run | Completed (automated + engine live smoke) | Run store, HTTP single-page crawl, app DB, RunManager, event channel, site editor/launcher/overview/logs; clicked-UI E2E remains KI-2. |
| 2 — Recursive crawl, subdomain exclusion, links, robots | Completed (gate passed with recorded gaps) | Multi-subdomain recursion, RFC 9309 robots/Crawl-delay, CSVs, exclusion, cancel; bounded GfG robots off/on smoke; gaps KI-2..6/8/9/14–18. |
| 3 — Flags, raw saving, mirroring, JS rendering | Completed (gate passed with recorded gaps) | Bounded flag scanner, raw/mirror pending artifacts/paths, shell detect + Chromium render; 168 crawler + 2 real Chrome, 42 client, 151 frontend at gate; GfG flags/raw/mirror smoke; gaps KI-2/3/19/20. |
| 4 — Sessions, concurrency, batches, resume | Completed (gate passed with recorded gaps) | Final code merge `e38f6b7`: crawler U10/U11, client U6/U7 schema v3, frontend U7/U8; 256 crawler + 4 real Chrome, 97 client, 257 frontend; Tauri build/launch; GfG pause/resume + cancel smoke. Gaps KI-2/3, Edge, KI-21/22. |
| 5 — Hardening, installer, release | Completed (gate passed with recorded gaps) | Final code `9329e4b`: crawler U12 (268 + 4 real Chrome), client U8 (109), frontend U9 (304); final CSP with `style-src-attr`; 33-command manifest/removeUnusedCommands; NSIS offlineInstaller `MultiCrawler_0.1.0_x64-setup.exe` 307,402,103 bytes (293.16 MiB) built, temp-dir per-user silent install/isolated launch/uninstall smoke passed. Gaps: clicked-UI WebView2/console/manual a11y/picker/clean-VM offline install/signing/Edge (KI-2/3/20/23). |

## Completed Work

- Architecture, branch plans, reports/contracts written/reviewed/merged.
- Stages 0–4 complete with gates passed and documented (`stage-0.md`..`stage-4.md`).
- **Stage 5 delivery:**
  - **Crawler U12:** deterministic property suites (`property_url_path.rs`, 1600+ URL/path cases), security redaction canary suite (imported/harvested/other-host/short cookies across all outputs + DB/WAL/SHM + profile + source scan), multi-subdomain links/flags/raw/mirror/exclusion/pause-resume/finish reconciliation, 1,000-page fixture with permit/gate reacquire/independent second run, `crawler/README.md`; removed unused `tracing` and stale `NotImplemented` variant; fixed resume async state transition race (`resume_run` synchronously persists/emits Running/AwaitingVerification before returning handle) and pinned stage2/stage3 ordering-sensitive tests to deterministic concurrency.
  - **Client U8:** `save_app_settings` (canonical saved-or-picker-retained existing dir + concurrency 1–128, transactional persistence, immediate shared gate update), `pick_output_root` (Rust-side native dialog, spawn_blocking, retained path memory-only, cancel null, typed errors), exact command manifest/capabilities with `removeUnusedCommands: true`, final CSP with `style-src-attr 'unsafe-inline'` resolving style-nonce/inline-attr block, NSIS `offlineInstaller`/`currentUser`/metadata/icons, dependency cleanup, `client/README.md`, settings/installer/CSP tests; bounded terminal-event test waits.
  - **Frontend U9:** Settings view (read-only output root, Change folder picker, cancel reverts draft/no save, concurrency save/field errors), ErrorBoundary+hash reset, EmptyStates/polish sweep, globals CSS/reduced motion/narrow rail with two-way auto collapse preserving manual collapse, accessibility/ARIA/live regions/focus tests, XSS/adversarial/source scans, extended `check-export.mjs` (data-src/data-srcset/XHR/Request/Audio/dynamic import/require/Worker), scanner tests, `frontend/README.md`.
- **Final release build/smoke:** installer `client/src-tauri/target/release/bundle/nsis/MultiCrawler_0.1.0_x64-setup.exe` (307,402,103 bytes, SHA-256 `405222CF4911F2523A4D0A880EC7BA7729E2AC800227D8A1A5BC516A56DE70F9`); silent temp-dir install `/S /NS /D=...`, isolated launch capture `%TEMP%\opencode\mc-installed-smoke.png`, isolated app.db schema 3; silent uninstall removed install dir/uninstall key and preserved app data; temporary manufacturer registry key manually cleaned. Debug capture `%TEMP%\opencode\mc-launch-smoke-stage5.png`.

## Active Work

**Post-Stage-5 feature work completed (stage gates 0–5 remain complete):**
- crawler challenge/retry fixes merged (`83a45dd`/`474859f`); live transfer telemetry contract + crawler/client implementation merged (`f5fd870`/`108cade`/`f5da11f`/`c145d6a`).
- frontend chart view, chart review fixes, Links-tab live-refresh fix, Local only badge, and `#/active` Active runs page merged (`b7b7c4a`).
- dead-code audit completed and unreferenced public API cleanup merged (`72102a7`); README build/installer tutorial added (`26e517b`); chart link pagination optimized (`1000`-row pages, no 500-page cap, adaptive crawler batch size; `e5cab6f`); chart zoom to 32× (`ede0be7`); verification browser opens the triggering URL (`e13b85e`); full-screen chart, run chooser/past runs, History View chart, Dashboard downloaded total (`5fcb861`); stable UIA handles + debug test-instance handle (`b400221`); real-app Windows UIA usage smoke harness (`scripts/usage-smoke.ps1`, passed end-to-end) + rebuilt installer (307,446,303 bytes, SHA-256 `DFBEC7A0A64F13900EE92F78C19836858CF35D6254AB31E81EBD698B20705D52`, `b5db98e`).
- not yet built: Dashboard in-flight/uploaded bandwidth summary UI (downloaded total shipped; telemetry types/events/overlays are ready).
Remaining release residuals/gaps stay in `known-issues.md` (KI-2 partially reduced by the Windows UIA real-app usage smoke; remaining: clean-VM offline install, code signing, WebView2 console/CSP capture, native folder picker, manual accessibility/contrast/reduced-motion checks; KI-3/5/9/15/16/17/19/20/22/23).

## Blocked Work

None for planned scope. External/manual-only items: clean Windows VM without WebView2 offline install, code signing certificate/SmartScreen, WebView2 console/CSP capture, real WebView2 keyboard/contrast/reduced-motion manual verification, native folder picker manual interaction. (Basic clicked-UI real-app usage coverage is now provided by `scripts/usage-smoke.ps1`.)

## Next Steps

1. Optional release hardening: code-sign the NSIS installer; test offline install on a clean Windows 10/11 VM without WebView2 using default per-user path; add WebView2 E2E/console capture + manual accessibility/focus/contrast/reduced-motion checks and native picker interaction (KI-2/3/23).
2. Optional backlog from `known-issues.md`: terminal export repair on startup (KI-15), SQLite write optimization (KI-16), Edge real-browser coverage (KI-20), manifest.files stale validation/throttle/responder edges (KI-22), legacy pattern/site repair UX (KI-19), aggregate warning counts contract (KI-5).
3. Maintain persistent docs invariant: update `current-state.md`, roadmap/decisions/known-issues/test-results/README after any change or gate.
