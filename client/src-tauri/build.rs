fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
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
        ]),
    ))
    .expect("failed to run tauri-build");
}
