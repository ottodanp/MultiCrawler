//! Two-stage pending-artifact publishing shared by raw saving, mirroring, and
//! mirrored assets (KTD2/KTD10).

use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::Write as _;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::CrawlError;
use crate::store::queries::PendingArtifactOutcome;
use crate::store::{ClaimedUrl, PendingArtifact, Store};

use super::{safe_fs, stage_error};

/// Test-only async hook invoked after the pending artifact row is inserted and
/// before the temp file is renamed to its final path.
#[doc(hidden)]
pub type AfterPendingArtifactHook =
    Arc<dyn Fn(String, String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

static AFTER_PENDING_ARTIFACT_HOOK: OnceLock<Mutex<Option<AfterPendingArtifactHook>>> =
    OnceLock::new();

/// Install or clear the hidden artifact-publish race test hook.
#[doc(hidden)]
pub fn set_test_after_pending_artifact_hook(hook: Option<AfterPendingArtifactHook>) {
    let lock = AFTER_PENDING_ARTIFACT_HOOK.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = lock.lock() {
        *guard = hook;
    }
}

/// RAII guard that clears the pending-artifact hook on drop, including panics.
#[doc(hidden)]
#[derive(Debug)]
pub struct AfterPendingArtifactHookGuard;

impl Drop for AfterPendingArtifactHookGuard {
    fn drop(&mut self) {
        set_test_after_pending_artifact_hook(None);
    }
}

/// Install the pending-artifact hook and return a guard that resets it on drop.
#[doc(hidden)]
pub fn install_test_after_pending_artifact_hook(
    hook: AfterPendingArtifactHook,
) -> AfterPendingArtifactHookGuard {
    set_test_after_pending_artifact_hook(Some(hook));
    AfterPendingArtifactHookGuard
}

fn test_after_pending_artifact_hook() -> Option<AfterPendingArtifactHook> {
    AFTER_PENDING_ARTIFACT_HOOK
        .get()
        .and_then(|lock| lock.lock().ok())
        .and_then(|guard| guard.clone())
}

/// A published artifact whose pending row must be marked committed by the
/// fenced completion transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedArtifact {
    /// Artifact identifier recorded in `artifacts`.
    pub artifact_id: String,
    /// Final path relative to the run directory.
    pub relative_path: String,
    /// Temporary path relative to the run directory, if any remains.
    pub temp_path: Option<String>,
}

/// Outcome of staging one artifact before the fenced completion commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageOutcome {
    /// Temp file synced, pending row inserted, and atomic rename completed.
    Staged(StagedArtifact),
    /// Lease token no longer matches; temp file was removed.
    StaleLease,
    /// Host was excluded; temp file was removed.
    ExcludedHost,
}

/// Write `bytes` to a synced `.tmp-<uuid>` file next to the final path and
/// return `(temp_relative, sha256_hex, size_bytes)`.
pub(crate) fn write_temp_bytes(
    run_dir: &Path,
    final_relative: &str,
    bytes: &[u8],
) -> Result<(String, String, u64), CrawlError> {
    let final_absolute = safe_fs::prepare_destination(run_dir, final_relative)?;
    let parent = final_absolute.parent().ok_or_else(|| CrawlError::Storage {
        path: Some(final_absolute.clone()),
        message: "artifact final path has no parent".to_owned(),
    })?;
    let temp_name = format!(".tmp-{}", Uuid::now_v7());
    let temp_absolute = parent.join(&temp_name);
    let temp_relative = match final_relative.rsplit_once('/') {
        Some((directory, _)) => format!("{directory}/{temp_name}"),
        None => temp_name,
    };
    let mut hasher = Sha256::new();
    let result = (|| -> Result<(), CrawlError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_absolute)
            .map_err(|error| stage_error(&temp_absolute, error))?;
        for chunk in bytes.chunks(64 * 1024) {
            hasher.update(chunk);
            file.write_all(chunk)
                .map_err(|error| stage_error(&temp_absolute, error))?;
        }
        file.sync_all()
            .map_err(|error| stage_error(&temp_absolute, error))?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temp_absolute);
        return Err(error);
    }
    let digest = hasher.finalize();
    let sha256 = hex_encode(&digest);
    Ok((temp_relative, sha256, bytes.len() as u64))
}

/// Publish bytes through the two-stage pending-artifact protocol.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stage_artifact(
    store: &Store,
    claim: &ClaimedUrl,
    artifact_id: &str,
    kind: &str,
    final_relative: &str,
    bytes: &[u8],
    content_type: Option<&str>,
    host: &str,
) -> Result<StageOutcome, CrawlError> {
    let run_dir = store.run_dir();
    let (temp_relative, sha256, size_bytes) = write_temp_bytes(run_dir, final_relative, bytes)?;
    let hook_context = run_dir.display().to_string();
    if let Err(error) = crate::test_hooks::point("artifact_write", &hook_context)
        .and_then(|()| crate::test_hooks::point("artifact_temp_written", &hook_context))
    {
        let _ = safe_fs::remove_relative_file(run_dir, &temp_relative);
        return Err(error);
    }
    let created_at = crate::clock::now_timestamp();
    let pending = PendingArtifact {
        artifact_id: artifact_id.to_owned(),
        url_key: claim.url_key.clone(),
        lease_token: claim.lease_token.clone(),
        host: host.to_owned(),
        kind: kind.to_owned(),
        relative_path: final_relative.to_owned(),
        temp_path: Some(temp_relative.clone()),
        sha256,
        size_bytes,
        content_type: content_type.map(str::to_owned),
        created_at,
    };
    let outcome = match store.begin_pending_artifact(pending).await {
        Ok(outcome) => outcome,
        Err(error) => {
            let _ = safe_fs::remove_relative_file(run_dir, &temp_relative);
            return Err(error);
        }
    };
    match outcome {
        PendingArtifactOutcome::Inserted => {
            if let Err(error) = crate::test_hooks::point("artifact_pending_inserted", &hook_context)
            {
                let _ = safe_fs::remove_relative_file(run_dir, &temp_relative);
                let _ = store.mark_artifact_removed(artifact_id).await;
                return Err(error);
            }
            if let Some(hook) = test_after_pending_artifact_hook() {
                hook(final_relative.to_owned(), host.to_owned()).await;
            }
            let temp_absolute = run_dir.join(&temp_relative);
            let final_absolute = run_dir.join(final_relative);
            match fs::rename(&temp_absolute, &final_absolute) {
                Ok(()) => Ok(StageOutcome::Staged(StagedArtifact {
                    artifact_id: artifact_id.to_owned(),
                    relative_path: final_relative.to_owned(),
                    temp_path: Some(temp_relative),
                })),
                Err(error) => {
                    let _ = fs::remove_file(&temp_absolute);
                    let excluded = store.is_host_excluded(host).unwrap_or(false)
                        || store.is_host_excluded(&claim.host).unwrap_or(false);
                    if excluded {
                        let _ = safe_fs::remove_relative_file(run_dir, final_relative);
                        let _ = safe_fs::remove_relative_file(run_dir, &temp_relative);
                        let _ = store.mark_artifact_removed(artifact_id).await;
                        return Ok(StageOutcome::ExcludedHost);
                    }
                    if matches!(
                        store.claim_is_owned(&claim.url_key, &claim.lease_token),
                        Ok(false)
                    ) {
                        let _ = safe_fs::remove_relative_file(run_dir, final_relative);
                        let _ = safe_fs::remove_relative_file(run_dir, &temp_relative);
                        let _ = store.mark_artifact_removed(artifact_id).await;
                        return Ok(StageOutcome::StaleLease);
                    }
                    let _ = store.mark_artifact_removed(artifact_id).await;
                    Err(stage_error(&final_absolute, error))
                }
            }
        }
        PendingArtifactOutcome::StaleLease => {
            let _ = safe_fs::remove_relative_file(run_dir, &temp_relative);
            Ok(StageOutcome::StaleLease)
        }
        PendingArtifactOutcome::ExcludedHost => {
            let _ = safe_fs::remove_relative_file(run_dir, &temp_relative);
            Ok(StageOutcome::ExcludedHost)
        }
    }
}

/// Remove files and mark artifact rows removed after a failed fenced commit.
pub(crate) async fn cleanup_staged_artifact(store: &Store, staged: &StagedArtifact) -> Vec<String> {
    let run_dir = store.run_dir();
    let mut errors = Vec::new();
    if let Some(temp_path) = &staged.temp_path
        && let Err(error) = safe_fs::remove_relative_file(run_dir, temp_path)
    {
        errors.push(format!("{temp_path}: {error}"));
    }
    if let Err(error) = safe_fs::remove_relative_file(run_dir, &staged.relative_path) {
        errors.push(format!("{}: {error}", staged.relative_path));
    }
    if let Err(error) = store.mark_artifact_removed(&staged.artifact_id).await {
        errors.push(format!("{}: {error}", staged.artifact_id));
    }
    errors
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
