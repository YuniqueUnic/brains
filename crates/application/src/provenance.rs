//! A completed move is a visible, reachable copy paired with its source trash.
pub(crate) mod rebuild;
use crate::Vault;
use brains_domain::{
    AccessLevel, CopyProvenance, DomainError, DomainResult, Head, HeadState, HexId, Principal,
    Revision, VaultPath,
};
use brains_ports::provenance::{
    CoveredChain, CoveredHead, PathRange, Receipt, ReceiptPage, TransferKey,
};
use brains_ports::{BlobStore, HeadStore, IndexStore, RevisionStore};
use serde::{Deserialize, Serialize};

#[derive(Default, Debug, Deserialize, Serialize)]
pub struct FileProvenance {
    pub head_revision: String,
    pub root_revision: Option<String>,
    pub copied_from: Option<CopyProvenance>,
    pub moved_from: Option<String>,
    pub moved_to: Option<String>,
}

fn readable_ranges(principal: &Principal) -> Vec<PathRange> {
    let mut ranges = Vec::new();
    for scope in &principal.scopes {
        let Some(prefix) = brains_domain::path::normalize_prefix(scope.prefix.as_deref()) else {
            return vec![(String::new(), None)];
        };
        // Control characters are forbidden in logical paths. The first range
        // includes only the exact name, and the second includes its descendants.
        ranges.push((prefix.to_owned(), Some(format!("{prefix}\u{1}"))));
        ranges.push((format!("{prefix}/"), Some(format!("{prefix}0"))));
    }
    ranges.sort();
    ranges.dedup();
    ranges
}

impl<
    H: HeadStore + Send + Sync,
    R: RevisionStore + Send + Sync,
    B: BlobStore + Send + Sync,
    I: IndexStore + Send + Sync,
> Vault<H, R, B, I>
{
    pub(crate) async fn index_committed_receipt(&self, revision: &Revision) -> DomainResult<()> {
        let coverage = match &revision.parent {
            None => CoveredChain {
                chain: revision.revision.to_string(),
                root: revision.revision.to_string(),
            },
            Some(parent) => {
                let Some(coverage) = self
                    .index
                    .covered_chain(&revision.path, parent.as_str())
                    .await?
                else {
                    // Imported and pre-index histories acquire coverage at explicit reindex.
                    // Their lexical projections can still be published immediately.
                    return Ok(());
                };
                coverage
            }
        };
        self.index
            .index_receipts(&ReceiptPage {
                chain: coverage.chain,
                receipts: Receipt::from_revision(revision)
                    .map(|r| (revision.generation, r))
                    .into_iter()
                    .collect(),
                publish: Some(CoveredHead {
                    path: revision.path.clone(),
                    revision: revision.revision.to_string(),
                    generation: revision.generation,
                    root: coverage.root,
                }),
            })
            .await
    }

    pub async fn file_provenance(
        &self,
        principal: &Principal,
        path: &VaultPath,
    ) -> DomainResult<FileProvenance> {
        self.require_scope(principal, AccessLevel::Read, path)?;
        let head = self
            .current_head(path)
            .await?
            .ok_or_else(|| DomainError::NotFound {
                path: path.to_string(),
            })?
            .head;
        let mut result = FileProvenance {
            head_revision: head.revision.to_string(),
            ..Default::default()
        };
        let Some(coverage) = self
            .index
            .covered_chain(path.as_str(), head.revision.as_str())
            .await?
        else {
            return Ok(result);
        };
        let root = self
            .load_revision(&HexId::from_hex(&coverage.root)?)
            .await?;
        if root.path != path.as_str() || root.parent.is_some() {
            return Err(DomainError::IndexUnavailable(
                "unexpected indexed history root; run reindex".into(),
            ));
        }
        result.root_revision = Some(coverage.root.clone());
        let ranges = readable_ranges(principal);
        if let Some(origin) = root.copied_from
            && principal.allows(AccessLevel::Read, &origin.path)
        {
            if let Some(source) = self.current_head(&VaultPath::new(&origin.path)?).await?
                && let Some(source_coverage) = self
                    .index
                    .covered_chain(&origin.path, source.head.revision.as_str())
                    .await?
            {
                let key = TransferKey {
                    source: &origin.path,
                    revision: origin.revision.as_str(),
                    operation: root.operation_id.as_str(),
                };
                let target = self
                    .move_destination(principal, &key, &source.head, &source_coverage, &ranges)
                    .await?;
                if target.as_deref() == Some(path.as_str()) {
                    result.moved_from = Some(origin.path.clone());
                }
            }
            result.copied_from = Some(origin);
        }
        if head.state == HeadState::Trashed {
            let trash = self.load_revision(&head.revision).await?;
            if let Some(parent) = trash.parent {
                let key = TransferKey {
                    source: path.as_str(),
                    revision: parent.as_str(),
                    operation: trash.operation_id.as_str(),
                };
                result.moved_to = self
                    .move_destination(principal, &key, &head, &coverage, &ranges)
                    .await?;
            }
        }
        Ok(result)
    }

    async fn move_destination(
        &self,
        principal: &Principal,
        key: &TransferKey<'_>,
        source: &Head,
        coverage: &CoveredChain,
        ranges: &[PathRange],
    ) -> DomainResult<Option<String>> {
        let candidates = self
            .index
            .matched_copies(key, &coverage.chain, source.generation, ranges)
            .await?;
        // Reused operation IDs can produce several copy roots. A truncated set
        // cannot establish a unique target. Read at most two authoritative HEADs.
        if candidates.len() > 2 {
            return Ok(None);
        }
        let mut destination = None;
        for candidate in candidates {
            if !principal.allows(AccessLevel::Read, &candidate.path) {
                continue;
            }
            let Some(current) = self.current_head(&VaultPath::new(&candidate.path)?).await? else {
                continue;
            };
            let Some(target) = self
                .index
                .covered_chain(&candidate.path, current.head.revision.as_str())
                .await?
            else {
                return Ok(None);
            };
            if target.root == candidate.revision {
                if destination.is_some() {
                    return Ok(None);
                }
                destination = Some(candidate.path);
            }
        }
        Ok(destination)
    }
}
