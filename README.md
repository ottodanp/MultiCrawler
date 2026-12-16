# MultiCrawler

MultiCrawler is a local Windows desktop web crawler. It lets you queue several sites at once, crawl every hostname under each site's registrable domain, collect internal and external links, search pages for literal and regex "flags", save raw pages or mirror site structure, and keep every run in its own output directory.

Planned stack: **Rust** crawl engine, **Tauri 2** desktop shell and orchestration, **Next.js + Once UI** frontend, and **SQLite**-backed resumable run state.

## Status

Planning stage. Implementation plans live in `docs/plans/` on each working branch; there is no application code on `main` yet.

## Branches

| Branch | Owns | Plan |
|---|---|---|
| `main` | Integration, shared contracts, README, license | [Stage contracts](docs/architecture/stage-contracts.md) |
| `crawler` | `crawler/` Rust crate: crawl engine, store, fetchers, extractors, output writers | `docs/plans/` on `crawler` |
| `client` | `client/` Tauri app: site persistence, secrets, run orchestration, commands, packaging | `docs/plans/` on `client` |
| `frontend` | `frontend/` Next.js + Once UI app: configuration, live runs, results viewers | `docs/plans/` on `frontend` |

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
