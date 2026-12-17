//! App settings persistence, output-root validation, and native folder selection.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::AppSettings;
use crate::error::CmdError;

use super::RunManager;
use super::batch::{canonical_existing_output_root, validate_global_concurrency};

/// Result of `pick_output_root`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputRootChoice {
    pub path: Option<String>,
}

/// Native folder picker seam so tests can supply deterministic selections.
pub trait OutputRootPicker: Send + Sync {
    fn pick_folder(&self) -> Result<Option<PathBuf>, CmdError>;
}

/// Production folder picker backed by the Rust-side dialog plugin.
pub struct NativeOutputRootPicker {
    app: tauri::AppHandle,
}

impl NativeOutputRootPicker {
    #[must_use]
    pub fn new(app: tauri::AppHandle) -> Self {
        Self { app }
    }
}

impl OutputRootPicker for NativeOutputRootPicker {
    fn pick_folder(&self) -> Result<Option<PathBuf>, CmdError> {
        use tauri_plugin_dialog::DialogExt;

        let Some(file_path) = self.app.dialog().file().blocking_pick_folder() else {
            return Ok(None);
        };
        file_path.into_path().map(Some).map_err(|error| {
            CmdError::new(
                "dialog_failed",
                format!("failed to resolve the selected output folder: {error}"),
            )
        })
    }
}

impl RunManager {
    /// Validate and persist app settings, updating the shared request gate
    /// immediately for new acquisitions.
    pub async fn save_app_settings(&self, settings: AppSettings) -> Result<AppSettings, CmdError> {
        let _settings_guard = self.inner.start_lock.lock().await;
        validate_global_concurrency(Some(settings.global_concurrency))?;

        let trimmed = settings.output_root.trim();
        if trimmed.is_empty() {
            return Err(CmdError::validation(
                "output_root",
                "output_root is required",
            ));
        }
        let candidate_path = PathBuf::from(trimmed);
        let canonical_root = canonical_existing_output_root(&candidate_path)?;

        let current = self.inner.db.get_app_settings().await?;
        let matches_saved = saved_root_matches_canonical(&current.output_root, &canonical_root);
        let is_retained = {
            let retained = self
                .inner
                .retained_output_roots
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            retained.contains(&canonical_root)
        };
        if !matches_saved && !is_retained {
            return Err(CmdError::validation(
                "output_root",
                "output_root must match the saved output root or a directory returned by pick_output_root",
            ));
        }

        let saved = AppSettings {
            output_root: canonical_root.to_string_lossy().into_owned(),
            global_concurrency: settings.global_concurrency,
        };
        self.inner.db.set_app_settings(saved.clone()).await?;
        self.inner.gate.set_limit(saved.global_concurrency as usize);
        Ok(saved)
    }

    /// Pick an output root through the injected native dialog seam, retain
    /// the canonical directory in backend state, and return the choice.
    pub fn pick_output_root(
        &self,
        picker: &dyn OutputRootPicker,
    ) -> Result<OutputRootChoice, CmdError> {
        let Some(selected) = picker.pick_folder()? else {
            return Ok(OutputRootChoice { path: None });
        };
        let canonical = self.retain_output_root(&selected)?;
        Ok(OutputRootChoice {
            path: Some(canonical.to_string_lossy().into_owned()),
        })
    }
}

fn saved_root_matches_canonical(saved_raw: &str, candidate: &Path) -> bool {
    let saved_path = PathBuf::from(saved_raw.trim());
    saved_path.is_absolute()
        && fs::canonicalize(&saved_path)
            .ok()
            .filter(|path| path.is_dir())
            .is_some_and(|path| path == candidate)
}
