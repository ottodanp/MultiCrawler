//! Raw HTTP page response saving under `saved/` keyed by artifact ID.

use uuid::Uuid;

use crate::error::CrawlError;
use crate::store::{ClaimedUrl, Store};

use super::publish::{StageOutcome, stage_artifact};

/// Directory holding raw response artifacts.
pub const SAVED_DIRECTORY: &str = "saved";

/// Save raw HTTP response bytes for a successful page under `saved/<artifact_id>`.
///
/// No request/response headers are stored and assets are never saved here.
pub async fn save_raw_page(
    store: &Store,
    claim: &ClaimedUrl,
    bytes: &[u8],
    content_type: Option<&str>,
    host: &str,
) -> Result<StageOutcome, CrawlError> {
    let artifact_id = Uuid::now_v7().to_string();
    let relative_path = format!("{SAVED_DIRECTORY}/{artifact_id}");
    stage_artifact(
        store,
        claim,
        &artifact_id,
        "raw",
        &relative_path,
        bytes,
        content_type,
        host,
    )
    .await
}
