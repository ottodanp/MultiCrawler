# Stage 0 — Foundation Test Results

**Status:** Passed
**Last updated:** 2026-12-17
**Main integration commits:** `71fd051` (crawler), `2720768` (client), `2d12aa6` (frontend), merged at `5346c22`

## Merged Branch Work

| Branch | Commit | Scope | Independent review |
|---|---|---|---|
| crawler | `71fd051` | Crate skeleton, config/DTO/event types, PSL scope base, `RequestGate`, frozen crawler API signatures | Plan doc reviews completed before implementation; Stage 0 tests run by orchestrator on `main`. |
| client | `2720768` | Tauri 2.13.1 shell, `get_app_info`, explicit command manifest, capabilities `core:default` + `allow-get-app-info`, single-instance first, NSIS `offlineInstaller`, 1024×700 minimum window | Stage 0 tests run by orchestrator on `main`. |
| frontend | `2d12aa6` | Next 16.5.2 + React 19.3.1 + Once UI 3.7.0 static shell, local fonts, `ops` theme, typed API/DTO layer, MockApi/TauriApi, hash router, contract-parity and export checks | Stage 0 checks run by orchestrator on `main`. |

## Checks Executed

| Check | Command | Result | Run by / where |
|---|---|---|---|
| Frontend install | `npm.cmd --prefix frontend ci` | Passed (410 packages; peer-dependency warnings for ESLint 10 vs Next plugins; 0 vulnerabilities) | Orchestrator on `main` |
| Frontend typecheck | `npm.cmd --prefix frontend run typecheck` | Passed | Orchestrator on `main` |
| Frontend lint | `npm.cmd --prefix frontend run lint` | Passed (0 errors/warnings) | Orchestrator on `main` |
| Frontend tests | `npm.cmd --prefix frontend run test` | Passed: 3 files, 19 tests | Orchestrator on `main` |
| Frontend static build | `npm.cmd --prefix frontend run build` | Passed; static export `/` and `/_not-found` | Orchestrator on `main` |
| Export scan | `npm.cmd --prefix frontend run check:export` | Passed: 4 HTML, 4 CSS, 19 JS; 84 local asset refs; no remote refs | Orchestrator on `main` |
| Crawler fmt | `cargo fmt --manifest-path crawler/Cargo.toml -- --check` | Passed | Orchestrator on `main` |
| Crawler clippy | `cargo clippy --manifest-path crawler/Cargo.toml --all-targets --all-features -- -D warnings` | Passed | Orchestrator on `main` |
| Crawler tests | `cargo test --manifest-path crawler/Cargo.toml` | Passed: 21 tests (1 unit, 7 API contract, 13 config contract) | Orchestrator on `main` |
| Client fmt/clippy | `cargo fmt` / `cargo clippy --all-targets --all-features -- -D warnings` (client manifest) | Passed | Orchestrator on `main` |
| Client tests | `cargo test --manifest-path client/src-tauri/Cargo.toml` | Passed: 4 tests (`app_contract`) | Orchestrator on `main` |
| Tauri debug build | `npm.cmd --prefix client run tauri -- build --debug --no-bundle` | Passed; embedded real frontend export | Orchestrator on `main` |
| App launch smoke | Start debug binary, wait 5 s, confirm process alive, stop | Passed (`alive_after_5s=True`) | Orchestrator on `main` |

## Stage Gate

- [x] All three stage branches merged to `main`
- [x] Branch suites pass on `main`
- [x] Tauri debug build + launch smoke
- [x] Roadmap / known issues / README updated
- [ ] Automated clicked-UI E2E (not available at Stage 0; tracked as KI-2)

**Gate result:** Passed. Tauri dev-asset behavior inside a Tauri shell was not exercised at Stage 0 because the client landed after the frontend work; production debug build embedded the exported frontend correctly.

## Live-Site Smoke

Not applicable at Stage 0 (no crawling yet).

## Not Verified / Known Gaps

- Tauri dev server (`tauri dev`) asset loading with Next 16/Turbopack was not separately exercised; the production debug build with embedded export passed.
- No automated clicked-UI E2E test exists (KI-2).
- Frontend MockApi registrable-domain approximation noted as fixture-only limitation (KI-4).

## Related Issues and Decisions

- D1, D2, D3, D10, D11, D13; KI-2, KI-4.
