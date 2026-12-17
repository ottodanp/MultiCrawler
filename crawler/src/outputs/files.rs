//! Committed-file listings under whitelisted `saved/` and `mirror/` paths.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::Connection;

use crate::api::{FileEntry, FileKind, FileListing};
use crate::error::CrawlError;
use crate::paths::is_safe_relative_path;
use crate::store::queries;

use super::safe_fs;

/// List committed artifacts under a whitelisted relative directory.
pub fn list_files(
    run_dir: &Path,
    connection: &Connection,
    directory: Option<&str>,
) -> Result<FileListing, CrawlError> {
    let artifacts = queries::load_committed_artifacts(connection)?;
    let Some(directory) = normalize_directory(directory)? else {
        return list_root(run_dir, &artifacts);
    };
    let Some(_resolved) = safe_fs::resolve_existing_directory(run_dir, &directory)? else {
        return Ok(FileListing {
            directory,
            entries: Vec::new(),
            total_files: 0,
            total_bytes: 0,
            missing: true,
        });
    };

    let prefix = format!("{directory}/");
    let mut files: Vec<FileEntry> = Vec::new();
    let mut directories: BTreeMap<String, bool> = BTreeMap::new();
    let mut total_files = 0_u64;
    let mut total_bytes = 0_u64;

    for artifact in &artifacts {
        let Some(rest) = artifact.relative_path.strip_prefix(&prefix) else {
            continue;
        };
        if rest.is_empty() || !is_safe_relative_path(&artifact.relative_path) {
            continue;
        }
        if !safe_fs::existing_safe_file(run_dir, &artifact.relative_path)? {
            continue;
        }
        total_files += 1;
        total_bytes = total_bytes.saturating_add(artifact.size_bytes);
        if let Some((child, _)) = rest.split_once('/') {
            directories
                .entry(child.to_owned())
                .and_modify(|all_excluded| *all_excluded = *all_excluded && artifact.excluded)
                .or_insert(artifact.excluded);
        } else {
            files.push(FileEntry {
                name: rest.to_owned(),
                kind: FileKind::File,
                size_bytes: Some(artifact.size_bytes),
                excluded: artifact.excluded,
            });
        }
    }

    let mut entries: Vec<FileEntry> = directories
        .into_iter()
        .map(|(name, excluded)| FileEntry {
            name,
            kind: FileKind::Directory,
            size_bytes: None,
            excluded,
        })
        .collect();
    entries.sort_by(|left, right| {
        (left.kind != FileKind::Directory)
            .cmp(&(right.kind != FileKind::Directory))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.name.cmp(&right.name))
    });
    files.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.name.cmp(&right.name))
    });
    entries.extend(files);

    Ok(FileListing {
        directory,
        entries,
        total_files,
        total_bytes,
        missing: false,
    })
}

fn list_root(
    run_dir: &Path,
    artifacts: &[crate::store::ArtifactFile],
) -> Result<FileListing, CrawlError> {
    let mut entries = Vec::new();
    for root in ["saved", "mirror"] {
        if safe_fs::resolve_existing_directory(run_dir, root)?.is_none() {
            continue;
        }
        let mut any = false;
        let mut all_excluded = true;
        for artifact in artifacts {
            if artifact.relative_path.starts_with(&format!("{root}/"))
                && safe_fs::existing_safe_file(run_dir, &artifact.relative_path)?
            {
                any = true;
                all_excluded = all_excluded && artifact.excluded;
            }
        }
        if any {
            entries.push(FileEntry {
                name: root.to_owned(),
                kind: FileKind::Directory,
                size_bytes: None,
                excluded: all_excluded,
            });
        }
    }
    let mut total_files = 0_u64;
    let mut total_bytes = 0_u64;
    for artifact in artifacts {
        if (artifact.relative_path.starts_with("saved/")
            || artifact.relative_path.starts_with("mirror/"))
            && safe_fs::existing_safe_file(run_dir, &artifact.relative_path)?
        {
            total_files += 1;
            total_bytes = total_bytes.saturating_add(artifact.size_bytes);
        }
    }
    let missing = entries.is_empty();
    Ok(FileListing {
        directory: String::new(),
        entries,
        total_files,
        total_bytes,
        missing,
    })
}

fn normalize_directory(directory: Option<&str>) -> Result<Option<String>, CrawlError> {
    let Some(raw) = directory else {
        return Ok(None);
    };
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('/') || raw.contains('\\') {
        return Err(invalid_directory(
            "directory must be a relative path under saved or mirror",
        ));
    }
    let normalized = raw.trim_end_matches('/');
    if normalized.is_empty() || !is_safe_relative_path(normalized) {
        return Err(invalid_directory(
            "directory must not contain traversal or unsafe components",
        ));
    }
    let first = normalized.split('/').next().unwrap_or_default();
    if !matches!(first, "saved" | "mirror") {
        return Err(invalid_directory("directory must be under saved or mirror"));
    }
    Ok(Some(normalized.to_owned()))
}

fn invalid_directory(message: &str) -> CrawlError {
    CrawlError::InvalidConfig {
        field: "directory".to_owned(),
        message: message.to_owned(),
    }
}
