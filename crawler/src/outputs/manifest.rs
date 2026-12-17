//! Run manifest and count types written to `run.json`.

use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::config::RunConfigSnapshot;
use crate::events::{PauseReason, RunState};

/// Manifest schema version written to `run.json`.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// One exported output file recorded with size and hash in the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputFile {
    /// Path relative to the run directory using forward slashes.
    pub path: String,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Lowercase hex SHA-256 of the file bytes.
    pub sha256: String,
}

/// One committed artifact file listed in the manifest, including excluded hosts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    /// Path relative to the run directory.
    pub path: String,
    /// Artifact kind (`raw`, `mirror`, or `asset`).
    pub kind: String,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Lowercase hex SHA-256 of the file bytes.
    pub sha256: String,
    /// Whether the file belongs to an excluded host.
    pub excluded: bool,
    /// Host associated with the artifact, if recorded.
    #[serde(default)]
    pub host: Option<String>,
}

/// Counts and coverage summary recorded in `run.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RunCounts {
    /// URLs waiting to be claimed.
    pub queued: u64,
    /// URLs currently in flight.
    pub in_flight: u64,
    /// URLs completed.
    pub done: u64,
    /// URLs failed.
    pub failed: u64,
    /// URLs skipped.
    pub skipped: u64,
    /// URLs parked because their host was excluded.
    pub excluded: u64,
    /// Active subdomain count.
    pub active_hosts: u64,
    /// Internal link rows.
    pub links_internal: u64,
    /// External link rows.
    pub links_external: u64,
    /// Excluded link rows.
    pub links_excluded: u64,
    /// Flag match rows.
    pub matches: u64,
    /// Pages scanned for flags.
    pub pages_scanned: u64,
    /// Pages scanned on a prefix because they exceeded the scan cap.
    pub pages_partial: u64,
    /// Non-text pages skipped by the flag scanner.
    pub non_text_skipped: u64,
    /// Pages whose flag scan failed.
    pub scan_failed: u64,
    /// Pages with truncated match sets.
    pub matches_truncated: u64,
    /// Pages skipped for raw saving because no HTTP response existed.
    pub raw_skipped: u64,
    /// URLs skipped by robots rules.
    pub robots_skipped: u64,
    /// URLs skipped because a challenge blocked them.
    pub blocked_challenges: u64,
    /// Committed raw saved files.
    pub saved_files: u64,
    /// Committed mirrored files.
    pub mirrored_files: u64,
}

/// Contract run manifest written last by the exporter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunManifest {
    /// Manifest schema version.
    pub schema_version: u32,
    /// Run identifier.
    pub run_id: String,
    /// Optional site identifier.
    pub site_id: Option<String>,
    /// Optional batch identifier.
    pub batch_id: Option<String>,
    /// Creation timestamp.
    pub created_at: Timestamp,
    /// Start timestamp.
    pub started_at: Option<Timestamp>,
    /// Finish timestamp.
    pub finished_at: Option<Timestamp>,
    /// Terminal or current run state.
    pub state: RunState,
    /// Pause reason when paused.
    pub pause_reason: Option<PauseReason>,
    /// Error summary when present.
    pub error_summary: Option<String>,
    /// Export generation incrementing on each export.
    pub export_generation: u64,
    /// Frozen configuration snapshot, including scope and PSL metadata.
    pub config_snapshot: RunConfigSnapshot,
    /// Detected Chromium-family browser version label, when available.
    #[serde(default)]
    pub browser_version: Option<String>,
    /// Run counts and coverage counters.
    pub counts: RunCounts,
    /// Exported output files with sizes and hashes.
    pub outputs: Vec<OutputFile>,
    /// Committed raw/mirror/asset files, labeled excluded when applicable.
    #[serde(default)]
    pub files: Vec<ManifestFile>,
}
