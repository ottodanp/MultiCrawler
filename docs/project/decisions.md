# Decision Log

Architectural and process decisions for MultiCrawler. Detailed normative rules live in [stage-contracts.md](../architecture/stage-contracts.md) and the branch plans in `docs/plans/`; this log records the important choices and why they were made.

| ID | Decision | Rationale | Status |
|---|---|---|---|
| D1 | Three long-lived implementation branches (`crawler`, `client`, `frontend`) with `main` as integration; one stage PR per branch. | Keeps directory ownership and parallel work clean while enforcing joint stage gates. | Accepted |
| D2 | Shared `docs/architecture/stage-contracts.md` freezes DTOs, commands, events, run layout, lifecycle, and `Crawler Crate API (v1)` before branch work. | Parallel agents need one authoritative interface; changes land on `main` first. | Accepted |
| D3 | One SQLite `run.db` per run, owned by `crawler`, with a single writer actor and lease-fenced claims/completions. | Makes runs portable and durable, avoids cross-run contention, and fences stale/late workers. | Accepted |
| D4 | CSV/JSONL/manifest outputs are atomic SQLite-derived snapshots; CSV is UTF-8 BOM + CRLF + formula-hardened. | Exclusions and crashes cannot corrupt live exports; Windows spreadsheet safety requires hardening. | Accepted |
| D5 | Artifact writes use a two-stage pending-artifact protocol before being marked committed. | Prevents fenced or excluded workers from leaking files into listings or mirrors. | Accepted |
| D6 | HTTP-first crawling with manual redirects, explicit reqwest features, 10 MiB body cap, and fixed retry/timeout rules. | Preserves policy checks at every hop, avoids silent proxy/compression behavior, and bounds resource use. | Accepted |
| D7 | Browser automation uses `chromiumoxide` with dedicated per-site profiles (`<site-key>` = SHA-256 of registrable domain/exact host), headful only for user verification, cookies via CDP. | Supports installed Chrome/Edge, satisfies Chrome 136+ remote-debugging constraints, and avoids reading encrypted cookie DBs. | Accepted |
| D8 | Verification harvests cookies before closing the browser; imported cookies are host-only/Secure on HTTPS; harvested cookies supersede stale imported values; attempts count consecutive challenges; TTL lapse triggers headless re-harvest. | Makes the user-driven challenge handshake reliable without leaking stale credentials. | Accepted |
| D9 | One app-wide adjustable `RequestGate` (default 8) shared by all runs, plus a per-site semaphore and per-origin pacing; robots `Crawl-delay` is honored in full. | Enforces the user's global/per-site limits and politeness rules across batches. | Accepted |
| D10 | Crawler plan takes precedence for engine behavior; frontend is a static Next 16 export with Once UI 3.7.0 pinned, local fonts, single hash-routed shell, typed adapter + MockApi. | Tauri serves static assets; offline builds and deterministic UI tests require local assets and no server runtime. | Accepted |
| D11 | Tauri 2.13.1 with explicit command manifest, `core:default` plus generated allow permissions for manifest commands, Rust-side dialogs/opener, single-instance first, NSIS `offlineInstaller`. | Minimizes WebView privileges, prevents two instances sharing data, and installs offline. | Accepted |
| D12 | Imported Cookie headers stored with Windows DPAPI CurrentUser in `%LOCALAPPDATA%\MultiCrawler\secrets\cookies\<site_id>.dpapi`; `site_id` validated as saved-site UUIDv7. | Protects credentials at rest and blocks path-composition attacks from the WebView. | Accepted |
| D13 | Development follows the [AI Software Development Constitution](ai-software-development-constitution.md); implementer agents work in isolated worktrees; independent reviewer inspects actual diffs before integration; persistent roadmap/decisions/known-issues maintained in `docs/project/`. | Ensures quality, accountability, continuity across sessions, and avoids unverified AI-generated changes entering `main`. | Accepted |
| D14 | No user questions during unattended development; minor ambiguities are resolved with conventional choices documented here/in known issues; material unresolved risks are recorded openly. | User requested continuous autonomous development overnight. | Accepted |

## Notes

- Stage-level implementation choices (library versions, retry/timeout numbers, path mapping rules, flags caps) are recorded in the plans' Key Technical Decisions and in the stage contract rather than duplicated here.
- The `AppInfo.contract_version` numeric-vs-string mismatch between client Stage 1 and frontend Stage 1 is an integration defect, not a decision; tracked in [known-issues.md](known-issues.md).
