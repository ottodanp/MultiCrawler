use std::collections::BTreeSet;
use std::future::Future;
use std::path::Path;
use std::task::{Context, Poll, Waker};

use multicrawler_client_lib::commands::get_app_info;
use serde_json::{Value, json};

fn block_on_ready<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("get_app_info future should complete without yielding"),
    }
}

fn config() -> Value {
    serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json is valid JSON")
}

fn capability_documents() -> Vec<(String, Value)> {
    let capabilities_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    let mut documents = Vec::new();
    for entry in std::fs::read_dir(&capabilities_dir).expect("capabilities directory exists") {
        let path = entry.expect("capability entry is readable").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("capability file name is UTF-8")
            .to_owned();
        let raw = std::fs::read_to_string(&path).expect("capability file is readable");
        let parsed: Value = serde_json::from_str(&raw).expect("capability file is valid JSON");
        documents.push((name, parsed));
    }
    assert!(
        !documents.is_empty(),
        "at least one capability file must exist"
    );
    documents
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

fn allow_permission(command: &str) -> String {
    format!("allow-{}", command.replace('_', "-"))
}

#[test]
fn tauri_config_pins_the_shell_contract() {
    let config = config();

    assert_eq!(config["productName"], "MultiCrawler");
    assert_eq!(config["identifier"], "com.ottodanp.multicrawler");

    let build = &config["build"];
    assert_eq!(build["frontendDist"], "../../frontend/out");
    assert_eq!(build["devUrl"], "http://localhost:3000");

    let before_dev = &build["beforeDevCommand"];
    assert_eq!(before_dev["cwd"], "../../frontend");
    let dev_script = before_dev["script"]
        .as_str()
        .expect("beforeDevCommand.script is a string");
    assert!(
        dev_script.contains("npm") && dev_script.contains("dev"),
        "unexpected beforeDevCommand: {dev_script}"
    );

    let before_build = &build["beforeBuildCommand"];
    assert_eq!(before_build["cwd"], "../../frontend");
    let build_script = before_build["script"]
        .as_str()
        .expect("beforeBuildCommand.script is a string");
    assert!(
        build_script.contains("npm") && build_script.contains("run build"),
        "beforeBuildCommand must target the frontend build script: {build_script}"
    );

    let windows = config["app"]["windows"]
        .as_array()
        .expect("app.windows is an array");
    assert_eq!(windows.len(), 1, "the app declares exactly one main window");
    let main_window = &windows[0];
    assert_eq!(main_window["label"], "main");
    assert_eq!(main_window["minWidth"], 1024);
    assert_eq!(main_window["minHeight"], 700);
    assert_eq!(config["app"]["withGlobalTauri"], false);

    let csp = config["app"]["security"]["csp"]
        .as_str()
        .expect("a CSP string is configured");
    assert!(
        csp.contains("default-src 'self'"),
        "CSP must start from self-only defaults: {csp}"
    );
    assert!(
        !csp.contains("unsafe-eval"),
        "CSP must not allow unsafe-eval: {csp}"
    );

    let bundle = &config["bundle"];
    assert_eq!(bundle["targets"], json!(["nsis"]));
    assert_eq!(
        bundle["windows"]["webviewInstallMode"]["type"],
        "offlineInstaller"
    );
    assert_eq!(bundle["windows"]["nsis"]["installMode"], "currentUser");

    let icons = bundle["icon"].as_array().expect("bundle.icon is an array");
    assert!(
        !icons.is_empty(),
        "bundle.icon must list placeholder app icons"
    );
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for icon in icons {
        let icon_path = manifest_dir.join(icon.as_str().expect("icon path is a string"));
        assert!(
            icon_path.is_file(),
            "icon {} must exist",
            icon_path.display()
        );
    }
}

#[test]
fn capabilities_grant_only_core_and_manifest_commands_on_main_window() {
    let build_rs = include_str!("../build.rs");
    let commands = manifest_commands(build_rs);
    let expected_commands: Vec<String> = [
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
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    assert_eq!(commands, expected_commands);

    let expected_permissions: BTreeSet<String> = std::iter::once("core:default".to_owned())
        .chain(commands.iter().map(|command| allow_permission(command)))
        .collect();

    let documents = capability_documents();
    assert!(
        documents.iter().any(|(name, _)| name == "default.json"),
        "capabilities/default.json must exist"
    );

    for (name, capability) in &documents {
        assert_eq!(capability["identifier"], "default", "{name} identifier");
        assert_eq!(
            capability["windows"],
            json!(["main"]),
            "{name} binds only the main window"
        );

        let permissions: BTreeSet<String> = capability["permissions"]
            .as_array()
            .unwrap_or_else(|| panic!("{name} permissions must be an array"))
            .iter()
            .map(|permission| {
                permission
                    .as_str()
                    .unwrap_or_else(|| panic!("{name} permissions must be strings"))
                    .to_owned()
            })
            .collect();

        assert!(
            permissions.contains("core:default"),
            "{name} must include core:default"
        );
        for command in &commands {
            let allowed = allow_permission(command);
            assert!(
                permissions.contains(&allowed),
                "{name} must include generated permission {allowed}"
            );
        }
        assert_eq!(
            permissions, expected_permissions,
            "{name} must grant only core:default and manifest command permissions"
        );

        for permission in &permissions {
            for forbidden in ["fs:", "shell:", "http:", "dialog:", "opener:", "updater:"] {
                assert!(
                    !permission.starts_with(forbidden),
                    "{name} must not grant plugin permission {permission}"
                );
            }
        }
    }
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

#[test]
fn invoke_handler_registers_exactly_manifest_commands() {
    let build_rs = include_str!("../build.rs");
    let lib_rs = include_str!("../src/lib.rs");
    let commands = manifest_commands(build_rs);
    assert_eq!(
        handler_commands(lib_rs),
        commands,
        "invoke handler must register exactly the explicit manifest with no extra or debug commands"
    );
    for command in &commands {
        assert!(
            lib_rs.contains(&format!("::{command}")),
            "lib.rs invoke handler must register {command}"
        );
    }
}

#[test]
fn single_instance_plugin_is_registered_first() {
    let lib_rs = include_str!("../src/lib.rs");
    let single_instance = lib_rs
        .find("tauri_plugin_single_instance::init")
        .expect("single-instance plugin is registered");
    for other_plugin in ["tauri_plugin_dialog::init", "tauri_plugin_opener::init"] {
        if let Some(position) = lib_rs.find(other_plugin) {
            assert!(
                single_instance < position,
                "single-instance plugin must be registered before {other_plugin}"
            );
        }
    }
}

#[test]
fn get_app_info_returns_contract_versions_and_snake_case_fields() {
    let info = block_on_ready(get_app_info());

    assert!(!info.app_version.trim().is_empty());
    assert_eq!(info.contract_version, 1);
    assert_eq!(info.schema_version, 3);

    let serialized = serde_json::to_value(&info).expect("AppInfo serializes");
    assert_eq!(
        serialized,
        json!({
            "app_version": info.app_version,
            "contract_version": 1,
            "schema_version": 3,
        })
    );
}

#[test]
fn command_request_and_response_dtos_serialize_snake_case_optional_fields() {
    use multicrawler_client_lib::manager::history::RunPage;
    use multicrawler_client_lib::manager::{StartBatchRequest, StartRunRequest};
    use multicrawler_client_lib::secrets::SessionStatus;

    let batch: StartBatchRequest =
        serde_json::from_value(json!({"site_ids": ["a", "b"]})).expect("optional batch fields");
    assert_eq!(batch.site_ids, vec!["a", "b"]);
    assert_eq!(batch.global_concurrency, None);
    assert_eq!(batch.output_root, None);
    assert_eq!(
        serde_json::to_value(StartBatchRequest {
            site_ids: vec!["a".to_owned()],
            global_concurrency: None,
            output_root: None,
        })
        .expect("batch request JSON"),
        json!({
            "site_ids": ["a"],
            "global_concurrency": null,
            "output_root": null,
        })
    );

    let run: StartRunRequest =
        serde_json::from_value(json!({"site_id": "site"})).expect("optional run fields");
    assert_eq!(run.site_id, "site");
    assert_eq!(run.per_site_concurrency, None);
    assert_eq!(run.global_concurrency, None);
    assert_eq!(run.output_root, None);
    assert_eq!(
        serde_json::to_value(StartRunRequest {
            site_id: "site".to_owned(),
            ..StartRunRequest::default()
        })
        .expect("run request JSON"),
        json!({
            "site_id": "site",
            "per_site_concurrency": null,
            "global_concurrency": null,
            "output_root": null,
        })
    );

    assert_eq!(
        serde_json::to_value(RunPage {
            items: Vec::new(),
            next_cursor: None,
        })
        .expect("RunPage JSON"),
        json!({"items": [], "next_cursor": null})
    );
    assert_eq!(
        serde_json::to_value(SessionStatus {
            cookie_header_present: false,
            cookie_header_length: 0,
            profile_exists: false,
        })
        .expect("SessionStatus JSON"),
        json!({
            "cookie_header_present": false,
            "cookie_header_length": 0,
            "profile_exists": false,
        })
    );
}

#[test]
fn run_progress_and_summary_json_include_live_telemetry_fields() {
    use multicrawler_client_lib::manager::run_handle::RunSummary;
    use multicrawler_crawler::{RunProgress, RunState};

    let progress = RunProgress {
        queued: 2,
        in_flight: 1,
        done: 3,
        failed: 4,
        skipped: 5,
        excluded: 6,
        pages_per_second: Some(1.25),
        active_hosts: 2,
        in_flight_requests: 7,
        downloaded_bytes: 4096,
        uploaded_bytes: 1024,
    };
    assert_eq!(
        serde_json::to_value(&progress).expect("RunProgress JSON"),
        json!({
            "queued": 2,
            "in_flight": 1,
            "done": 3,
            "failed": 4,
            "skipped": 5,
            "excluded": 6,
            "pages_per_second": 1.25,
            "active_hosts": 2,
            "in_flight_requests": 7,
            "downloaded_bytes": 4096,
            "uploaded_bytes": 1024,
        })
    );

    let summary = RunSummary {
        run_id: "run-contract".to_owned(),
        batch_id: "batch-contract".to_owned(),
        site_id: "site-contract".to_owned(),
        site_name: "Contract Site".to_owned(),
        root_url: "http://127.0.0.1/".to_owned(),
        registrable_domain: "127.0.0.1".to_owned(),
        output_dir: "C:/outputs/run-contract".to_owned(),
        state: RunState::Completed,
        pause_reason: None,
        error_summary: None,
        created_at: "2026-12-17T00:00:00.000Z".to_owned(),
        started_at: Some("2026-12-17T00:00:01.000Z".to_owned()),
        finished_at: Some("2026-12-17T00:00:02.000Z".to_owned()),
        progress: progress.clone(),
        pending_verification: None,
    };
    let serialized = serde_json::to_value(&summary).expect("RunSummary JSON");
    assert_eq!(
        serialized["progress"],
        serde_json::to_value(&progress).expect("RunProgress JSON")
    );
    let progress_keys: BTreeSet<&str> = serialized["progress"]
        .as_object()
        .expect("progress object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        progress_keys,
        BTreeSet::from([
            "queued",
            "in_flight",
            "done",
            "failed",
            "skipped",
            "excluded",
            "pages_per_second",
            "active_hosts",
            "in_flight_requests",
            "downloaded_bytes",
            "uploaded_bytes",
        ])
    );
}
