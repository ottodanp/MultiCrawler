# MultiCrawler

MultiCrawler is a local Windows desktop web crawler. It lets you queue several sites at once, crawl every hostname under each site's registrable domain, collect internal and external links, search pages for literal and regex "flags", save raw pages or mirror site structure, and keep every run in its own output directory.

Stack: **Rust** crawl engine (`reqwest`, `chromiumoxide`, `rusqlite`), **Tauri 2** desktop shell and orchestration, **Next.js 16 + Once UI 3** static frontend, and per-run **SQLite** state.

## Status

Stages 0–5 are implemented on `main` and gate-verified: the Tauri desktop shell launches, sites/pattern sets/settings are managed, recursive multi-host crawls run with robots/links/subdomain exclusion, flags/raw saving/mirroring/browser rendering work, batches run under an app-wide concurrency gate with DPAPI-protected Cookie import, visible user-driven verification handoff, pause/resume/cancel, history, and crash/storage recovery. Stage 5 adds hardening/property/security suites, final self-only CSP/capability policy, Settings view with native output-root picker, accessibility/XSS/export-scan regressions, READMEs, and an offline-capable unsigned NSIS installer (`client/src-tauri/target/release/bundle/nsis/MultiCrawler_0.1.0_x64-setup.exe`, ~293 MiB). Automated clicked-UI WebView2 E2E/console capture, clean-VM WebView2-absent offline install, code signing, and manual accessibility/native-picker checks remain documented gaps; see [test results](docs/test-results/README.md) and [known issues](docs/project/known-issues.md).

Project knowledge: [documentation index](docs/README.md), [current project state — read first](docs/project/current-state.md), [orchestration handbook](docs/project/orchestration-handbook.md), [roadmap and status](docs/project/roadmap.md), [decision log](docs/project/decisions.md), [known issues and risks](docs/project/known-issues.md), [test results by stage](docs/test-results/README.md), and the [AI Software Development Constitution](docs/project/ai-software-development-constitution.md).

## Tutorial: Build and Run the Installer

This walkthrough builds the Windows desktop app and its NSIS installer from a clean checkout. It assumes Windows 10/11 x64, Rust 1.92+ with the MSVC toolchain, and Node.js 24 / npm 12. Run every command from the repository root in PowerShell (use `npm.cmd` so PowerShell does not block `npm.ps1`).

```powershell
# 1. Install frontend dependencies and build the static export that Tauri embeds
npm.cmd --prefix frontend ci
npm.cmd --prefix frontend run build

# 2. Install client dependencies
npm.cmd --prefix client ci

# 3. Build the release app and NSIS installer
#    (the beforeBuildCommand also refreshes frontend/out)
npm.cmd --prefix client run build

# 4. Run the installer (double-clicking it also works)
Start-Process ".\client\src-tauri\target\release\bundle\nsis\MultiCrawler_0.1.0_x64-setup.exe"
```

The installer is written to `client/src-tauri/target/release/bundle/nsis/` and is per-user (`currentUser`), so it needs no admin rights. It is unsigned at this stage, so Windows SmartScreen may warn; choose **More info → Run anyway** if you trust the local build. Launch MultiCrawler from the shortcut the installer creates after installation.

To update an existing installation, close MultiCrawler and run the newly built installer again; your settings, app data, and crawl outputs are preserved. There is no automatic updater.

Optional development commands:

```powershell
# Run the app in development mode (Next.js dev server + Tauri)
npm.cmd --prefix client run dev

# Build only the debug executable, without an installer
npm.cmd --prefix client run build:debug
# binary: client/src-tauri/target/debug/multicrawler-client.exe
```

The first release build may need network access to download Tauri's NSIS and offline WebView2 build tools; the resulting installer embeds the WebView2 offline runtime and is about 293 MiB. The release build itself still needs network/cached tools, but the installed app can run without a separate WebView2 download.

## Branches

| Branch | Owns | Plan |
|---|---|---|
| `main` | Integration, shared contracts, README, license | [Stage contracts](docs/architecture/stage-contracts.md) |
| `crawler` | `crawler/` Rust crate: crawl engine, store, fetchers, extractors, output writers | [crawler engine plan](docs/plans/2026-12-16-2221-feat-crawler-engine-plan.md) |
| `client` | `client/` Tauri app: site persistence, secrets, run orchestration, commands, packaging | [client orchestration plan](docs/plans/2026-12-16-2221-feat-client-orchestration-plan.md) |
| `frontend` | `frontend/` Next.js + Once UI app: configuration, live runs, results viewers | [frontend desktop UI plan](docs/plans/2026-12-16-2221-feat-frontend-desktop-ui-plan.md) |

## Stage Model

Each branch ships one PR per stage to `main`. A stage is done when all three branches' stage PRs are merged and the gate in [stage contracts](docs/architecture/stage-contracts.md) passes.

| Stage | Focus |
|---|---|
| 0 | Foundation and shared contracts |
| 1 | Single-page run from UI to output directory |
| 2 | Recursive crawl, link CSVs, robots toggle, subdomain stats and exclusion |
| 3 | Flag search, raw saving, site mirroring, auto browser rendering |
| 4 | Browser-assisted sessions, per-site and global concurrency, batches, pause/resume |
| 5 | Hardening, security, Windows installer |

## Development Checks

Run from the repository root on Windows (use `npm.cmd` if PowerShell blocks `npm.ps1`):

```powershell
# Frontend first: the Tauri client compiles against frontend/out via generate_context!
npm.cmd --prefix frontend ci
npm.cmd --prefix frontend run typecheck
npm.cmd --prefix frontend run lint
npm.cmd --prefix frontend run test
npm.cmd --prefix frontend run build
npm.cmd --prefix frontend run check:export

# Crawler
cargo fmt --manifest-path crawler/Cargo.toml -- --check
cargo clippy --manifest-path crawler/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --manifest-path crawler/Cargo.toml

# Client (requires frontend/out from the build above)
npm.cmd --prefix client ci
cargo fmt --manifest-path client/src-tauri/Cargo.toml -- --check
cargo clippy --manifest-path client/src-tauri/Cargo.toml --all-targets --all-features -- -D warnings
cargo test --manifest-path client/src-tauri/Cargo.toml
npm.cmd --prefix client run tauri -- build --debug --no-bundle
```

The Tauri client embeds `frontend/out` at compile time, so build the frontend export before running client `cargo test`/`cargo clippy`/Tauri builds; the debug binary is written to `client/src-tauri/target/debug/multicrawler-client.exe`. Rust fmt and clippy are part of the branch plans' verification contracts.

## Full Usage Smoke Test

The real desktop app can be driven through Windows UI Automation using the stable `mc-*` DOM handles documented in [frontend/README.md](frontend/README.md). The debug build also accepts `MULTICRAWLER_TEST_INSTANCE=1` (debug-only; release builds always enforce single-instance) so an isolated test instance can run alongside your open app.

Build the debug app, then run the end-to-end usage script from the repository root:

```powershell
npm.cmd --prefix frontend run build
npm.cmd --prefix client run tauri -- build --debug --no-bundle
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/usage-smoke.ps1
```

The script starts a loopback fixture site and an isolated app-data tree, then drives the real app through pattern-set creation, settings, site setup, batch crawl, every Run Details tab (links, chart, external links, full-screen chart, findings, files, log), dashboard downloaded total, active runs, history view-chart, past-run chooser switching, verification queue/open-browser trigger URL/skip, pause/resume/cancel, and settings persistence. It never reads or writes your real app data; temporary artifacts are removed on success (`-KeepArtifacts` keeps them for inspection).

## Core Behavior

- **Scope:** every hostname under the start URL's registrable domain, with a Details tab listing subdomains, URL counts, and an Exclude action per non-root subdomain.
- **Protection-aware sessions:** HTTP-first; per-site persistent browser profile and optional imported Cookie header; a visible browser fallback lets the user complete verification, after which cookies are reused. No CAPTCHA-solving services and no password storage.
- **Outputs per run:** `links/internal.csv`, `links/external.csv`, `links/excluded.csv`, `run.json`, `run.db`, `flags/matches.jsonl`, `logs/run.log`, plus optional `saved/` and `mirror/` directories.
- **External links** are recorded only and never fetched.
- **robots.txt** is off by default and can be enabled per site.

## Responsible Use

Use MultiCrawler only for sites you are authorized to access and in line with their terms and applicable law. Browser-assisted sessions are a best-effort fallback for sites that challenge simple HTTP clients; they are not a guarantee that a site will permit automated access.

## License

MIT. See [LICENSE](LICENSE).
