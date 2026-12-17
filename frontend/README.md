# MultiCrawler Frontend

Next.js 16 App Router + Once UI 3 static-export desktop UI for MultiCrawler. The single page is served by the Tauri shell from `frontend/out/` and routes views by URL hash.

## Setup

```powershell
npm.cmd install
```

## Scripts

| Script | Purpose |
|---|---|
| `npm.cmd run dev` | Next.js development server at `http://localhost:3000` |
| `npm.cmd run typecheck` | `tsc --noEmit` |
| `npm.cmd run lint` | ESLint CLI |
| `npm.cmd run test` | Vitest + React Testing Library with jsdom |
| `npm.cmd run build` | Static export to `frontend/out/` |
| `npm.cmd run check:export` | Verify `frontend/out/` has no remote `http(s)` references and no missing local assets |

## Architecture

- `src/app/layout.tsx` imports Once UI styles, loads bundled local fonts from `src/fonts/` with `next/font/local`, renders `ThemeInit`, and wraps the app in `Providers`.
- `once-ui.config.ts` defines the `ops` theme preset with `solid: "color"`.
- `src/components/app-shell.tsx` is the single hash-routed operations shell. `src/lib/routing/hash-route.ts` parses and builds `#/`, `#/sites`, `#/sites/new`, `#/sites/<id>`, `#/batches/<id>`, `#/runs/<id>/<tab>`, `#/history`, `#/patterns`, and `#/settings`; unknown hashes fall back to the Dashboard.
- `src/features/sites/` contains the saved site list, site editor (crawl limits, URL patterns, robots.txt toggle, validation, save-before-start), delete confirmation dialog, and crawl field helpers.
- `src/features/runs/` contains the single-run launcher, live run overview with effective-setting warnings, tabbed Run Details shell, subdomain exclusion dialog, cancel-run dialog, and the paginated Links explorer; `src/features/logs/LogPanel.tsx` renders the bounded, paged, follow-tail run log.
- `src/lib/ipc/types.ts` mirrors the stage contract's DTO Reference (v1), command requests, and stream events with snake_case wire names.
- `src/lib/ipc/api.ts` defines `MultiCrawlerApi`; `src/lib/ipc/tauri-api.ts` is the only module importing `@tauri-apps/api/core`; `src/lib/ipc/mock-api.ts` is the deterministic in-memory adapter used in browser development and tests.
- `src/lib/ipc/fixtures.ts` holds typed fixtures and the deterministic stream event sequence used by the contract-parity tests.
- `src/lib/ipc/validation.ts` validates site form values and maps `CmdError` fields to form fields.
- `src/lib/store/event-reducer.ts` applies stream events with per-run `seq` stale-drop and a bounded log ring; `src/lib/store/app-store.tsx` subscribes to events and resyncs command snapshots.
- Components never call Tauri directly and render backend data as plain React text.

## Notes

- Build `frontend/out/` before running `check:export`; the check inspects the existing export and does not build it.
- Bundled fonts are Space Grotesk (heading), IBM Plex Sans (body/label), and IBM Plex Mono (code) under the SIL Open Font License.
