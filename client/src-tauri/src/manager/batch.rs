//! Batch launch, batch summaries, output-root retention, and shared gate limits.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use multicrawler_crawler::{CrawlRun, RunSecrets, RunState};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::clock::now_timestamp;
use crate::db::{BatchCounts, NewBatchRecord, NewRunRecord, ResolvedRunSnapshot};
use crate::error::{CmdError, validation_from_crawl};

use super::dirs;
use super::run_handle::{RunSummary, StartRunRequest, StartRunResult};
use super::{MAX_GLOBAL_CONCURRENCY, MIN_GLOBAL_CONCURRENCY, RunManager};

/// Request fields for `start_batch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartBatchRequest {
    pub site_ids: Vec<String>,
    pub global_concurrency: Option<u32>,
    pub output_root: Option<String>,
}

/// Result of `start_batch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartBatchResult {
    pub batch_id: String,
    pub runs: Vec<RunSummary>,
}

/// Reload-safe batch overview returned by `get_batch`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchSummary {
    pub batch_id: String,
    pub created_at: String,
    pub global_concurrency: u32,
    pub total_runs: u64,
    pub active_runs: u64,
    pub queued_runs: u64,
    pub completed_runs: u64,
    pub failed_runs: u64,
    pub runs: Vec<RunSummary>,
}

pub(super) fn counts_from_summaries(runs: &[RunSummary]) -> BatchCounts {
    let mut counts = BatchCounts {
        total_runs: runs.len() as u64,
        ..BatchCounts::default()
    };
    for run in runs {
        match run.state {
            RunState::Queued => counts.queued_runs += 1,
            RunState::Running
            | RunState::AwaitingVerification
            | RunState::Paused
            | RunState::Interrupted => counts.active_runs += 1,
            RunState::Completed | RunState::CompletedWithErrors => counts.completed_runs += 1,
            RunState::Failed | RunState::Cancelled => counts.failed_runs += 1,
        }
    }
    counts
}

struct PreparedRun {
    run_id: String,
    output_dir: PathBuf,
    spec: multicrawler_crawler::CrawlRunSpec,
    secret: Option<String>,
}

impl RunManager {
    /// Validate an optional per-run output root override and return the effective root.
    pub(super) fn resolve_output_root(
        &self,
        saved_root: &str,
        override_raw: Option<&str>,
    ) -> Result<PathBuf, CmdError> {
        let saved = PathBuf::from(saved_root);
        if saved_root.trim().is_empty() {
            return Err(CmdError::storage(
                Some(saved.as_path()),
                "saved output_root is empty",
            ));
        }
        let Some(raw) = override_raw else {
            return Ok(saved);
        };
        if raw.trim().is_empty() {
            return Err(CmdError::validation(
                "output_root",
                "output_root must not be empty",
            ));
        }
        let raw_path = PathBuf::from(raw);
        if !raw_path.is_absolute() {
            return Err(CmdError::validation(
                "output_root",
                "output_root must match the saved output root or a retained picker directory",
            ));
        }
        let canonical_override = fs::canonicalize(&raw_path).map_err(|_| {
            CmdError::validation(
                "output_root",
                "output_root must be an existing directory equal to the saved output root or a retained picker directory",
            )
        })?;
        if !canonical_override.is_dir() {
            return Err(CmdError::validation(
                "output_root",
                "output_root must be a directory",
            ));
        }
        let matches_saved = fs::canonicalize(&saved)
            .ok()
            .filter(|path| path.is_dir())
            .is_some_and(|canonical_saved| canonical_saved == canonical_override);
        if matches_saved {
            return Ok(saved);
        }
        let retained = self
            .inner
            .retained_output_roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if retained.contains(&canonical_override) {
            return Ok(canonical_override);
        }
        Err(CmdError::validation(
            "output_root",
            "output_root must match the saved output root or a retained picker directory",
        ))
    }

    /// Retain a canonical directory chosen through `pick_output_root` for later
    /// `start_run`/`start_batch`/settings validation.
    pub fn retain_output_root(&self, path: &Path) -> Result<PathBuf, CmdError> {
        let canonical = canonical_existing_output_root(path)?;
        let mut retained = self
            .inner
            .retained_output_roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        retained.insert(canonical.clone());
        Ok(canonical)
    }

    /// Start one run from a saved site through the shared batch launch path.
    pub async fn start_run(&self, request: StartRunRequest) -> Result<StartRunResult, CmdError> {
        let _start_guard = self.inner.start_lock.lock().await;

        let site_id = request.site_id.trim();
        if site_id.is_empty() {
            return Err(CmdError::validation("site_id", "site_id is required"));
        }
        validate_per_site_concurrency(request.per_site_concurrency)?;
        validate_global_concurrency(request.global_concurrency)?;

        let settings = self.inner.db.get_app_settings().await?;
        let effective_output_root =
            self.resolve_output_root(&settings.output_root, request.output_root.as_deref())?;
        let mut resolved = self.inner.db.resolve_run_snapshot(site_id).await?;
        if let Some(limit) = request.per_site_concurrency {
            resolved.spec.per_site_concurrency = limit;
            resolved.spec.validate().map_err(validation_from_crawl)?;
            resolved.config = resolved.spec.snapshot().map_err(validation_from_crawl)?;
        }

        let result = self
            .launch_batch(
                vec![resolved],
                effective_output_root,
                request.global_concurrency,
                settings.global_concurrency,
                "site_id",
            )
            .await?;
        let run = result
            .runs
            .into_iter()
            .next()
            .ok_or_else(|| CmdError::new("storage_error", "started batch has no run"))?;
        Ok(StartRunResult {
            batch_id: result.batch_id,
            run,
        })
    }

    /// Start every requested saved site as one concurrent batch.
    pub async fn start_batch(
        &self,
        request: StartBatchRequest,
    ) -> Result<StartBatchResult, CmdError> {
        let _start_guard = self.inner.start_lock.lock().await;

        validate_global_concurrency(request.global_concurrency)?;
        if request.site_ids.is_empty() {
            return Err(CmdError::validation(
                "site_ids",
                "site_ids must contain at least one site",
            ));
        }
        let settings = self.inner.db.get_app_settings().await?;
        let effective_output_root =
            self.resolve_output_root(&settings.output_root, request.output_root.as_deref())?;

        let mut resolved_sites = Vec::with_capacity(request.site_ids.len());
        for raw_site_id in &request.site_ids {
            let site_id = raw_site_id.trim();
            if site_id.is_empty() {
                return Err(CmdError::validation(
                    "site_ids",
                    "site_ids must not contain an empty site_id",
                ));
            }
            resolved_sites.push(self.inner.db.resolve_run_snapshot(site_id).await?);
        }

        // Duplicate registrable domains inside a batch are rejected before any
        // row or directory is created.
        let mut seen_domains = HashSet::new();
        for resolved in &resolved_sites {
            if !seen_domains.insert(resolved.site.registrable_domain.clone()) {
                return Err(CmdError {
                    code: "domain_in_use".to_owned(),
                    message: format!(
                        "Duplicate registrable domain in batch: {}",
                        resolved.site.registrable_domain
                    ),
                    field: Some("site_ids".to_owned()),
                });
            }
        }

        self.launch_batch(
            resolved_sites,
            effective_output_root,
            request.global_concurrency,
            settings.global_concurrency,
            "site_ids",
        )
        .await
    }

    async fn launch_batch(
        &self,
        resolved_sites: Vec<ResolvedRunSnapshot>,
        effective_output_root: PathBuf,
        global_concurrency: Option<u32>,
        previous_global_concurrency: u32,
        domain_error_field: &str,
    ) -> Result<StartBatchResult, CmdError> {
        // A saved domain with any non-terminal app-DB row blocks launch unless
        // its still-live handle reports a terminal snapshot that has not yet
        // been mirrored. A monitor commits the terminal app-DB snapshot before
        // removing its active entry, so when no active handle remains we must
        // re-read the stored row: it only blocks if the persisted state is
        // still non-terminal (for example a paused/interrupted run with no
        // live supervisor). Re-query if a listed row vanished between the
        // scan and re-read so a terminal transition racing the scan cannot
        // produce a false `domain_in_use`.
        for resolved in &resolved_sites {
            loop {
                let blocking_run_ids = self
                    .inner
                    .db
                    .non_terminal_run_ids_for_domain(&resolved.site.registrable_domain)
                    .await?;
                let mut requery = false;
                for blocking_id in blocking_run_ids {
                    match self.active_handle(&blocking_id) {
                        Some(handle) => {
                            let snapshot = handle.snapshot().await.map_err(CmdError::from)?;
                            if !snapshot.state.is_terminal() {
                                return Err(domain_in_use_error(
                                    &resolved.site.registrable_domain,
                                    domain_error_field,
                                ));
                            }
                        }
                        None => match self.inner.db.get_run(&blocking_id).await? {
                            Some(stored) if stored.state.is_terminal() => {}
                            Some(_) => {
                                return Err(domain_in_use_error(
                                    &resolved.site.registrable_domain,
                                    domain_error_field,
                                ));
                            }
                            None => requery = true,
                        },
                    }
                }
                if !requery {
                    break;
                }
            }
        }

        // Decrypt any stored imported Cookie header before creating rows or
        // directories so a corrupt blob cannot leave partial launches.
        let mut secrets = Vec::with_capacity(resolved_sites.len());
        for resolved in &resolved_sites {
            secrets.push(
                self.inner
                    .secrets
                    .read_cookie_header(&resolved.site.site_id)?,
            );
        }

        let effective_global = global_concurrency.unwrap_or(previous_global_concurrency);
        let batch_id = Uuid::now_v7().to_string();
        let created_at = now_timestamp();
        let mut prepared: Vec<PreparedRun> = Vec::with_capacity(resolved_sites.len());
        let mut records: Vec<NewRunRecord> = Vec::with_capacity(resolved_sites.len());

        let result = (|| -> Result<(), CmdError> {
            for (mut resolved, secret) in resolved_sites.into_iter().zip(secrets) {
                let run_id = Uuid::now_v7().to_string();
                resolved.spec.run_id = Some(run_id.clone());
                resolved.spec.site_id = Some(resolved.site.site_id.clone());
                resolved.spec.batch_id = Some(batch_id.clone());
                resolved.spec.validate().map_err(validation_from_crawl)?;
                let config = resolved.spec.snapshot().map_err(validation_from_crawl)?;
                let output_dir =
                    dirs::allocate_run_dir(&effective_output_root, &resolved.site.slug, &run_id)?;
                let output_dir_string = output_dir.to_string_lossy().into_owned();
                records.push(NewRunRecord {
                    run_id: run_id.clone(),
                    batch_id: batch_id.clone(),
                    site_id: resolved.site.site_id.clone(),
                    site_name: resolved.site.name.clone(),
                    root_url: config.root_url.clone(),
                    registrable_domain: config.registrable_domain.clone(),
                    output_dir: output_dir_string,
                    config,
                    created_at: created_at.clone(),
                    batch_global_concurrency: effective_global,
                    update_global_concurrency: None,
                });
                prepared.push(PreparedRun {
                    run_id,
                    output_dir,
                    spec: resolved.spec,
                    secret,
                });
            }
            Ok(())
        })();
        if let Err(error) = result {
            cleanup_dirs(prepared.iter().map(|run| run.output_dir.as_path()));
            return Err(error);
        }

        let record = NewBatchRecord {
            batch_id: batch_id.clone(),
            created_at,
            global_concurrency: effective_global,
            update_global_concurrency: global_concurrency,
            runs: records,
        };
        if let Err(error) = self.inner.db.insert_batch(record).await {
            cleanup_dirs(prepared.iter().map(|run| run.output_dir.as_path()));
            return Err(error);
        }

        // Capture the initial queued summaries before any crawler supervisor
        // starts emitting live transitions.
        let mut initial_runs = Vec::with_capacity(prepared.len());
        for run in &prepared {
            match self.inner.db.get_run(&run.run_id).await {
                Ok(Some(stored)) => initial_runs.push(RunSummary::from(stored)),
                Ok(None) => {
                    if let Err(error) = self
                        .inner
                        .db
                        .rollback_started_batch(
                            &batch_id,
                            global_concurrency.map(|_| previous_global_concurrency),
                        )
                        .await
                    {
                        eprintln!("failed to roll back batch {batch_id}: {error}");
                    }
                    cleanup_dirs(prepared.iter().map(|run| run.output_dir.as_path()));
                    return Err(CmdError::new("storage_error", "run row was not persisted"));
                }
                Err(error) => {
                    if let Err(rollback_error) = self
                        .inner
                        .db
                        .rollback_started_batch(
                            &batch_id,
                            global_concurrency.map(|_| previous_global_concurrency),
                        )
                        .await
                    {
                        eprintln!("failed to roll back batch {batch_id}: {rollback_error}");
                    }
                    cleanup_dirs(prepared.iter().map(|run| run.output_dir.as_path()));
                    return Err(error);
                }
            }
        }

        if let Some(limit) = global_concurrency {
            self.inner.gate.set_limit(limit as usize);
        }

        let mut started: Vec<(String, multicrawler_crawler::CrawlHandle)> =
            Vec::with_capacity(prepared.len());
        let mut start_error: Option<CmdError> = None;
        for run in &prepared {
            let secrets = RunSecrets {
                imported_cookie_header: run.secret.clone(),
            };
            match CrawlRun::start(
                &run.output_dir,
                run.spec.clone(),
                secrets,
                self.inner.gate.clone(),
                self.inner.event_tx.clone(),
            )
            .await
            {
                Ok(handle) => started.push((run.run_id.clone(), handle)),
                Err(error) => {
                    start_error = Some(CmdError::from(error));
                    break;
                }
            }
        }

        if let Some(error) = start_error {
            for (_, handle) in started {
                let _ = handle.cancel().await;
            }
            if global_concurrency.is_some() {
                self.inner
                    .gate
                    .set_limit(previous_global_concurrency as usize);
            }
            if let Err(rollback_error) = self
                .inner
                .db
                .rollback_started_batch(
                    &batch_id,
                    global_concurrency.map(|_| previous_global_concurrency),
                )
                .await
            {
                eprintln!(
                    "failed to roll back batch {batch_id} after launch failure: {rollback_error}"
                );
            }
            cleanup_dirs(prepared.iter().map(|run| run.output_dir.as_path()));
            return Err(error);
        }

        for (run_id, handle) in started {
            let generation = self.next_generation();
            {
                let mut active = self
                    .inner
                    .active
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                active.insert(
                    run_id.clone(),
                    super::ActiveRun {
                        handle: handle.clone(),
                        generation,
                    },
                );
            }
            super::spawn_run_monitor(
                self.inner.db.clone(),
                self.inner.active.clone(),
                self.inner.batch_progress_tx.clone(),
                run_id,
                handle,
                generation,
            );
        }

        Ok(StartBatchResult {
            batch_id,
            runs: initial_runs,
        })
    }

    /// Return a reload-safe batch overview from the app database plus live
    /// crawler snapshots for any active member runs.
    pub async fn get_batch(&self, batch_id: &str) -> Result<BatchSummary, CmdError> {
        let batch_id = batch_id.trim();
        let stored = self.inner.db.get_batch(batch_id).await?.ok_or_else(|| {
            CmdError::not_found(Some("batch_id"), format!("Batch not found: {batch_id}"))
        })?;
        let mut runs = Vec::with_capacity(stored.runs.len());
        for stored_run in stored.runs {
            let mut summary = RunSummary::from(stored_run);
            self.overlay_run_snapshot(&mut summary).await?;
            runs.push(summary);
        }
        let counts = counts_from_summaries(&runs);
        Ok(BatchSummary {
            batch_id: stored.batch_id,
            created_at: stored.created_at,
            global_concurrency: stored.global_concurrency,
            total_runs: counts.total_runs,
            active_runs: counts.active_runs,
            queued_runs: counts.queued_runs,
            completed_runs: counts.completed_runs,
            failed_runs: counts.failed_runs,
            runs,
        })
    }
}

fn domain_in_use_error(domain: &str, field: &str) -> CmdError {
    CmdError {
        code: "domain_in_use".to_owned(),
        message: format!("A non-terminal run already exists for {domain}"),
        field: Some(field.to_owned()),
    }
}

fn validate_per_site_concurrency(limit: Option<u32>) -> Result<(), CmdError> {
    if let Some(limit) = limit
        && !(super::MIN_PER_SITE_CONCURRENCY..=super::MAX_PER_SITE_CONCURRENCY).contains(&limit)
    {
        return Err(CmdError::validation(
            "per_site_concurrency",
            format!(
                "per_site_concurrency must be between {} and {}",
                super::MIN_PER_SITE_CONCURRENCY,
                super::MAX_PER_SITE_CONCURRENCY
            ),
        ));
    }
    Ok(())
}

pub(super) fn canonical_existing_output_root(path: &Path) -> Result<PathBuf, CmdError> {
    if !path.is_absolute() {
        return Err(CmdError::validation(
            "output_root",
            "output_root must be an absolute directory",
        ));
    }
    let canonical = fs::canonicalize(path).map_err(|_| {
        CmdError::validation("output_root", "output_root must be an existing directory")
    })?;
    if !canonical.is_dir() {
        return Err(CmdError::validation(
            "output_root",
            "output_root must be a directory",
        ));
    }
    Ok(canonical)
}

pub(super) fn validate_global_concurrency(limit: Option<u32>) -> Result<(), CmdError> {
    if let Some(limit) = limit
        && !(MIN_GLOBAL_CONCURRENCY..=MAX_GLOBAL_CONCURRENCY).contains(&limit)
    {
        return Err(CmdError::validation(
            "global_concurrency",
            format!(
                "global_concurrency must be between {MIN_GLOBAL_CONCURRENCY} and {MAX_GLOBAL_CONCURRENCY}"
            ),
        ));
    }
    Ok(())
}

pub(super) fn cleanup_dirs<'a>(dirs: impl Iterator<Item = &'a Path>) {
    for dir in dirs {
        let mut last_error = None;
        for attempt in 0..10 {
            match fs::remove_dir_all(dir) {
                Ok(()) => {
                    last_error = None;
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    last_error = None;
                    break;
                }
                Err(error) => {
                    last_error = Some(error);
                    let _ = attempt;
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
            }
        }
        if let Some(error) = last_error {
            eprintln!(
                "failed to remove aborted run directory {}: {error}",
                dir.display()
            );
        }
    }
}
