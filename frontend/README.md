# MultiCrawler Frontend

Next.js 16 App Router + Once UI 3 static-export desktop UI for MultiCrawler. The single exported page (`frontend/out/index.html`) is served by the Tauri 2 shell and routes every view by URL hash.

## Setup

```powershell
npm.cmd install
```

The build is self-contained: pinned Once UI `3.7.0`, Next `16.5.2`, React `19.3.1`, and bundled local `.woff2` fonts from `src/fonts/`. No remote fonts, scripts, styles, or HTTP requests are used by the frontend.

## Scripts

| Script | Purpose |
|---|---|
| `npm.cmd run dev` | Next.js development server at `http://localhost:3000` (browser development with `MockApi`) |
| `npm.cmd run typecheck` | `tsc --noEmit` |
| `npm.cmd run lint` | ESLint CLI (`eslint .`; Next 16 has no `next lint`) |
| `npm.cmd run test` | Vitest + React Testing Library in jsdom (all backend calls via `MockApi`) |
| `npm.cmd run build` | Static export to `frontend/out/` with `output: "export"`, `trailingSlash: true`, `images.unoptimized: true` |
| `npm.cmd run check:export` | Scans every exported HTML, CSS, and JS file in `frontend/out/` for remote `http(s)` references, CSS `url()`/`@import`, media/network targets, and missing or escaping local assets |

Run `check:export` after `build`; it inspects the existing export and does not build.

## Architecture Boundaries

- **One static route, hash router.** `src/app/page.tsx` renders `AppShell`; `src/lib/routing/hash-route.ts` parses and builds `#/`, `#/sites`, `#/sites/new`, `#/sites/<id>`, `#/batches/<batch_id>`, `#/runs/<run_id>/<overview|subdomains|links|chart|findings|files|log>`, `#/history`, `#/patterns`, and `#/settings`. Unknown or malformed hashes fall back to `#/`; an unknown run tab falls back to `overview`.
- **Typed IPC adapter only.** `src/lib/ipc/types.ts` mirrors the stage contract's DTO Reference (v1), command requests, and stream events field-for-field in `snake_case`. `src/lib/ipc/api.ts` defines `MultiCrawlerApi` and the contract command order. `src/lib/ipc/tauri-api.ts` is the only module that imports `@tauri-apps/api/core` (`invoke` and `Channel`); components receive the API through `MultiCrawlerApiProvider` and never call Tauri directly. There are no Tauri fs, shell, or HTTP plugin imports.
- **Mock adapter.** `src/lib/ipc/mock-api.ts` implements every command deterministically with cloned fixture data in `src/lib/ipc/fixtures.ts`, controllable event emission (`emit`, `emitSequence`, verification helpers), and test helpers for settings (`queueOutputRootChoice`, `queueOutputRootCancel`). Mock settings validation mirrors the contract: concurrency is an integer 1-128 and `output_root` must be absolute and either the saved root or a path previously returned by `pickOutputRoot` and retained. Mock registrable-domain derivation is a small fixture-only approximation (KI-4); production reads backend-computed `registrable_domain`.
- **State and event resync.** `src/lib/store/event-reducer.ts` applies stream events with a per-run `seq` stale-drop fence, bounded log ring, verification outcomes/queue state, and run/batch races. `src/lib/store/app-store.tsx` subscribes once, buffers events during bootstrap, replays them in seq order, re-queries authoritative snapshots on resubscribe (`listRuns`, `getAppSettings`), and keeps app-wide settings in the store (`settings_loaded`). Views fetch their own snapshots on mount and react to `run_data_changed`/`run_finished` hints with debounced refetches. Commands remain authoritative; events are hints.
- **Views by feature.** `src/features/sites`, `patterns`, `runs`, `batches`, `history`, `logs`, `sessions`, `verification`, `settings`, and `dashboard`. Shared route shell pieces live in `src/components/` (`app-shell.tsx`, `ErrorBoundary.tsx`, `RecoveryBanner.tsx`, `view-shell.tsx`). `features/runs/EmptyStates.tsx` holds semantic empty states with next actions. `ErrorBoundary` wraps routed views and offers a focused **Return to Dashboard** recovery button.
- **Run Details Chart tab.** `features/runs/ChartTab.tsx` renders `#/runs/<run_id>/chart` as a zero-dependency Canvas 2D Obsidian-style force graph. It follows `listRunLinks` cursor pagination to completion for `internal` links by default and fetches paginated `external` links only when **Include external links** is enabled, with a bounded page/cursor guard and debounced refetch on `run_data_changed` kinds `links` (existing selection, zoom, pan, and node positions are preserved). `chart-graph.ts` holds pure graph building/filter/search helpers: nodes come from link endpoints plus the root URL from `getRunConfig`/`getRun`, hosts come from URLs (with row/subdomain fallbacks) and drive deterministic colors and legend filters, directed `source -> target` edges dedupe repeated rows while retaining anchor/kind metadata and counts, and the root node is ringed. `chart-layout.ts` is a deterministic URL-hash-seeded force layout (springs, centering, Barnes-Hut quadtree repulsion for 1,000+ nodes) with synchronous settling for `prefers-reduced-motion`. `GraphCanvas.tsx` handles devicePixelRatio canvas sizing, pan/zoom/fit/reset, node drag with reheat, hover/selection highlighting, capped/truncated label LOD, keyboard canvas controls, and an accessible label/instructions. A side card shows selected page/link details, degree counts, and outbound anchor/kind lists; a plain-text page/link table fallback below the canvas exposes keyboard-accessible Focus/Highlight controls for every visible page and link. All URLs and anchor text stay plain text and non-clickable.
- **Settings.** `#/settings` (`features/settings/SettingsView.tsx`, `OutputRootField.tsx`) loads `getAppSettings`, shows the output root read-only with a native **Change folder** action (`pickOutputRoot`), validates app-wide concurrency 1-128 inline, and saves only `{output_root, global_concurrency}` through `saveAppSettings`. Picked folders update the draft only; cancelling the picker (`path: null`) reverts any unsaved picker draft to the saved root, leaves the saved root unchanged, and makes no save call. New outputs use the saved root only after Save; existing run outputs are untouched. Mounting never changes the gate.

## Styling and Theme

- `src/app/layout.tsx` imports Once UI `styles.css`/`tokens.css`, then local `globals.css`, loads bundled `next/font/local` fonts (Space Grotesk heading, IBM Plex Sans body, IBM Plex Mono code), renders `ThemeInit`, and wraps the app in `Providers` (`LayoutProvider`, `ThemeProvider`, `DataThemeProvider`, `ToastProvider`, `IconProvider`, API, store).
- `once-ui.config.ts` uses `themePreset("ops", { style: { solid: "color" } })` with the `ops` dark/compact operations surface and a single brand accent.
- `src/app/globals.css` contains local-only shell polish: `.mc-shell`/`.mc-view-content` narrow-window spacing below 1180 px, `.mc-table-scroll` horizontal table scrolling, capped/scrolling `[role="dialog"]` height, `.mc-chart-*` graph canvas/toolbar/details/accessible-list styling (two-column workspace stacking below 1240 px, no page horizontal overflow), and `@media (prefers-reduced-motion: reduce)` overrides. Below 1180 px `NarrowRailSync` folds the Once UI sidebar to its compact icon rail with tooltips and reopens an auto-collapsed rail when the window widens again (a manual collapse is preserved).
- Status tags always pair color with a text label; long URLs/hostnames wrap or truncate with accessible full text.

## Security and Rendering Rules

- All crawled/backend content (site names, root URLs, anchor text, findings, log lines, file names, error messages, paths) is rendered as plain React text nodes. There is no `dangerouslySetInnerHTML`, `innerHTML`, `eval`, `new Function`, `window.open`, or crawled-HTML preview.
- Crawl-derived URLs are non-clickable text. Only internal `#/...` hash routes are links/buttons.
- Imported Cookie headers are entered in a password-type field that clears after save and is never prefilled; session status returns only presence/length/profile flags.
- No remote scripts, styles, fonts, images, or network calls exist in the frontend. `TauriApi` is the sole Tauri import boundary so the production WebView capability set stays limited to stage-contract commands.
- The Tauri production CSP and capabilities are owned by the `client` branch. `check:export` enforces the static export side: it scans every exported HTML/CSS/JS file for remote HTTP(S) references in attributes (including `data-src`/`data-srcset` lazy attributes), inline styles, CSS `url()`/`@import`, scripts, `fetch`/XHR/WebSocket/EventSource/beacon, `Request`/`Audio`/`Image`, dynamic imports/requires, and missing/escaping local assets. The allowlist in `scripts/check-export.mjs` is limited to documented inert framework/doc/test-origin strings; new entries require justification.

## Tests and Checks

- `tests/settings-view.test.tsx`: settings load/save/picker/cancel/error/validation and store resync plus MockApi settings/picker parity.
- `tests/security-rendering.test.tsx`: adversarial `<img onerror>`, `<script>`, `javascript:` link, and canary-cookie fixtures rendered literally across site names, URLs, links, findings, logs, files, and errors; jsdom canary flags prove no script execution; source scans prove no injection sinks, network APIs, remote asset references, or Tauri imports outside `tauri-api.ts`.
- `tests/chart-graph.test.ts`: pure graph-model tests (root/endpoint derivation, host grouping/colors, edge dedupe with anchor/kind metadata, degrees/depths, fallback/malformed hosts, host filtering, search, label truncation) and deterministic force-layout tests (hash seeding, reconcile/reheat/reset, springs/repulsion/centering, pinned drags, host filtering, 1,200-node/1,800-edge bounded settle).
- `tests/chart-tab.test.tsx`: Chart tab hash routing and Run Details navigation; paginated internal cursor follow and node/edge counts; root URL from `getRun`/`getRunConfig`; loading/empty/terminal-empty/error+Retry/repeated-cursor states; host legend toggles; anchor search with Enter focus, details panel, outbound links, and edge highlight state; paginated include-external toggle; hostile URL/anchor plain-text rendering with mocked canvas, instructions, toolbar/keyboard controls, and accessible list fallback; debounced `run_data_changed` links refetch preserving selection.
- `tests/accessibility.test.tsx`: nav/active state, form labels/`aria-invalid`/`aria-describedby`, tabs keyboard/ARIA, dialog/verification focus trap and restoration, live regions (alert/toast/progress/log/coverage), error boundary fallback keyboard action, semantic empty-state headings, and compact-rail/table-scroll/reduced-motion checks.
- `tests/error-boundary.test.tsx`: routed view failure fallback and hash reset without blank screen, including hostile error text.
- `tests/check-export.test.ts`: export scanner accepts local-only output and rejects remote HTML/CSS/JS references and missing local assets.
- Existing suite covers contract parity, adapter mapping, store reducer/resync, site/pattern editors, runs, links, findings, files, logs, sessions, verification, batches, history, and recovery. All tests use `MockApi`/jsdom and never call the public internet or a real Tauri runtime.

## Limitations and Manual Gate Checks

- jsdom tests verify DOM structure, ARIA attributes, focus movement, CSS rule presence, and pure chart model/layout behavior with a mocked canvas 2D context; they cannot verify real browser layout, computed contrast, native WebView2 focus order, reduced-motion animation behavior, or pointer hit-testing/rendering smoothness on the canvas. The Stage 5 gate must record manual checks in the installed Tauri/WebView2 app for: real keyboard tab order, dialog focus traps/restoration, computed contrast for the `ops` theme, compact rail below 1180 px, reduced-motion behavior, chart pan/zoom/node drag/hover/label readability and a 1,000+ node run, production CSP with no console violations, adversarial fixtures staying inert with no canary-origin request, and capabilities exposing only stage-contract commands.
- Tauri debug/release builds, CSP configuration, Windows installer, and live integration are owned by the `client`/stage gate; this package only emits the static export and verifies it offline.
- Known issues and accepted limitations are tracked in `docs/project/known-issues.md` on `main`.
