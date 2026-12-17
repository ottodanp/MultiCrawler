//! Symlink/reparse-point rejection and run-root containment assertions for
//! artifact publishing and file listings.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::error::CrawlError;

/// Canonicalize a directory after confirming it exists as a real directory and
/// is not a symlink or Windows reparse point.
pub(crate) fn canonical_real_directory(path: &Path) -> Result<PathBuf, CrawlError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| storage_error(path, error))?;
    if is_link_like(&metadata) {
        return Err(CrawlError::Storage {
            path: Some(path.to_path_buf()),
            message: "symlink or reparse point is not allowed".to_owned(),
        });
    }
    if !metadata.is_dir() {
        return Err(CrawlError::Storage {
            path: Some(path.to_path_buf()),
            message: "path is not a directory".to_owned(),
        });
    }
    fs::canonicalize(path).map_err(|error| storage_error(path, error))
}

/// Walk an existing directory relative to `run_dir`, rejecting any symlink or
/// reparse point component and asserting containment under the canonical root.
///
/// Returns `Ok(None)` when a component does not exist.
pub(crate) fn resolve_existing_directory(
    run_dir: &Path,
    relative: &str,
) -> Result<Option<PathBuf>, CrawlError> {
    validate_relative_string(relative)?;
    let root = canonical_real_directory(run_dir)?;
    let mut current = root.clone();
    for component in relative.split('/') {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if is_link_like(&metadata) {
                    return Err(CrawlError::Storage {
                        path: Some(current),
                        message: "symlink or reparse point is not allowed".to_owned(),
                    });
                }
                if !metadata.is_dir() {
                    return Err(CrawlError::InvalidConfig {
                        field: "directory".to_owned(),
                        message: "requested path is not a directory".to_owned(),
                    });
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(storage_error(&current, error)),
        }
    }
    let canonical = fs::canonicalize(&current).map_err(|error| storage_error(&current, error))?;
    if !canonical.starts_with(&root) {
        return Err(CrawlError::Storage {
            path: Some(current),
            message: "directory escapes the run root".to_owned(),
        });
    }
    Ok(Some(canonical))
}

/// Validate a run-relative file path, create missing parent directories while
/// rejecting links/reparse points, check the final destination, and assert the
/// resolved parent stays under the canonical run root.
pub(crate) fn prepare_destination(run_dir: &Path, relative: &str) -> Result<PathBuf, CrawlError> {
    validate_relative_string(relative)?;
    let root = canonical_real_directory(run_dir)?;
    let parts: Vec<&str> = relative.split('/').collect();
    let mut current = root.clone();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        let is_last = index + 1 == parts.len();
        if is_last {
            match fs::symlink_metadata(&current) {
                Ok(metadata) => {
                    if is_link_like(&metadata) {
                        return Err(CrawlError::Storage {
                            path: Some(current),
                            message: "destination is a symlink or reparse point".to_owned(),
                        });
                    }
                    if metadata.is_dir() {
                        return Err(CrawlError::Storage {
                            path: Some(current),
                            message: "destination is a directory".to_owned(),
                        });
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(storage_error(&current, error)),
            }
        } else {
            match fs::symlink_metadata(&current) {
                Ok(metadata) => {
                    if is_link_like(&metadata) {
                        return Err(CrawlError::Storage {
                            path: Some(current),
                            message: "symlink or reparse point is not allowed".to_owned(),
                        });
                    }
                    if !metadata.is_dir() {
                        return Err(CrawlError::Storage {
                            path: Some(current),
                            message: "parent path is not a directory".to_owned(),
                        });
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    fs::create_dir(&current).map_err(|error| storage_error(&current, error))?;
                }
                Err(error) => return Err(storage_error(&current, error)),
            }
        }
    }
    let parent = current
        .parent()
        .ok_or_else(|| CrawlError::Storage {
            path: Some(current.clone()),
            message: "artifact destination has no parent".to_owned(),
        })?
        .to_path_buf();
    let canonical_parent =
        fs::canonicalize(&parent).map_err(|error| storage_error(&parent, error))?;
    if !canonical_parent.starts_with(&root) {
        return Err(CrawlError::Storage {
            path: Some(parent),
            message: "artifact destination escapes the run root".to_owned(),
        });
    }
    Ok(current)
}

/// Remove a file identified by a safe run-relative path, rejecting traversal,
/// symlink, and reparse-point paths. Missing files are treated as already gone.
pub(crate) fn remove_relative_file(run_dir: &Path, relative: &str) -> Result<(), CrawlError> {
    validate_relative_string(relative)?;
    let root = canonical_real_directory(run_dir)?;
    let parts: Vec<&str> = relative.split('/').collect();
    let mut current = root.clone();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        let is_last = index + 1 == parts.len();
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if is_link_like(&metadata) {
                    return Err(CrawlError::Storage {
                        path: Some(current),
                        message: "refusing to remove a symlink or reparse point path".to_owned(),
                    });
                }
                if is_last {
                    if metadata.is_dir() {
                        return Err(CrawlError::Storage {
                            path: Some(current),
                            message: "refusing to remove a directory as an artifact file"
                                .to_owned(),
                        });
                    }
                    if let Some(parent) = current.parent() {
                        let canonical_parent = fs::canonicalize(parent)
                            .map_err(|error| storage_error(parent, error))?;
                        if !canonical_parent.starts_with(&root) {
                            return Err(CrawlError::Storage {
                                path: Some(current),
                                message: "artifact removal escapes the run root".to_owned(),
                            });
                        }
                    }
                    match fs::remove_file(&current) {
                        Ok(()) => return Ok(()),
                        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
                        Err(error) => return Err(storage_error(&current, error)),
                    }
                }
                if !metadata.is_dir() {
                    return Err(CrawlError::Storage {
                        path: Some(current),
                        message: "parent path is not a directory".to_owned(),
                    });
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(storage_error(&current, error)),
        }
    }
    Ok(())
}

/// Whether an existing run-relative file exists and has no link/reparse
/// components. Missing files return `Ok(false)`.
pub(crate) fn existing_safe_file(run_dir: &Path, relative: &str) -> Result<bool, CrawlError> {
    if !crate::paths::is_safe_relative_path(relative) {
        return Err(CrawlError::Storage {
            path: Some(PathBuf::from(relative)),
            message: "unsafe artifact path in database".to_owned(),
        });
    }
    let root = canonical_real_directory(run_dir)?;
    let parts: Vec<&str> = relative.split('/').collect();
    let mut current = root.clone();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if is_link_like(&metadata) {
                    return Err(CrawlError::Storage {
                        path: Some(current),
                        message: "artifact path traverses a symlink or reparse point".to_owned(),
                    });
                }
                let is_last = index + 1 == parts.len();
                if is_last {
                    return Ok(metadata.is_file());
                }
                if !metadata.is_dir() {
                    return Ok(false);
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(storage_error(&current, error)),
        }
    }
    let canonical = fs::canonicalize(&current).map_err(|error| storage_error(&current, error))?;
    Ok(canonical.starts_with(&root) && canonical.is_file())
}

fn validate_relative_string(relative: &str) -> Result<(), CrawlError> {
    if !crate::paths::is_safe_relative_path(relative) {
        return Err(CrawlError::Storage {
            path: Some(PathBuf::from(relative)),
            message: "unsafe relative path".to_owned(),
        });
    }
    Ok(())
}

fn is_link_like(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    has_reparse_point(metadata)
}

#[cfg(windows)]
fn has_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn has_reparse_point(_metadata: &fs::Metadata) -> bool {
    false
}

fn storage_error(path: &Path, error: impl std::fmt::Display) -> CrawlError {
    CrawlError::Storage {
        path: Some(path.to_path_buf()),
        message: error.to_string(),
    }
}
