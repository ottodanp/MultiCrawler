use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

const EXPECTED_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; style-src-attr 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost; object-src 'none'; base-uri 'self'; frame-ancestors 'none'";

const EXPECTED_COMMANDS: [&str; 33] = [
    "get_app_info",
    "subscribe_events",
    "list_sites",
    "save_site",
    "delete_site",
    "start_run",
    "get_run",
    "get_run_config",
    "open_run_folder",
    "get_app_settings",
    "list_run_logs",
    "list_run_subdomains",
    "exclude_subdomain",
    "list_run_links",
    "cancel_run",
    "list_pattern_sets",
    "save_pattern_set",
    "delete_pattern_set",
    "list_run_matches",
    "list_run_files",
    "start_batch",
    "get_batch",
    "pause_run",
    "resume_run",
    "begin_verification",
    "complete_verification",
    "skip_verification",
    "set_cookie_header",
    "clear_cookie_header",
    "get_session_status",
    "list_runs",
    "save_app_settings",
    "pick_output_root",
];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn repo_root() -> PathBuf {
    manifest_dir()
        .parent()
        .and_then(Path::parent)
        .expect("src-tauri lives under the worktree root")
        .to_path_buf()
}

fn config() -> Value {
    serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json is valid JSON")
}

fn manifest_commands(build_rs: &str) -> Vec<String> {
    let marker = ".commands(&[";
    let start = build_rs
        .find(marker)
        .expect("build.rs declares an explicit command manifest")
        + marker.len();
    let rest = &build_rs[start..];
    let end = rest.find(']').expect("command manifest array is closed");
    rest[..end]
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or_else(|| panic!("command manifest entry {entry:?} is a quoted string"))
                .to_owned()
        })
        .collect()
}

fn handler_commands(lib_rs: &str) -> Vec<String> {
    let marker = "tauri::generate_handler![";
    let start = lib_rs
        .find(marker)
        .expect("lib.rs registers an invoke handler")
        + marker.len();
    let rest = &lib_rs[start..];
    let end = rest
        .find(']')
        .expect("invoke handler command list is closed");
    rest[..end]
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            entry
                .rsplit("::")
                .next()
                .expect("command path has a final segment")
                .to_owned()
        })
        .collect()
}

fn allow_permission(command: &str) -> String {
    format!("allow-{}", command.replace('_', "-"))
}

fn csp_directives(csp: &str) -> std::collections::BTreeMap<String, Vec<String>> {
    csp.split(';')
        .map(str::trim)
        .filter(|directive| !directive.is_empty())
        .map(|directive| {
            let mut tokens = directive.split_whitespace();
            let name = tokens
                .next()
                .expect("directive has a name")
                .to_ascii_lowercase();
            (name, tokens.map(str::to_owned).collect())
        })
        .collect()
}

fn read_u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[test]
fn nsis_bundle_metadata_window_and_icons_are_locked() {
    let config = config();
    let manifest_dir = manifest_dir();

    assert_eq!(config["productName"], "MultiCrawler");
    assert_eq!(config["identifier"], "com.ottodanp.multicrawler");
    let version = config["version"].as_str().expect("version is a string");
    let cargo_toml = fs::read_to_string(manifest_dir.join("Cargo.toml")).expect("read Cargo.toml");
    assert!(
        cargo_toml.contains(&format!("version = \"{version}\"")),
        "tauri.conf.json version {version} must match Cargo.toml package version"
    );

    let build = &config["build"];
    assert_eq!(build["frontendDist"], "../../frontend/out");
    assert_eq!(build["devUrl"], "http://localhost:3000");
    assert_eq!(build["beforeDevCommand"]["cwd"], "../../frontend");
    assert_eq!(build["beforeDevCommand"]["script"], "npm run dev");
    assert_eq!(build["beforeBuildCommand"]["cwd"], "../../frontend");
    assert_eq!(build["beforeBuildCommand"]["script"], "npm run build");
    assert_eq!(build["removeUnusedCommands"], true);

    let windows = config["app"]["windows"]
        .as_array()
        .expect("app.windows is an array");
    assert_eq!(windows.len(), 1, "exactly one main window is declared");
    assert_eq!(windows[0]["label"], "main");
    assert_eq!(windows[0]["title"], "MultiCrawler");
    assert_eq!(windows[0]["minWidth"], 1024);
    assert_eq!(windows[0]["minHeight"], 700);
    assert_eq!(windows[0]["resizable"], true);
    assert_eq!(config["app"]["withGlobalTauri"], false);

    let security = &config["app"]["security"];
    assert_eq!(
        security["capabilities"],
        json!(["default"]),
        "capabilities are an explicit file list, not an implicit directory scan"
    );
    assert!(
        matches!(
            security.get("dangerousDisableAssetCspModification"),
            None | Some(Value::Bool(false))
        ),
        "Tauri asset CSP hash/nonce injection must stay enabled"
    );

    let bundle = &config["bundle"];
    assert_eq!(bundle["active"], true);
    assert_eq!(bundle["targets"], json!(["nsis"]));
    assert_eq!(
        bundle["windows"]["webviewInstallMode"]["type"],
        "offlineInstaller"
    );
    assert_eq!(bundle["windows"]["nsis"]["installMode"], "currentUser");
    assert_eq!(
        bundle["icon"],
        json!([
            "icons/32x32.png",
            "icons/128x128.png",
            "icons/128x128@2x.png",
            "icons/icon.ico"
        ])
    );

    let expected_pngs = [
        ("icons/32x32.png", 32_u32, 32_u32),
        ("icons/128x128.png", 128, 128),
        ("icons/128x128@2x.png", 256, 256),
    ];
    for (relative, expected_width, expected_height) in expected_pngs {
        let path = manifest_dir.join(relative);
        let bytes = fs::read(&path)
            .unwrap_or_else(|error| panic!("icon {} must be readable: {error}", path.display()));
        assert!(
            bytes.len() > 24 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
            "{relative} must be a valid PNG"
        );
        assert_eq!(read_u32_be(&bytes, 16), expected_width, "{relative} width");
        assert_eq!(
            read_u32_be(&bytes, 20),
            expected_height,
            "{relative} height"
        );
    }

    let ico_path = manifest_dir.join("icons/icon.ico");
    let ico = fs::read(&ico_path).expect("icon.ico readable");
    assert!(ico.len() >= 6, "icon.ico header present");
    assert_eq!(read_u16_le(&ico, 0), 0, "ICO reserved field is zero");
    assert_eq!(read_u16_le(&ico, 2), 1, "ICO type is icon");
    let count = usize::from(read_u16_le(&ico, 4));
    assert!(count >= 1, "icon.ico contains at least one image");
    assert!(
        ico.len() >= 6 + count * 16,
        "icon.ico directory is complete"
    );
    let mut sizes = BTreeSet::new();
    for index in 0..count {
        let entry = 6 + index * 16;
        let width = if ico[entry] == 0 {
            256
        } else {
            u32::from(ico[entry])
        };
        let height = if ico[entry + 1] == 0 {
            256
        } else {
            u32::from(ico[entry + 1])
        };
        let size = read_u32_le(&ico, entry + 8) as usize;
        let offset = read_u32_le(&ico, entry + 12) as usize;
        assert!(size > 0, "icon image {index} has content");
        assert!(
            offset.checked_add(size).is_some_and(|end| end <= ico.len()),
            "icon image {index} stays inside icon.ico"
        );
        assert_eq!(width, height, "icon image {index} is square");
        sizes.insert(width);
    }
    assert!(sizes.contains(&256), "icon.ico includes a 256px image");
    assert!(sizes.contains(&32), "icon.ico includes a 32px image");
}

fn read_u32_be(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[test]
fn csp_is_locked_self_only_and_compatible_with_export_and_once_ui() {
    let config = config();
    let csp = config["app"]["security"]["csp"]
        .as_str()
        .expect("CSP is a configured string");
    assert_eq!(csp, EXPECTED_CSP);
    assert!(
        matches!(
            config["app"]["security"].get("dangerousDisableAssetCspModification"),
            None | Some(Value::Bool(false))
        ),
        "Tauri must be allowed to inject inline script hashes and style nonces"
    );

    let directives = csp_directives(csp);
    assert_eq!(directives["default-src"], vec!["'self'"]);
    assert_eq!(directives["script-src"], vec!["'self'"]);
    assert_eq!(directives["style-src"], vec!["'self'", "'unsafe-inline'"]);
    assert_eq!(
        directives["style-src-attr"],
        vec!["'unsafe-inline'"],
        "inline style attributes need an explicit attribute directive because Tauri adds a style-src nonce"
    );
    assert_eq!(directives["img-src"], vec!["'self'", "data:"]);
    assert_eq!(directives["font-src"], vec!["'self'", "data:"]);
    assert_eq!(
        directives["connect-src"],
        vec!["'self'", "ipc:", "http://ipc.localhost"]
    );
    assert_eq!(directives["object-src"], vec!["'none'"]);
    assert_eq!(directives["base-uri"], vec!["'self'"]);
    assert_eq!(directives["frame-ancestors"], vec!["'none'"]);

    for forbidden in [
        "unsafe-eval",
        "asset:",
        "https://",
        "ws://",
        "wss://",
        "blob:",
        "*",
    ] {
        assert!(
            !csp.contains(forbidden),
            "CSP must not contain {forbidden:?}: {csp}"
        );
    }
    // Only the Tauri IPC loopback endpoint may use http; no remote hosts.
    assert_eq!(
        csp.matches("http://").count(),
        1,
        "only Tauri IPC http host"
    );
    assert!(csp.contains("http://ipc.localhost"));
    assert!(
        !directives["script-src"]
            .iter()
            .any(|source| source == "'unsafe-inline'"),
        "inline scripts must rely on Tauri's sha256 hash injection, not unsafe-inline"
    );
    assert!(
        !directives["default-src"]
            .iter()
            .any(|source| source == "'unsafe-inline'"),
        "default-src stays self-only"
    );
    // Once UI/Next inline style attributes require the documented style-src-attr exception.
    assert!(
        directives["style-src-attr"]
            .iter()
            .any(|source| source == "'unsafe-inline'"),
        "Once UI inline style attributes need style-src-attr unsafe-inline"
    );

    // Validate against the production static export when present (always in the
    // client build environment; Stage 5 gate rebuilds it from frontend).
    let index_path = repo_root().join("frontend").join("out").join("index.html");
    let index = fs::read_to_string(&index_path).unwrap_or_else(|error| {
        panic!(
            "production static export {} must be readable: {error}",
            index_path.display()
        )
    });
    assert!(
        index.contains("id=\"theme-init\""),
        "Once UI ThemeInit inline bootstrap must be present and covered by Tauri hashes"
    );
    assert!(
        index.contains("self.__next_f"),
        "Next RSC inline bootstrap must be present and covered by Tauri hashes"
    );
    assert!(
        index.contains("<style"),
        "export contains inline style elements covered by Tauri style nonces"
    );
    assert!(
        !index.contains("<script src=\"http")
            && !index.contains("<script src='http")
            && !index.contains("href=\"http://")
            && !index.contains("href=\"https://"),
        "production export must not reference remote scripts or assets"
    );
}

fn effective_tauri_csp_directives(csp: &str, nonce: &str) -> BTreeMap<String, Vec<String>> {
    let mut directives = csp_directives(csp);
    directives
        .entry("style-src".to_owned())
        .or_default()
        .push(format!("'nonce-{nonce}'"));
    directives
}

/// CSP3: an explicit style-src-attr directive governs inline style attributes.
/// Without it, style-src falls back, and a nonce/hash in style-src makes
/// `'unsafe-inline'` ignored even for attributes.
fn inline_style_attribute_allowed(directives: &BTreeMap<String, Vec<String>>) -> bool {
    if let Some(attr) = directives.get("style-src-attr") {
        return attr.iter().any(|source| source == "'unsafe-inline'");
    }
    let Some(fallback) = directives.get("style-src") else {
        return false;
    };
    let has_nonce_or_hash = fallback.iter().any(|source| {
        source.starts_with("'nonce-")
            || source.starts_with("'sha256-")
            || source.starts_with("'sha384-")
            || source.starts_with("'sha512-")
    });
    fallback.iter().any(|source| source == "'unsafe-inline'") && !has_nonce_or_hash
}

#[test]
fn csp_style_nonce_preserves_inline_style_attribute_allowance() {
    let config = config();
    let csp = config["app"]["security"]["csp"]
        .as_str()
        .expect("CSP is a configured string");
    let effective = effective_tauri_csp_directives(csp, "testnonce");

    // Tauri's runtime style-src modification appends a random nonce.
    assert!(
        effective["style-src"]
            .iter()
            .any(|source| source == "'nonce-testnonce'"),
        "Tauri injects a style nonce into style-src"
    );
    assert_eq!(
        effective["style-src-attr"],
        vec!["'unsafe-inline'"],
        "style-src-attr must survive Tauri's style-src nonce injection"
    );
    assert!(
        inline_style_attribute_allowed(&effective),
        "inline style attributes must remain allowed under the effective Tauri policy"
    );

    // Regression control: without style-src-attr, the injected style-src nonce
    // suppresses 'unsafe-inline' for style attributes per CSP3.
    let mut without_attr = effective.clone();
    without_attr.remove("style-src-attr");
    assert!(
        !inline_style_attribute_allowed(&without_attr),
        "style-src nonce suppresses style-src unsafe-inline for attributes without style-src-attr"
    );

    // Script hashing remains enabled; no unsafe-inline/unsafe-eval script policy.
    assert_eq!(effective["script-src"], vec!["'self'"]);
    assert!(
        matches!(
            config["app"]["security"].get("dangerousDisableAssetCspModification"),
            None | Some(Value::Bool(false))
        ),
        "asset CSP modification remains enabled so script hashes and style nonces are injected"
    );
}

#[test]
fn manifest_capabilities_and_generated_permissions_match_contract() {
    let build_rs = include_str!("../build.rs");
    let commands = manifest_commands(build_rs);
    let expected: Vec<String> = EXPECTED_COMMANDS
        .iter()
        .map(|command| (*command).to_owned())
        .collect();
    assert_eq!(
        commands, expected,
        "build.rs command manifest must match the exact Stage 0-5 contract"
    );
    let unique: BTreeSet<&str> = commands.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), commands.len(), "manifest commands are unique");

    let lib_rs = include_str!("../src/lib.rs");
    assert_eq!(
        handler_commands(lib_rs),
        commands,
        "invoke handler must register exactly the explicit manifest, no debug/extra commands"
    );
    for forbidden_plugin in [
        "tauri_plugin_fs::init",
        "tauri_plugin_shell::init",
        "tauri_plugin_http::init",
        "tauri_plugin_updater::init",
    ] {
        assert!(
            !lib_rs.contains(forbidden_plugin),
            "Rust app must not register {forbidden_plugin}"
        );
    }
    let single_instance = lib_rs
        .find("tauri_plugin_single_instance::init")
        .expect("single-instance plugin registered");
    for plugin in ["tauri_plugin_dialog::init", "tauri_plugin_opener::init"] {
        let position = lib_rs
            .find(plugin)
            .unwrap_or_else(|| panic!("{plugin} is registered for Rust-side commands"));
        assert!(
            single_instance < position,
            "single-instance plugin must stay first before {plugin}"
        );
    }

    let manifest_dir = manifest_dir();
    let capabilities_dir = manifest_dir.join("capabilities");
    let mut capability_files: Vec<String> = fs::read_dir(&capabilities_dir)
        .expect("capabilities directory exists")
        .map(|entry| {
            entry
                .expect("capability entry readable")
                .file_name()
                .into_string()
                .expect("capability filename is UTF-8")
        })
        .filter(|name| name.ends_with(".json"))
        .collect();
    capability_files.sort();
    assert_eq!(
        capability_files,
        vec!["default.json".to_owned()],
        "only the explicit default capability file may be present"
    );
    let config = config();
    assert_eq!(
        config["app"]["security"]["capabilities"],
        json!(["default"])
    );

    let capability: Value = serde_json::from_str(
        &fs::read_to_string(capabilities_dir.join("default.json"))
            .expect("default capability readable"),
    )
    .expect("default capability valid JSON");
    assert_eq!(capability["identifier"], "default");
    assert_eq!(capability["windows"], json!(["main"]));

    let raw_permissions = capability["permissions"]
        .as_array()
        .expect("permissions array");
    let mut permissions = BTreeSet::new();
    for permission in raw_permissions {
        let name = permission
            .as_str()
            .expect("capability permission is a string")
            .to_owned();
        assert!(
            permissions.insert(name.clone()),
            "duplicate capability permission {name}"
        );
    }
    let expected_permissions: BTreeSet<String> = std::iter::once("core:default".to_owned())
        .chain(commands.iter().map(|command| allow_permission(command)))
        .collect();
    assert_eq!(
        permissions, expected_permissions,
        "capability must grant only core:default plus every manifest allow permission"
    );
    for permission in &permissions {
        for forbidden in [
            "fs:",
            "shell:",
            "http:",
            "https:",
            "dialog:",
            "opener:",
            "updater:",
            "core:fs",
            "core:shell",
            "core:http",
            "core:dialog",
            "core:opener",
            "core:updater",
        ] {
            assert!(
                !permission.starts_with(forbidden),
                "WebView must not receive plugin capability {permission}"
            );
        }
    }

    // tauri-build generates allow-<command> permission files for the manifest;
    // verify each command's generated allow permission exists and allows only it.
    let autogenerated = manifest_dir.join("permissions").join("autogenerated");
    for command in &commands {
        let permission_file = autogenerated.join(format!("{command}.toml"));
        let content = fs::read_to_string(&permission_file).unwrap_or_else(|error| {
            panic!(
                "generated permission {} must exist: {error}",
                permission_file.display()
            )
        });
        let allow_identifier = allow_permission(command);
        assert!(
            content.contains(&format!("identifier = \"{allow_identifier}\"")),
            "{command} generated permission declares {allow_identifier}"
        );
        assert!(
            content.contains(&format!("commands.allow = [\"{command}\"]")),
            "{command} generated permission allows {command}"
        );
    }
}

#[test]
fn removed_or_debug_command_is_not_registered_or_allowed() {
    let removed = "debug_dump_state";
    assert!(!EXPECTED_COMMANDS.contains(&removed));
    assert!(!include_str!("../build.rs").contains(removed));
    assert!(!include_str!("../src/lib.rs").contains(removed));
    assert!(
        !fs::read_to_string(manifest_dir().join("capabilities/default.json"))
            .expect("capability readable")
            .contains(&allow_permission(removed))
    );
    for command in EXPECTED_COMMANDS {
        for forbidden in ["debug", "admin", "dump", "shell", "eval"] {
            assert!(
                !command.contains(forbidden),
                "contract command {command} must not be a debug/admin command"
            );
        }
    }
}

#[test]
fn pinned_toolchain_and_plugin_dependencies_match_contract() {
    let manifest_dir = manifest_dir();
    let cargo_toml = fs::read_to_string(manifest_dir.join("Cargo.toml")).expect("read Cargo.toml");
    for expected in [
        "rust-version = \"1.92\"",
        "tauri-build = { version = \"=2.8.1\"",
        "tauri = { version = \"=2.13.1\"",
        "tauri-plugin-dialog = \"=2.9.0\"",
        "tauri-plugin-opener = \"=2.7.3\"",
        "tauri-plugin-single-instance = \"=2.5.5\"",
        "multicrawler-crawler = { path = \"../../crawler\" }",
    ] {
        assert!(
            cargo_toml.contains(expected),
            "Cargo.toml must pin the contract dependency: {expected}"
        );
    }
    for forbidden in [
        "tauri-plugin-fs =",
        "tauri-plugin-shell =",
        "tauri-plugin-http =",
        "tauri-plugin-updater =",
    ] {
        assert!(
            !cargo_toml.contains(forbidden),
            "Cargo.toml must not directly depend on {forbidden}"
        );
    }

    let package: Value = serde_json::from_str(
        &fs::read_to_string(repo_root().join("client").join("package.json"))
            .expect("read client/package.json"),
    )
    .expect("package.json valid JSON");
    assert_eq!(package["dependencies"]["@tauri-apps/api"], "2.13.0");
    assert_eq!(package["devDependencies"]["@tauri-apps/cli"], "2.13.1");
    assert_eq!(package["scripts"]["tauri"], "tauri");
    assert_eq!(package["scripts"]["dev"], "tauri dev");
    assert_eq!(package["scripts"]["build"], "tauri build");
    assert_eq!(package["scripts"]["build:debug"], "tauri build --debug");
}
