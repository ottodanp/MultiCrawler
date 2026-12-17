//! Run directory validation and layout creation.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::CrawlError;

/// Validate that the client-created run directory exists and is a directory.
pub fn validate_run_dir(run_dir: &Path) -> Result<(), CrawlError> {
    match fs::metadata(run_dir) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(CrawlError::NotFound {
            message: format!("run path is not a directory: {}", run_dir.display()),
        }),
        Err(_) => Err(CrawlError::NotFound {
            message: format!("run directory does not exist: {}", run_dir.display()),
        }),
    }
}

/// Create the crawler-owned subdirectories inside an existing run directory.
pub fn create_run_layout(run_dir: &Path) -> Result<(), CrawlError> {
    validate_run_dir(run_dir)?;
    for relative in ["links", "flags", "logs"] {
        let directory = run_dir.join(relative);
        fs::create_dir_all(&directory).map_err(|error| CrawlError::Storage {
            path: Some(directory),
            message: error.to_string(),
        })?;
    }
    Ok(())
}

/// Path to the per-run SQLite database.
#[must_use]
pub fn database_path(run_dir: &Path) -> PathBuf {
    run_dir.join("run.db")
}

/// Path to the run manifest.
#[must_use]
pub fn manifest_path(run_dir: &Path) -> PathBuf {
    run_dir.join("run.json")
}
