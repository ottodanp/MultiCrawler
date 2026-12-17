# MultiCrawler Client

The Windows desktop shell and orchestration core for MultiCrawler. It is a
Tauri 2 application (`multicrawler-client`) that owns the app database, saved
sites and pattern sets, run/batch orchestration, output-directory allocation,
DPAPI-protected cookie headers, the shared concurrency gate, and the single
WebView event channel. The crawler engine lives in `../crawler`; the Next.js +
Once UI static frontend lives in `../frontend`.

## Prerequisites

- Windows 10 or 11 (x64). Only Windows bundles are configured.
- Rust 1.92 or newer with the MSVC toolchain (pinned in
  `src-tauri/Cargo.toml`; CI/dev machine tested with 1.97).
- Node.js 24 / npm 12 for the client CLI wrapper and the frontend export.
- A production frontend export in `../frontend/out/`. Cargo compilation runs
  Tauri's `generate_context!`, which requires that directory to exist. Build
  it with:

  ```powershell
  npm.cmd --prefix frontend ci
  npm.cmd --prefix frontend run build
  ```

  An untracked placeholder `../frontend/out/index.html` only satisfies Tauri's
  `generate_context!` compile-time check so `cargo check` can run. The client
  test suite inspects the real production export (Once UI `ThemeInit`, Next RSC
  inline scripts, inline style elements) in `installer_config`, so build the
  real export before running `cargo test`; a placeholder makes those tests
  fail. Real Tauri builds also require the real export.
- For the release build on a machine without NSIS / the WebView2 offline
  installer cached, network access to download Tauri's build tools is needed.
  The built installer itself installs WebView2 offline.

## Setup

```powershell
npm.cmd --prefix client ci
```

The client package pins `@tauri-apps/api 2.13.0` and `@tauri-apps/cli 2.13.1`.
Rust dependencies are locked in `src-tauri/Cargo.lock` (`tauri 2.13.1`,
`tauri-build 2.8.1`, `tauri-plugin-dialog 2.9.0`, `tauri-plugin-opener 2.7.3`,
`tauri-plugin-single-instance 2.5.5`). The client crate depends on the crawler
crate by path (`../../crawler`).

## Development and Build Commands

Run from the repository root:

```powershell
# Formatting check
cargo fmt --manifest-path client/src-tauri/Cargo.toml -- --check

# Lints (all targets/features, warnings denied)
cargo clippy --manifest-path client/src-tauri/Cargo.toml --all-targets --all-features -- -D warnings

# Client unit/integration tests (no WebView or real user data)
cargo test --manifest-path client/src-tauri/Cargo.toml --no-fail-fast

# Development mode (starts Next dev server at http://localhost:3000)
npm.cmd --prefix client run dev

# Debug desktop build, without an installer bundle
npm.cmd --prefix client run tauri -- build --debug --no-bundle
# (equivalent supported script: npm.cmd --prefix client run build:debug)
# binary: client/src-tauri/target/debug/multicrawler-client.exe

# Release Windows NSIS installer
npm.cmd --prefix client run build
# artifact: client/src-tauri/target/release/bundle/nsis/*-setup.exe
```

`beforeDevCommand` and `beforeBuildCommand` run `npm run dev` / `npm run build`
with `cwd: "../../frontend"` (relative to `src-tauri/`), so Tauri builds always
refresh the frontend export. `frontendDist` is `../../frontend/out`; `devUrl`
is `http://localhost:3000`.

The debug build uses the production frontend export and the production CSP;
it is the binary used for the Stage 1-4 desktop smoke. The release build adds
the NSIS installer.

Debug-only automation handle: setting `MULTICRAWLER_TEST_INSTANCE=1` skips the
single-instance plugin so an isolated automated test instance can run alongside
a user's open app. Release builds ignore this environment variable and always
enforce single-instance. See `scripts/usage-smoke.ps1` and the root README for
the Windows UI Automation usage smoke test.

## Architecture

- `src-tauri/src/lib.rs`: Tauri builder, plugin registration, managed
  `AppState { manager, output_root_picker }`, invoke handler, and the window
  close hook (`CloseRequested` prevents immediate exit, requests
  `RunManager::shutdown()` to pause active runs with `app_close` within a
  bounded grace period, then exits).
- `src-tauri/src/commands/`: thin async command handlers with
  `rename_all = "snake_case"`; they validate/forward to `RunManager` or the
  app DB actor. DTO/event fields serialize in `snake_case` matching
  `docs/architecture/stage-contracts.md`.
- `src-tauri/src/manager/`: `RunManager` owns active crawler handles, the
  shared app-wide `RequestGate`, the single event pump, startup reconciliation,
  run lifecycle controls, batch launch, directory allocation, output-root
  validation/retention, settings persistence, and folder opening. Verification
  actions are user-driven commands; no browser opens from event handlers.
- `src-tauri/src/db/`: `AppDb` actor over SQLite (WAL, `busy_timeout`,
  `foreign_keys=ON`, STRICT tables, `PRAGMA user_version` migrations). Stores
  sites, pattern sets, runs/batches, and app settings. It never stores secrets.
- `src-tauri/src/events.rs`: coalesced `AppEvent` channel payloads and event
  pump mapping; `seq`-fenced app-DB mirrors; logs/data/state are authoritative
  in SQLite/commands and events are refresh hints.
- `src-tauri/src/secrets.rs`: Windows DPAPI cookie store and browser-profile
  helpers.
- `src-tauri/src/manager/settings.rs`: `save_app_settings`,
  `pick_output_root`, `OutputRootChoice`, and the injectable
  `OutputRootPicker` seam (production `NativeOutputRootPicker` wraps the
  Rust-side dialog plugin).

### Commands overview

All commands are registered in the explicit `build.rs` manifest, in
`capabilities/default.json`, and in `lib.rs::generate_handler!`; tests assert
all three lists match the Stage 0-5 contract exactly (33 commands).

- Stage 0: `get_app_info`
- Stage 1: `subscribe_events`, `list_sites`, `save_site`, `delete_site`,
  `start_run`, `get_run`, `get_run_config`, `open_run_folder`,
  `get_app_settings`, `list_run_logs`
- Stage 2: `list_run_subdomains`, `exclude_subdomain`, `list_run_links`,
  `cancel_run`
- Stage 3: `list_pattern_sets`, `save_pattern_set`, `delete_pattern_set`,
  `list_run_matches`, `list_run_files`
- Stage 4: `start_batch`, `get_batch`, `pause_run`, `resume_run`,
  `begin_verification`, `complete_verification`, `skip_verification`,
  `set_cookie_header`, `clear_cookie_header`, `get_session_status`,
  `list_runs`
- Stage 5: `save_app_settings`, `pick_output_root`

`save_app_settings` accepts `{ output_root, global_concurrency }` and returns
the saved `AppSettings`. `global_concurrency` must be 1-128. `output_root`
must be absolute, exist as a directory, and canonicalize to either the
currently saved app-settings root or a directory returned by
`pick_output_root` and retained in backend memory (`RunManager` retained set;
not persisted per KTD5). Invalid input returns `CmdError` with field
`output_root` or `global_concurrency`, writes nothing, and does not change the
gate. Valid saves persist both rows transactionally and immediately update the
shared `RequestGate` limit for new acquisitions.

`pick_output_root` opens the native folder dialog from Rust (not from the
WebView), canonicalizes and retains the selected directory, and returns
`OutputRootChoice { path }` (`{ "path": null }` on cancel). Relative, missing,
or non-directory selections return a typed `output_root` validation error.
Tests inject a fake picker; no test opens a dialog or touches real user
directories.

## Security Boundaries

- **WebView capability** (`src-tauri/capabilities/default.json`): binds only
  window `main`; permissions are exactly `core:default` plus generated
  `allow-<command>` permissions for each of the 33 manifest commands. No
  `fs`, `shell`, `http`, `dialog`, `opener`, or `updater` plugin permissions
  (and no `core:` variants of those) are exposed to JavaScript. The Rust app
  registers the single-instance plugin first, then the dialog and opener
  plugins for Rust-side calls only. `withGlobalTauri` is `false`.
- **Command surface**: `build.rs` declares the explicit `AppManifest::new()
  .commands(&[...])` list; `tauri.conf.json` sets
  `build.removeUnusedCommands: true`; `lib.rs::generate_handler!` registers
  exactly that list. `app.security.capabilities` explicitly lists
  `["default"]`. A command removed from the manifest/capability is not
  callable.
- **CSP** (`tauri.conf.json`, locked in `tests/installer_config.rs`):

  ```text
  default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; style-src-attr 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost; object-src 'none'; base-uri 'self'; frame-ancestors 'none'
  ```

  It is self-only with no remote scripts/assets/hosts and no `unsafe-eval` or
  `asset:` broadening. Tauri's asset CSP modification is left enabled: it
  hashes non-empty inline scripts (Next RSC bootstrap and Once UI `ThemeInit`)
  with SHA-256 into `script-src`, and injects a random nonce into `<style>`
  elements and the effective `style-src` at serve time. Under CSP3 that
  `style-src` nonce causes `'unsafe-inline'` in `style-src` to be ignored for
  inline `style="..."` attributes, which Once UI/Next SSR and runtime styles
  rely on. The explicit `style-src-attr 'unsafe-inline'` directive is therefore
  required: it allows inline style attributes while `<style>` elements still
  require Tauri's nonce or `'self'`. This is the only inline allowance;
  `script-src` remains `'self'` with Tauri hash injection and has no
  `'unsafe-inline'` or `'unsafe-eval'`. `connect-src` adds only `ipc:` and the
  Tauri IPC loopback `http://ipc.localhost`; `img-src`/`font-src` keep local
  `data:`. A headless-Chrome regression confirmed that with a `style-src`
  nonce, inline style attributes resolve without `style-src-attr` and with it
  resolve (computed style applies). The final export is revalidated at the
  Stage 5 gate after frontend U9 lands.
- **Dialog/opener**: native folder picking and run-folder reveal happen in
  Rust through validated commands; the WebView never receives dialog/opener
  permissions and the app starts no localhost HTTP server (the Next dev server
  is only used by `tauri dev`).
- **Secrets**: imported Cookie headers are encrypted with Windows DPAPI in
  `CurrentUser` scope (never `LOCAL_MACHINE`) and stored only as
  `%LOCALAPPDATA%\MultiCrawler\secrets\cookies\<site_id>.dpapi`. Commands
  require a canonical UUIDv7 `site_id` matching an existing saved site before
  composing a secret path; CR/LF/control characters are rejected; status
  commands report only presence/length/profile existence. Secret values never
  enter `app.db`, logs, manifests, CSVs, events, errors, or browser profiles.
  Corrupt blobs are treated as missing secrets with typed errors, never panics.
- **Validation/path rules**: run directories are created exclusively under the
  validated output root; `open_run_folder` accepts only a run ID plus an
  optional whitelisted subpath (`links`, `flags`, `saved`, `mirror`, `logs`),
  canonicalizes, and verifies containment. Per-batch `output_root` overrides
  use the same saved-root-or-retained-picker rule and never change saved
  defaults. Site/pattern inputs are validated before writes; app DB writes are
  transactional.

## App Data Locations

| Path | Contents |
| --- | --- |
| `%APPDATA%\MultiCrawler\app.db` (plus WAL/SHM) | Client-owned SQLite app state: sites, pattern sets, batches, runs, and app settings. No secrets. |
| `%LOCALAPPDATA%\MultiCrawler\secrets\cookies\<site_id>.dpapi` | DPAPI CurrentUser-encrypted imported Cookie header for one saved site. |
| `%LOCALAPPDATA%\MultiCrawler\browser-profiles\<site-key>\` | Persistent per-site Chromium profile; `<site-key>` is the lowercase SHA-256 hex of the normalized registrable domain (or exact start host for IP/`localhost`). |
| `%USERPROFILE%\Documents\MultiCrawler` (default) | Default output root for runs; configurable in app settings only through the validated saved/retained rules. |
| `<output-root>\<slug>_<YYYYMMDD-HHMMSS>_<run-id-8>\` | Per-run directory containing `run.json`, crawler-owned `run.db`, `links/`, `flags/`, `logs/`, optional `saved/`, and `mirror/`. |

`get_app_settings` returns contract defaults (`Documents\MultiCrawler`,
concurrency `8`) when rows are absent.

## Release Installer (NSIS)

`tauri.conf.json` is finalized for Windows release:

- `productName`: `MultiCrawler`
- `identifier`: `com.ottodanp.multicrawler`
- `version`: `0.1.0` (matches `Cargo.toml`)
- `bundle.targets`: `["nsis"]`
- `bundle.windows.nsis.installMode`: `"currentUser"` (per-user install in
  `%LOCALAPPDATA%`, HKCU registration, no administrator elevation)
- `bundle.windows.webviewInstallMode`: `{ "type": "offlineInstaller" }` (the
  ~127 MB WebView2 offline installer is embedded so a machine without
  WebView2 can install offline; the installer is correspondingly about 127 MB
  larger than a bootstrapper build)
- `main` window: 1280x800 default, minimum 1024x700, resizable, title
  `MultiCrawler`
- icons: `icons/32x32.png`, `icons/128x128.png`, `icons/128x128@2x.png`
  (256x256), and `icons/icon.ico` (32/128/256 entries), validated by tests

Build the installer from the repository root:

```powershell
npm.cmd --prefix client run build
```

The produced installer is `client/src-tauri/target/release/bundle/nsis/*-setup.exe`
(typically `MultiCrawler_0.1.0_x64-setup.exe`). It is unsigned in this stage;
Windows SmartScreen may warn on first run. Code signing is deferred.

Installation is per-user and needs no admin rights. The installer registers an
uninstall entry and Start Menu/desktop shortcut as configured by NSIS.
Uninstalling removes the installed application files, shortcuts, and
uninstall registration; it leaves crawled outputs under
`Documents\MultiCrawler` (or the configured output root), `app.db`, DPAPI
secret blobs, and browser profiles intact for safety. Delete those directories
manually if a full data purge is wanted. The app has no auto-update.

## Tests

Integration tests are under `src-tauri/tests/` and use temporary directories,
the real crawler crate with local fixture servers, and isolated local-data
roots; they do not contact the Internet, open dialogs, or touch real user app
data or registry keys. Highlights:

- `settings_commands.rs`: `save_app_settings` / `pick_output_root` validation,
  persistence, retained-picker behavior, cancel/error paths, transactional
  rollback, contract DTO serialization, and immediate `RequestGate` updates via
  an injectable picker. Command wrapper unit tests cover picker task error
  mapping. The real native folder dialog is not opened by automated tests; it
  is exercised by the manual/installed gate picker check.
- `installer_config.rs`: NSIS/bundle/window/icon config, CSP policy (including
  a regression test that Tauri's style nonce leaves `style-src-attr`
  effective for inline style attributes), production export compatibility,
  explicit capability list, exact contract command manifest/capability/generated
  permissions, removed-command absence, and pinned toolchain/dependency
  versions.
- `app_contract.rs`: shell config, exact command registration/allow
  permissions, snake_case DTO shapes, and `get_app_info` versions.
- Existing Stage 1-4 suites cover sites/settings storage, directories, run
  manager, queries, batches, recovery, event guards, DPAPI secrets, sessions,
  and verification.

## Troubleshooting and Known Limitations

- **Build fails with missing `frontendDist`**: `generate_context!` requires
  `frontend/out` to exist. Build the real frontend export
  (`npm.cmd --prefix frontend run build`); an untracked placeholder
  `frontend/out/index.html` is only enough for compile checks such as
  `cargo check`, not the real export assertions in the client test suite.
  `installer_config` tests fail against a placeholder because they verify the
  real Once UI/Next bootstrap export under the CSP.
- **Release build needs network/tooling**: Tauri may need to download NSIS
  and the WebView2 offline installer package the first time. If downloads are
  unavailable, the Cargo tests and debug build still work; report the exact
  tooling failure instead of installing system-wide tools.
- **Installer is large**: `offlineInstaller` adds roughly 127 MB to bundle
  WebView2 for offline installs. This is intentional (KTD9).
- **SmartScreen / unsigned build**: expected for the unsigned release; no
  code-signing identity is configured.
- **Blank/broken page after a frontend change**: the CSP is validated against
  the production export; re-run the frontend build and the installer config
  tests. Do not add remote script/asset allowances, `unsafe-eval`, or
  `asset:` protocol broadening; use Tauri's hash/nonce mechanism.
- **Live browser features**: browser rendering and challenge verification
  require Chrome, Edge, or Chromium installed; HTTP-only crawling still works
  without one. Real anti-bot behavior is verified only by explicit bounded
  live smoke tests, not automated suites.
- **Manual UI coverage**: full clicked-UI WebView2 E2E automation is not part
  of this suite (KI-2); installed-app/clean-Windows smoke is a Stage 5 gate
  activity. Live challenged-site handshakes remain gate/manual checks (KI-3).
- **Windows only**: no macOS/Linux bundles. Tests that exercise DPAPI run only
  on Windows and use temporary blobs.
- **A second launch** focuses the existing `main` window via the single-instance
  plugin instead of starting another process.
