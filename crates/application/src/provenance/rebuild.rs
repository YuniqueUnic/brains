//! The cursor keeps ancestry work bounded even for a single very old path.
use brains_domain::{DomainError, DomainResult, Head, HexId, VaultPath};
use brains_ports::provenance::{CoveredHead, Receipt, ReceiptPage};
use brains_ports::{BlobStore, HeadStore, IndexStore, RevisionStore};
use serde::{Deserialize, Serialize};

use crate::Vault;

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct HistoryCursor {
    pub path: String,
    head: HexId,
    next: HexId,
    generation: i64,
    /// Staged facts become visible only after this chain reaches its root.
    chain: String,
}

impl HistoryCursor {
    pub(crate) fn covers(&self, head: &Head) -> bool {
        self.path == head.path && self.head == head.revision
    }
    pub(crate) fn encode(&self) -> String {
        // A logical path cannot contain NUL. Already issued path-only cursors remain valid.
        format!(
            "\0{}",
            serde_json::to_string(self).expect("history cursor serializes")
        )
    }
    pub(crate) fn decode(position: &str) -> DomainResult<Option<Self>> {
        position
            .strip_prefix('\0')
            .map(|json| {
                serde_json::from_str(json)
                    .map_err(|_| DomainError::InvalidArgument("invalid reindex cursor".into()))
            })
            .transpose()
    }
}

impl<
    H: HeadStore + Send + Sync,
    R: RevisionStore + Send + Sync,
    B: BlobStore + Send + Sync,
    I: IndexStore + Send + Sync,
> Vault<H, R, B, I>
{
    pub(crate) async fn rebuild_receipts(
        &self,
        head: &Head,
        previous: Option<HistoryCursor>,
        remaining: &mut usize,
    ) -> DomainResult<Option<HistoryCursor>> {
        let mut cursor = if let Some(cursor) = previous.filter(|c| c.covers(head)) {
            cursor
        } else {
            let known = self
                .index
                .covered_chain(&head.path, head.revision.as_str())
                .await?;
            HistoryCursor {
                path: head.path.clone(),
                head: head.revision.clone(),
                next: head.revision.clone(),
                generation: head.generation,
                chain: known
                    .map(|c| c.chain)
                    .unwrap_or_else(|| HexId::generate().to_string()),
            }
        };
        let mut receipts = Vec::new();
        while *remaining > 0 {
            *remaining -= 1;
            let revision = self.load_revision(&cursor.next).await?;
            if revision.path != head.path || revision.generation != cursor.generation {
                return Err(DomainError::Internal(
                    "inconsistent revision chain during reindex".into(),
                ));
            }
            if let Some(receipt) = Receipt::from_revision(&revision) {
                receipts.push((revision.generation, receipt));
            }
            if let Some(parent) = revision.parent {
                cursor.next = parent;
                cursor.generation -= 1;
                continue;
            }
            if cursor.generation != 1 {
                return Err(DomainError::Internal(
                    "inconsistent revision root during reindex".into(),
                ));
            }
            self.index
                .index_receipts(&ReceiptPage {
                    chain: cursor.chain.clone(),
                    receipts,
                    publish: Some(CoveredHead {
                        path: head.path.clone(),
                        revision: head.revision.to_string(),
                        generation: head.generation,
                        root: revision.revision.to_string(),
                    }),
                })
                .await?;
            // A write that raced with the first coverage publication could not
            // inherit it. Revisit the current HEAD before advancing past this path.
            if self
                .current_head(&VaultPath::new(&head.path)?)
                .await?
                .is_some_and(|h| !cursor.covers(&h.head))
            {
                return Ok(Some(cursor));
            }
            return Ok(None);
        }
        if !receipts.is_empty() {
            self.index
                .index_receipts(&ReceiptPage {
                    chain: cursor.chain.clone(),
                    receipts,
                    publish: None,
                })
                .await?;
        }
        Ok(Some(cursor))
    }
}
