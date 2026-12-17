//! Atomic run exporters for link CSVs, flag matches, logs, and `run.json`.

pub mod csv;
pub mod files;
pub mod manifest;
pub mod mirror;
pub mod publish;
pub mod raw;
pub(crate) mod safe_fs;

use std::fs::{self, File, OpenOptions};
use std::io::Read as _;
use std::path::Path;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::api::{LinkClassification, LinkRow};
use crate::error::CrawlError;
use crate::events::{LogEntry, RunProgress};
use crate::store::queries;
use crate::store::{ArtifactFile, Store, StoredRun};

pub use manifest::{MANIFEST_SCHEMA_VERSION, ManifestFile, OutputFile, RunCounts, RunManifest};

/// Export the terminal snapshot for a run and increment `export_generation`.
pub async fn export_snapshot(store: &Store) -> Result<RunManifest, CrawlError> {
    store.export_snapshot().await
}

impl Store {
    /// Export all contract outputs atomically and write `run.json` last.
    pub async fn export_snapshot(&self) -> Result<RunManifest, CrawlError> {
        let _guard = self.export_lock().lock().await;
        let run_dir = self.run_dir().to_path_buf();
        crate::run_dir::create_run_layout(&run_dir)?;
        let hook_context = run_dir.display().to_string();
        crate::test_hooks::point("export", &hook_context)?;
        crate::test_hooks::point("before_export", &hook_context)?;

        let export_data = self.read(|connection| {
            connection
                .execute_batch("BEGIN")
                .map_err(queries::storage_error)?;
            let result = (|| -> Result<ExportData, CrawlError> {
                let run = queries::load_run(connection)?;
                let progress = queries::run_progress(connection)?;
                let links = queries::load_links(connection)?;
                let excluded_hosts = queries::load_excluded_hosts(connection)?;
                let logs = queries::load_all_logs(connection)?;
                let (saved_files, mirrored_files) = queries::committed_artifact_counts(connection)?;
                let blocked_challenges = queries::count_blocked_challenges(connection)?;
                let robots_skipped =
                    queries::count_skipped_reason(connection, "robots_disallowed")?;
                let artifacts = queries::load_committed_artifacts(connection)?;
                let matches = queries::load_active_matches(connection)?;
                let coverage = queries::load_scan_coverage(connection)?;
                let raw_skipped = queries::count_raw_skipped(connection)?;
                Ok(ExportData {
                    run,
                    progress,
                    links,
                    excluded_hosts,
                    logs,
                    saved_files,
                    mirrored_files,
                    blocked_challenges,
                    robots_skipped,
                    artifacts,
                    matches,
                    coverage,
                    raw_skipped,
                })
            })();
            match result {
                Ok(data) => {
                    connection
                        .execute_batch("COMMIT")
                        .map_err(queries::storage_error)?;
                    Ok(data)
                }
                Err(error) => {
                    let _ = connection.execute_batch("ROLLBACK");
                    Err(error)
                }
            }
        })?;

        let mut internal = Vec::new();
        let mut external = Vec::new();
        let mut excluded = Vec::new();
        let scope_info = crate::url_scope::ScopeInfo {
            registrable_domain: export_data.run.config.registrable_domain.clone(),
            scope: export_data.run.config.scope,
        };
        for mut link in export_data.links {
            match queries::classify_link_policy(&mut link, &scope_info, &export_data.excluded_hosts)
            {
                LinkClassification::Internal => internal.push(link),
                LinkClassification::External => external.push(link),
                LinkClassification::Excluded => excluded.push(link),
            }
        }

        let counts = RunCounts {
            queued: export_data.progress.queued,
            in_flight: export_data.progress.in_flight,
            done: export_data.progress.done,
            failed: export_data.progress.failed,
            skipped: export_data.progress.skipped,
            excluded: export_data.progress.excluded,
            active_hosts: export_data.progress.active_hosts,
            links_internal: internal.len() as u64,
            links_external: external.len() as u64,
            links_excluded: excluded.len() as u64,
            matches: export_data.matches.len() as u64,
            pages_scanned: export_data.coverage.pages_scanned,
            pages_partial: export_data.coverage.pages_partial,
            non_text_skipped: export_data.coverage.non_text_skipped,
            scan_failed: export_data.coverage.scan_failed,
            matches_truncated: export_data.coverage.matches_truncated,
            raw_skipped: export_data.raw_skipped,
            robots_skipped: export_data.robots_skipped,
            blocked_challenges: export_data.blocked_challenges,
            saved_files: export_data.saved_files,
            mirrored_files: export_data.mirrored_files,
        };

        let internal_path = run_dir.join("links").join("internal.csv");
        let external_path = run_dir.join("links").join("external.csv");
        let excluded_path = run_dir.join("links").join("excluded.csv");
        let matches_path = run_dir.join("flags").join("matches.jsonl");
        let log_path = run_dir.join("logs").join("run.log");
        let manifest_path = crate::run_dir::manifest_path(&run_dir);

        csv::write_links_csv_atomic(&internal_path, false, &internal)?;
        csv::write_links_csv_atomic(&external_path, false, &external)?;
        csv::write_links_csv_atomic(&excluded_path, true, &excluded)?;
        csv::write_matches_jsonl_atomic(&matches_path, &export_data.matches)?;
        csv::write_log_atomic(&log_path, &export_data.logs)?;

        let mut outputs = Vec::new();
        for relative_path in [
            "links/internal.csv",
            "links/external.csv",
            "links/excluded.csv",
            "flags/matches.jsonl",
            "logs/run.log",
        ] {
            let absolute = run_dir.join(relative_path);
            let (size_bytes, sha256) = hash_file(&absolute)?;
            outputs.push(OutputFile {
                path: relative_path.to_owned(),
                size_bytes,
                sha256,
            });
        }

        let generation = export_data.run.export_generation + 1;
        let files = export_data
            .artifacts
            .into_iter()
            .map(|artifact| {
                let ArtifactFile {
                    relative_path,
                    kind,
                    size_bytes,
                    sha256,
                    excluded,
                    host,
                } = artifact;
                ManifestFile {
                    path: relative_path,
                    kind,
                    size_bytes,
                    sha256,
                    excluded,
                    host,
                }
            })
            .collect();
        crate::test_hooks::point("export_before_manifest", &hook_context)?;
        let manifest = RunManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            run_id: export_data.run.run_id,
            site_id: export_data.run.site_id,
            batch_id: export_data.run.batch_id,
            created_at: export_data.run.created_at,
            started_at: export_data.run.started_at,
            finished_at: export_data.run.finished_at,
            state: export_data.run.state,
            pause_reason: export_data.run.pause_reason,
            error_summary: export_data.run.error_summary,
            export_generation: generation,
            config_snapshot: export_data.run.config,
            browser_version: export_data.run.browser_version,
            counts,
            outputs,
            files,
        };
        let mut manifest_bytes =
            serde_json::to_vec_pretty(&manifest).map_err(|error| CrawlError::Storage {
                path: Some(manifest_path.clone()),
                message: error.to_string(),
            })?;
        manifest_bytes.push(b'\n');
        write_atomic(&manifest_path, |file| {
            use std::io::Write as _;
            file.write_all(&manifest_bytes)
                .map_err(|error| storage_error(&manifest_path, error))
        })?;
        self.set_export_generation(generation).await?;
        Ok(manifest)
    }
}

struct ExportData {
    run: StoredRun,
    progress: RunProgress,
    links: Vec<LinkRow>,
    excluded_hosts: std::collections::HashSet<String>,
    logs: Vec<LogEntry>,
    saved_files: u64,
    mirrored_files: u64,
    blocked_challenges: u64,
    robots_skipped: u64,
    artifacts: Vec<ArtifactFile>,
    matches: Vec<crate::api::MatchRow>,
    coverage: crate::api::ScanCoverage,
    raw_skipped: u64,
}

/// Write `final_path` through a synced `.tmp-<uuid>` file and atomic rename.
pub(crate) fn write_atomic<F>(final_path: &Path, write: F) -> Result<(), CrawlError>
where
    F: FnOnce(&mut File) -> Result<(), CrawlError>,
{
    let parent = final_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp_path = parent.join(format!(".tmp-{}", Uuid::now_v7()));
    let result = (|| -> Result<(), CrawlError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|error| storage_error(final_path, error))?;
        write(&mut file)?;
        file.sync_all()
            .map_err(|error| storage_error(final_path, error))?;
        drop(file);
        fs::rename(&temp_path, final_path).map_err(|error| storage_error(final_path, error))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

fn hash_file(path: &Path) -> Result<(u64, String), CrawlError> {
    let mut file = File::open(path).map_err(|error| storage_error(path, error))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| storage_error(path, error))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    Ok((total, hex_encode(&digest)))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(HEX[(byte >> 4) as usize]));
        output.push(char::from(HEX[(byte & 0x0f) as usize]));
    }
    output
}

fn storage_error(path: &Path, error: impl std::fmt::Display) -> CrawlError {
    CrawlError::Storage {
        path: Some(path.to_path_buf()),
        message: error.to_string(),
    }
}

pub(crate) fn stage_error(path: &Path, error: impl std::fmt::Display) -> CrawlError {
    storage_error(path, error)
}
