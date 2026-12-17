//! Run directory naming, exclusive allocation, and folder-path validation.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};

use crate::error::CmdError;
use crate::slug::sanitize_slug;

/// Whitelisted subdirectories accepted by `open_run_folder`.
pub const RUN_SUBPATHS: [&str; 5] = ["links", "flags", "saved", "mirror", "logs"];

/// Format the local timestamp component of a run directory name.
#[must_use]
pub fn local_run_timestamp(now: DateTime<Local>) -> String {
    now.format("%Y%m%d-%H%M%S").to_string()
}

/// Build the base run directory component `<slug>_<timestamp>_<runid8>`.
#[must_use]
pub fn run_dir_base_name(slug: &str, timestamp: &str, run_id: &str) -> String {
    let slug = sanitize_slug(slug);
    let short_id: String = run_id.chars().take(8).collect();
    format!("{slug}_{timestamp}_{short_id}")
}

/// Allocate a new run directory under `output_root` using the current local time.
pub fn allocate_run_dir(output_root: &Path, slug: &str, run_id: &str) -> Result<PathBuf, CmdError> {
    let timestamp = local_run_timestamp(Local::now());
    allocate_run_dir_at(output_root, slug, run_id, &timestamp)
}

/// Allocate `<output-root>/<slug>_<timestamp>_<runid8>` exclusively.
///
/// Collisions retry with `_1`, `_2`, ... using the next unused lowercase hex suffix.
pub fn allocate_run_dir_at(
    output_root: &Path,
    slug: &str,
    run_id: &str,
    timestamp: &str,
) -> Result<PathBuf, CmdError> {
    fs::create_dir_all(output_root).map_err(|error| {
        CmdError::storage(
            Some(output_root),
            format!("failed to create output root: {error}"),
        )
    })?;
    let base_name = run_dir_base_name(slug, timestamp, run_id);
    let mut attempt: u64 = 0;
    loop {
        let name = if attempt == 0 {
            base_name.clone()
        } else {
            format!("{base_name}_{attempt:x}")
        };
        let candidate = output_root.join(name);
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                attempt = attempt.checked_add(1).ok_or_else(|| {
                    CmdError::storage(
                        Some(output_root),
                        "exhausted run directory collision suffixes",
                    )
                })?;
            }
            Err(error) => {
                return Err(CmdError::storage(
                    Some(&candidate),
                    format!("failed to create run directory: {error}"),
                ));
            }
        }
    }
}

/// Validate the optional whitelisted run subpath.
pub fn validate_subpath(subpath: Option<&str>) -> Result<(), CmdError> {
    match subpath {
        None => Ok(()),
        Some(value) if RUN_SUBPATHS.contains(&value) => Ok(()),
        Some(_) => Err(CmdError::validation(
            "subpath",
            "subpath must be one of links, flags, saved, mirror, logs",
        )),
    }
}

/// Canonicalize an existing run directory, returning a typed not-found error when missing.
pub fn canonical_run_root(output_dir: &Path) -> Result<PathBuf, CmdError> {
    let canonical = fs::canonicalize(output_dir).map_err(|_| {
        CmdError::not_found(
            Some("run_id"),
            format!("Run directory does not exist: {}", output_dir.display()),
        )
    })?;
    if !canonical.is_dir() {
        return Err(CmdError::not_found(
            Some("run_id"),
            format!("Run directory is not a directory: {}", output_dir.display()),
        ));
    }
    Ok(canonical)
}

/// Resolve the folder target for `open_run_folder` and assert containment in the run root.
pub fn resolve_run_folder_target(
    run_root: &Path,
    subpath: Option<&str>,
) -> Result<PathBuf, CmdError> {
    validate_subpath(subpath)?;
    let Some(subpath) = subpath else {
        return Ok(run_root.to_path_buf());
    };
    let candidate = run_root.join(subpath);
    let canonical = fs::canonicalize(&candidate).map_err(|_| {
        CmdError::not_found(
            Some("subpath"),
            format!("Run folder does not exist: {}", candidate.display()),
        )
    })?;
    if !canonical.is_dir() {
        return Err(CmdError::not_found(
            Some("subpath"),
            format!("Run folder is not a directory: {}", candidate.display()),
        ));
    }
    if !canonical.starts_with(run_root) {
        return Err(CmdError::validation(
            "subpath",
            "subpath must stay inside the run directory",
        ));
    }
    Ok(canonical)
}
