# MultiCrawler

MultiCrawler is a local Windows desktop web crawler. It lets you queue several sites at once, crawl every hostname under each site's registrable domain, collect internal and external links, search pages for literal and regex "flags", save raw pages or mirror site structure, and keep every run in its own output directory.

Stack: **Rust** crawl engine (`reqwest`, `chromiumoxide`, `rusqlite`), **Tauri 2** desktop shell and orchestration, **Next.js 16 + Once UI 3** static frontend, and per-run **SQLite** state.

## Status

Stages 0–5 are implemented on `main` and gate-verified: the Tauri desktop shell launches, sites/pattern sets/settings are managed, recursive multi-host crawls run with robots/links/subdomain exclusion, flags/raw saving/mirroring/browser rendering work, batches run under an app-wide concurrency gate with DPAPI-protected Cookie import, visible user-driven verification handoff, pause/resume/cancel, history, and crash/storage recovery. Stage 5 adds hardening/property/security suites, final self-only CSP/capability policy, Settings view with native output-root picker, accessibility/XSS/export-scan regressions, READMEs, and an offline-capable unsigned NSIS installer (`client/src-tauri/target/release/bundle/nsis/MultiCrawler_0.1.0_x64-setup.exe`, ~293 MiB). Automated clicked-UI WebView2 E2E/console capture, clean-VM WebView2-absent offline install, code signing, and manual accessibility/native-picker checks remain documented gaps; see [test results](docs/test-results/README.md) and [known issues](docs/project/known-issues.md).

Project knowledge: [documentation index](docs/README.md), [current project state — read first](docs/project/current-state.md), [orchestration handbook](docs/project/orchestration-handbook.md), [roadmap and status](docs/project/roadmap.md), [decision log](docs/project/decisions.md), [known issues and risks](docs/project/known-issues.md), [test results by stage](docs/test-results/README.md), and the [AI Software Development Constitution](docs/project/ai-software-development-constitution.md).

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
