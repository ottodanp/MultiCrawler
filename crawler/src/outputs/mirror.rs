//! URL-path mirroring for selected page representations and in-scope assets.

use url::Url;
use uuid::Uuid;

use crate::error::CrawlError;
use crate::paths::{MirrorPathRole, mirror_path_for_url};
use crate::store::{ClaimedUrl, Store};

use super::publish::{StageOutcome, stage_artifact};

/// Directory holding mirrored representations and assets.
pub const MIRROR_DIRECTORY: &str = "mirror";

/// Stage the selected page representation through the collision ledger.
pub async fn stage_mirrored_page(
    store: &Store,
    claim: &ClaimedUrl,
    page_url: &Url,
    content_type: Option<&str>,
    bytes: &[u8],
    host: &str,
) -> Result<StageOutcome, CrawlError> {
    let base_relative = mirror_path_for_url(page_url, MirrorPathRole::Page, content_type)?;
    let url_text = page_url.to_string();
    let relative_path = store
        .reserve_mirror_path(&claim.url_key, "mirror", &url_text, host, &base_relative)
        .await?;
    let artifact_id = Uuid::now_v7().to_string();
    stage_artifact(
        store,
        claim,
        &artifact_id,
        "mirror",
        &relative_path,
        bytes,
        content_type,
        host,
    )
    .await
}

/// Stage an in-scope mirrored asset through the collision ledger.
pub async fn stage_mirrored_asset(
    store: &Store,
    claim: &ClaimedUrl,
    asset_url: &Url,
    content_type: Option<&str>,
    bytes: &[u8],
    host: &str,
) -> Result<StageOutcome, CrawlError> {
    let base_relative = mirror_path_for_url(asset_url, MirrorPathRole::Asset, content_type)?;
    let url_text = asset_url.to_string();
    let relative_path = store
        .reserve_mirror_path(&claim.url_key, "asset", &url_text, host, &base_relative)
        .await?;
    let artifact_id = Uuid::now_v7().to_string();
    stage_artifact(
        store,
        claim,
        &artifact_id,
        "asset",
        &relative_path,
        bytes,
        content_type,
        host,
    )
    .await
}
