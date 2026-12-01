//! Each reindex request has a fixed revision-read budget, including for a single long history.
use brains_domain::{DomainError, DomainResult, Head, HexId, VaultPath};
use brains_ports::provenance::{ChainStart, CoveredChain, CoveredHead, Receipt, ReceiptPage};
use brains_ports::{BlobStore, HeadStore, IndexStore, RevisionStore};
use serde::{Deserialize, Serialize};

use crate::Vault;

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
enum Walk {
    /// Re-read the path when its authoritative HEAD changed during reservation.
    Retry,
    /// Unpublished chain. Store receipts as we go and publish at its root.
    Initial,
    /// Prove the covered HEAD is this snapshot's ancestor before extending its chain.
    Verify,
    /// A gap spanned several pages. Replay only its verified revisions to store their receipts.
    Extend,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct HistoryCursor {
    pub path: String,
    head: HexId,
    head_generation: i64,
    next: HexId,
    generation: i64,
    chain: String,
    anchor: String,
    walk: Walk,
}

impl HistoryCursor {
    fn new(
        path: &str,
        head: &HexId,
        generation: i64,
        chain: &str,
        anchor: &str,
        walk: Walk,
    ) -> Self {
        Self {
            path: path.into(),
            head: head.clone(),
            head_generation: generation,
            next: head.clone(),
            generation,
            chain: chain.into(),
            anchor: anchor.into(),
            walk,
        }
    }

    fn retry(head: &Head) -> Self {
        Self::new(
            &head.path,
            &head.revision,
            head.generation,
            "",
            "",
            Walk::Retry,
        )
    }

    pub(crate) fn covers(&self, head: &Head) -> bool {
        self.walk != Walk::Retry && self.path == head.path && self.head == head.revision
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
    pub(crate) async fn clear_absent_index(&self, path: &VaultPath) -> DomainResult<()> {
        let coverage = self.index.covered_chain(path.as_str()).await?;
        if self.current_head(path).await?.is_none() {
            self.index
                .remove_path(path.as_str(), coverage.as_ref())
                .await?;
        }
        Ok(())
    }

    async fn start_receipt_chain(
        &self,
        head: &Head,
        previous: Option<&CoveredChain>,
    ) -> DomainResult<Option<HistoryCursor>> {
        // A page may have listed an older snapshot before a writer published its successor.
        let path = VaultPath::new(&head.path)?;
        let Some(current) = self.current_head(&path).await? else {
            self.clear_absent_index(&path).await?;
            return Ok(None);
        };
        if current.head.revision != head.revision {
            return Ok(Some(HistoryCursor::retry(&current.head)));
        }
        let chain = HexId::generate();
        self.index
            .index_receipts(&ReceiptPage {
                path: &head.path,
                chain: chain.as_str(),
                snapshot: head.revision.as_str(),
                anchor: head.revision.as_str(),
                start: Some(ChainStart {
                    head: head.revision.as_str(),
                    generation: head.generation,
                    previous,
                }),
                receipts: vec![],
                publish: None,
            })
            .await?;
        if self.current_head(&path).await?.is_none() {
            self.clear_absent_index(&path).await?;
            return Ok(None);
        }
        Ok(Some(HistoryCursor::new(
            &head.path,
            &head.revision,
            head.generation,
            chain.as_str(),
            head.revision.as_str(),
            Walk::Initial,
        )))
    }

    pub(crate) async fn rebuild_receipts(
        &self,
        head: &Head,
        previous: Option<HistoryCursor>,
        remaining: &mut usize,
    ) -> DomainResult<Option<HistoryCursor>> {
        let coverage = self.index.covered_chain(&head.path).await?;
        if coverage
            .as_ref()
            .is_some_and(|c| c.covers(head.revision.as_str()))
        {
            return Ok(None);
        }
        let known = coverage.as_ref();
        let mut cursor = if let Some(resume) = previous.filter(|p| {
            known.is_some_and(|c| {
                c.chain == p.chain
                    && c.head == p.anchor
                    && (c.root.is_none() == (p.walk == Walk::Initial))
            })
        }) {
            resume
        } else if let Some(stage) = known.filter(|c| c.root.is_none()) {
            // Finish the first pinned snapshot even if the live HEAD advanced between pages.
            HistoryCursor::new(
                &head.path,
                &HexId::from_hex(&stage.head)?,
                stage.generation,
                &stage.chain,
                &stage.head,
                Walk::Initial,
            )
        } else if let Some(base) = known.filter(|c| c.generation < head.generation) {
            HistoryCursor::new(
                &head.path,
                &head.revision,
                head.generation,
                &base.chain,
                &base.head,
                Walk::Verify,
            )
        } else {
            match self.start_receipt_chain(head, known).await? {
                Some(start) if start.walk == Walk::Initial => start,
                other => return Ok(other),
            }
        };

        let started_at_head = cursor.next == cursor.head;
        let mut receipts = Vec::new();
        let root = loop {
            if cursor.walk != Walk::Initial {
                let base = known.expect("an extension has a watermark");
                if cursor.generation == base.generation {
                    if cursor.next.as_str() != base.head {
                        // A restored archive diverged. Release the old incarnation and its facts.
                        return self.start_receipt_chain(head, known).await;
                    }
                    if cursor.walk == Walk::Verify && !started_at_head {
                        cursor.next = cursor.head.clone();
                        cursor.generation = cursor.head_generation;
                        cursor.walk = Walk::Extend;
                        receipts.clear();
                        continue;
                    }
                    break base.root.clone().expect("a covered base has a root");
                }
            }
            if *remaining == 0 {
                if cursor.walk != Walk::Verify && !receipts.is_empty() {
                    self.index
                        .index_receipts(&ReceiptPage {
                            path: &head.path,
                            chain: &cursor.chain,
                            snapshot: cursor.head.as_str(),
                            anchor: &cursor.anchor,
                            start: None,
                            receipts,
                            publish: None,
                        })
                        .await?;
                }
                return Ok(Some(cursor));
            }
            *remaining -= 1;
            let revision = self.load_revision(&cursor.next).await?;
            if revision.path != cursor.path || revision.generation != cursor.generation {
                return Err(DomainError::Internal(
                    "inconsistent revision chain during reindex".into(),
                ));
            }
            if let Some(receipt) = Receipt::from_revision(&revision) {
                receipts.push((revision.generation, receipt));
            }
            match revision.parent {
                Some(parent) if cursor.generation > 1 => {
                    cursor.next = parent;
                    cursor.generation -= 1;
                }
                None if cursor.generation == 1 && cursor.walk == Walk::Initial => {
                    break revision.revision.to_string();
                }
                _ => {
                    return Err(DomainError::Internal(
                        "inconsistent revision root during reindex".into(),
                    ));
                }
            }
        };
        self.index
            .index_receipts(&ReceiptPage {
                path: &head.path,
                chain: &cursor.chain,
                snapshot: cursor.head.as_str(),
                anchor: &cursor.anchor,
                start: None,
                receipts,
                publish: Some(CoveredHead {
                    generation: cursor.head_generation,
                    root: &root,
                }),
            })
            .await?;

        // A write can commit before coverage publication. Resume from the watermark we
        // just published, even when the writer could not yet inherit the chain.
        let path = VaultPath::new(&head.path)?;
        let Some(current) = self.current_head(&path).await? else {
            self.clear_absent_index(&path).await?;
            return Ok(None);
        };
        if self
            .index
            .covered_chain(&head.path)
            .await?
            .is_some_and(|c| c.covers(current.head.revision.as_str()))
        {
            Ok(None)
        } else {
            Ok(Some(HistoryCursor::new(
                &head.path,
                &current.head.revision,
                current.head.generation,
                &cursor.chain,
                cursor.head.as_str(),
                Walk::Verify,
            )))
        }
    }
}
