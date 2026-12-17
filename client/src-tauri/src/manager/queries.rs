//! Stage 2 run-detail queries, subdomain exclusion, and cancellation.

use std::path::Path;

use multicrawler_crawler::{
    FileListing, LinkClassification, LinkPage, LinkQuery, MatchPage, MatchQuery, RunReader,
    SubdomainList, SubdomainRecord,
};

use crate::db::StoredRun;
use crate::error::CmdError;

use super::RunManager;

impl RunManager {
    fn reader_for(stored: &StoredRun) -> Result<RunReader, CmdError> {
        RunReader::open(Path::new(&stored.output_dir))
            .map_err(|error| CmdError::from(error).with_field("run_id"))
    }

    /// Return active and excluded subdomain records for a saved run.
    pub async fn list_run_subdomains(&self, run_id: &str) -> Result<SubdomainList, CmdError> {
        let stored = self.stored_run_or_not_found(run_id).await?;
        if let Some(handle) = self.active_handle(stored.run_id.trim()) {
            return handle
                .subdomains()
                .await
                .map_err(|error| CmdError::from(error).with_field("run_id"));
        }
        Self::reader_for(&stored)?
            .subdomains()
            .map_err(|error| CmdError::from(error).with_field("run_id"))
    }

    /// Query classified link rows for a saved run with cursor pagination and search.
    pub async fn list_run_links(
        &self,
        run_id: &str,
        classification: &str,
        search: Option<&str>,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<LinkPage, CmdError> {
        let classification = match classification.trim() {
            "internal" => LinkClassification::Internal,
            "external" => LinkClassification::External,
            "excluded" => LinkClassification::Excluded,
            _ => {
                return Err(CmdError::validation(
                    "classification",
                    "classification must be internal, external, or excluded",
                ));
            }
        };
        let stored = self.stored_run_or_not_found(run_id).await?;
        let query = LinkQuery {
            classification,
            search: search.map(str::to_owned),
            cursor: cursor.map(str::to_owned),
            limit: limit.map_or(LinkQuery::DEFAULT_LIMIT, |value| value as usize),
        };
        if let Some(handle) = self.active_handle(stored.run_id.trim()) {
            return handle
                .links(query)
                .await
                .map_err(|error| CmdError::from(error).with_field("run_id"));
        }
        Self::reader_for(&stored)?
            .links(query)
            .map_err(|error| CmdError::from(error).with_field("run_id"))
    }

    /// Query flag matches for a saved run with filters, cursor pagination, and scan coverage.
    pub async fn list_run_matches(
        &self,
        run_id: &str,
        pattern_set: Option<&str>,
        search: Option<&str>,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<MatchPage, CmdError> {
        let stored = self.stored_run_or_not_found(run_id).await?;
        let query = MatchQuery {
            pattern_set: pattern_set.map(str::to_owned),
            search: search.map(str::to_owned),
            cursor: cursor.map(str::to_owned),
            limit: limit.map_or(MatchQuery::DEFAULT_LIMIT, |value| value as usize),
        };
        if let Some(handle) = self.active_handle(stored.run_id.trim()) {
            return handle
                .matches(query)
                .await
                .map_err(|error| CmdError::from(error).with_field("run_id"));
        }
        Self::reader_for(&stored)?
            .matches(query)
            .map_err(|error| CmdError::from(error).with_field("run_id"))
    }

    /// List committed files under `saved/` or `mirror/` for a saved run.
    pub async fn list_run_files(
        &self,
        run_id: &str,
        directory: Option<&str>,
    ) -> Result<FileListing, CmdError> {
        let stored = self.stored_run_or_not_found(run_id).await?;
        if let Some(handle) = self.active_handle(stored.run_id.trim()) {
            return handle
                .files(directory)
                .await
                .map_err(|error| CmdError::from(error).with_field("run_id"));
        }
        Self::reader_for(&stored)?
            .files(directory)
            .map_err(|error| CmdError::from(error).with_field("run_id"))
    }

    /// Exclude one exact non-root host from an active run.
    pub async fn exclude_subdomain(
        &self,
        run_id: &str,
        host: &str,
    ) -> Result<SubdomainRecord, CmdError> {
        let _lifecycle_guard = self.inner.start_lock.lock().await;
        let stored = self.stored_run_or_not_found(run_id).await?;
        let run_id = stored.run_id.trim();
        let Some(handle) = self.active_handle(run_id) else {
            return Err(CmdError {
                code: "invalid_state_transition".to_owned(),
                message: format!(
                    "cannot exclude a subdomain: run has no active handle (stored state {})",
                    stored.state.as_str()
                ),
                field: Some("run_id".to_owned()),
            });
        };
        let record = handle
            .exclude_subdomain(host)
            .await
            .map_err(CmdError::from)?;
        // The crawler supervisor has already acknowledged closing any visible
        // verification browser; clear the app-DB pending record for this host
        // synchronously so the follow-up command sees a closed verification
        // flow without waiting for event-pump delivery. Lifecycle locking
        // prevents a concurrent verification snapshot sync from restoring it.
        self.inner
            .db
            .clear_pending_verification_for_host(run_id, host)
            .await?;
        self.notify_batch_progress(run_id);
        Ok(record)
    }
}
