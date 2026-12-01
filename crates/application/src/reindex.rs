//! Paged index rebuild (design §10.5): one bounded page per call, driven
//! explicitly by the CLI/admin — never a promise of background completion.

use brains_domain::{
    AccessLevel, DomainError, DomainResult, Endpoint, HexId, Principal, VaultPath,
};

use crate::Vault;
use crate::projection;
use crate::provenance::rebuild::HistoryCursor;

#[derive(Debug)]
pub struct ReindexFailure {
    pub path: String,
    pub code: String,
}

pub struct ReindexPageResult {
    pub processed: usize,
    pub failed: Vec<ReindexFailure>,
    pub next_cursor: Option<String>,
}

impl<H, R, B, I> Vault<H, R, B, I>
where
    H: brains_ports::HeadStore + Send + Sync,
    R: brains_ports::RevisionStore + Send + Sync,
    B: brains_ports::BlobStore + Send + Sync,
    I: brains_ports::IndexStore + Send + Sync,
{
    /// Reindex one page of heads after `cursor`. The monotonic upsert makes
    /// this safe to run against live writes and to re-run per page.
    pub async fn reindex_page(
        &self,
        principal: &Principal,
        cursor: Option<&str>,
        limit: usize,
    ) -> DomainResult<ReindexPageResult> {
        self.reindex_page_with_intent(
            principal,
            cursor,
            limit,
            brains_domain::semantic_status::ReindexIntent::Requested,
        )
        .await
    }

    pub async fn reindex_page_with_intent(
        &self,
        principal: &Principal,
        cursor: Option<&str>,
        limit: usize,
        intent: brains_domain::semantic_status::ReindexIntent,
    ) -> DomainResult<ReindexPageResult> {
        // Rebuild touches every path; only a whole-vault admin may drive it.
        if !principal.allows(AccessLevel::Admin, "") {
            return Err(DomainError::Forbidden(
                "reindex requires whole-vault admin scope".into(),
            ));
        }
        let after = match cursor {
            None => None,
            Some(cursor) => {
                let position = self.cursors.verify(Endpoint::Reindex, "reindex", cursor)?;
                Some(position)
            }
        };
        let mut history = after
            .as_deref()
            .map(HistoryCursor::decode)
            .transpose()?
            .flatten();
        let after_path = history.as_ref().map(|c| c.path.clone()).or(after.clone());
        let mut heads = Vec::new();
        if let Some(resume) = &history {
            if let Some(stored) = self.current_head(&VaultPath::new(&resume.path)?).await? {
                heads.push(stored);
            } else {
                // The path was purged between calls. Drain any late stage and resume at its successor.
                self.clear_absent_index(&VaultPath::new(&resume.path)?)
                    .await?;
                history = None;
            }
        }
        if heads.len() < limit {
            heads.extend(
                self.heads
                    .list(None, after_path.as_deref(), limit - heads.len())
                    .await?,
            );
        }
        if after.is_none()
            && let Some(semantic) = &self.semantic
        {
            semantic.retry_failed(limit, intent).await?;
        }
        let mut failed = Vec::new();
        let mut last_path: Option<String> = None;
        let mut remaining = 32;
        let mut processed = 0;
        for stored in &heads {
            last_path = Some(stored.head.path.clone());
            let progress = async {
                let previous = history.take();
                let refresh_projection = !previous.as_ref().is_some_and(|c| c.covers(&stored.head));
                let progress = self
                    .rebuild_receipts(&stored.head, previous, &mut remaining)
                    .await;
                if refresh_projection
                    && self
                        .current_head(&VaultPath::new(&stored.head.path)?)
                        .await?
                        .is_some_and(|current| current.head.revision == stored.head.revision)
                {
                    self.reindex_one(&stored.head.revision).await?;
                }
                progress
            }
            .await;
            match progress {
                Ok(None) => processed += 1,
                Ok(Some(resume)) => {
                    return Ok(ReindexPageResult {
                        processed,
                        failed,
                        next_cursor: Some(self.cursors.issue(
                            Endpoint::Reindex,
                            "reindex",
                            &resume.encode(),
                        )),
                    });
                }
                Err(e) => failed.push(ReindexFailure {
                    path: stored.head.path.clone(),
                    code: e.code().to_owned(),
                }),
            }
        }
        let exhausted = heads.len() < limit;
        let next_cursor = last_path
            .filter(|_| !exhausted)
            .map(|path| self.cursors.issue(Endpoint::Reindex, "reindex", &path));
        Ok(ReindexPageResult {
            processed,
            failed,
            next_cursor,
        })
    }

    async fn reindex_one(&self, revision_id: &HexId) -> DomainResult<()> {
        let revision =
            self.revisions
                .get(revision_id)
                .await?
                .ok_or_else(|| DomainError::NotFound {
                    path: format!("revision {revision_id}"),
                })?;
        let content = match &revision.content {
            Some(content) => Some(self.blobs.get(&content.key).await?),
            None => None,
        };
        let deleted = revision.action == brains_domain::RevisionAction::Trash;
        let proj = projection::build_projection(
            &self.vault,
            &revision,
            content.as_deref(),
            deleted,
            self.limits.max_text_bytes,
        );
        self.index.upsert(&proj).await?;
        if let Some(semantic) = &self.semantic {
            semantic.publish(&proj).await?;
        }
        Ok(())
    }
}
