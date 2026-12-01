//! A completed move is a visible, reachable copy paired with its source trash.
pub(crate) mod rebuild;
use crate::Vault;
use brains_domain::{
    AccessLevel, CopyProvenance, DomainError, DomainResult, Head, HeadState, HexId, Principal,
    Revision, VaultPath,
};
use brains_ports::provenance::{
    ChainStart, CoveredChain, CoveredHead, PathRange, Receipt, ReceiptPage, TransferKey,
};
use brains_ports::{BlobStore, HeadStore, IndexStore, RevisionStore};
use serde::{Deserialize, Serialize};

#[derive(Default, Debug, Deserialize, Serialize)]
pub struct FileProvenance {
    pub head_revision: String,
    pub root_revision: Option<String>,
    #[serde(default)]
    pub reindex_required: bool,
    pub copied_from: Option<CopyProvenance>,
    pub moved_from: Option<String>,
    pub moved_to: Option<String>,
}

#[derive(Default)]
struct Destination {
    path: Option<String>,
    reindex_required: bool,
}

fn readable_ranges(principal: &Principal) -> Vec<PathRange> {
    let mut ranges = Vec::new();
    for scope in &principal.scopes {
        let Some(prefix) = brains_domain::path::normalize_prefix(scope.prefix.as_deref()) else {
            return vec![PathRange {
                lower: String::new(),
                upper: None,
            }];
        };
        // Control characters are forbidden in logical paths. The first range
        // includes only the exact name, and the second includes its descendants.
        ranges.push(PathRange {
            lower: prefix.to_owned(),
            upper: Some(format!("{prefix}\u{1}")),
        });
        ranges.push(PathRange {
            lower: format!("{prefix}/"),
            upper: Some(format!("{prefix}0")),
        });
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
        let previous = self.index.covered_chain(&revision.path).await?;
        let id = revision.revision.as_str();
        if previous.as_ref().is_some_and(|c| c.covers(id)) {
            return Ok(());
        }
        if revision.parent.is_none()
            && self
                .current_head(&VaultPath::new(&revision.path)?)
                .await?
                .is_none_or(|stored| stored.head.revision != revision.revision)
        {
            return Err(DomainError::IndexUnavailable(
                "root changed during indexing".into(),
            ));
        }
        let (chain, root, start, expected) = match &revision.parent {
            None => (
                id,
                id,
                Some(ChainStart {
                    head: id,
                    generation: revision.generation,
                    previous: previous.as_ref(),
                }),
                id,
            ),
            Some(parent) => {
                let coverage = previous.as_ref().filter(|c| {
                    c.covers(parent.as_str()) && c.generation + 1 == revision.generation
                });
                let Some((coverage, root)) = coverage.and_then(|c| Some((c, c.root.as_deref()?)))
                else {
                    return Err(DomainError::IndexUnavailable(
                        "move provenance is incomplete; reindex may be required".into(),
                    ));
                };
                (coverage.chain.as_str(), root, None, parent.as_str())
            }
        };
        self.index
            .index_receipts(&ReceiptPage {
                path: &revision.path,
                chain,
                snapshot: id,
                anchor: expected,
                start,
                receipts: Receipt::from_revision(revision)
                    .map(|r| (revision.generation, r))
                    .into_iter()
                    .collect(),
                publish: Some(CoveredHead {
                    generation: revision.generation,
                    root,
                }),
            })
            .await?;
        if revision.parent.is_none() {
            let path = VaultPath::new(&revision.path)?;
            if self.current_head(&path).await?.is_none() {
                self.clear_absent_index(&path).await?;
                return Err(DomainError::IndexUnavailable(
                    "path was purged during indexing".into(),
                ));
            }
        }
        if self
            .index
            .covered_chain(&revision.path)
            .await?
            .is_some_and(|c| {
                c.covers(id)
                    || (c.chain == chain && c.root.is_some() && c.generation > revision.generation)
            })
        {
            Ok(())
        } else {
            Err(DomainError::IndexUnavailable(
                "move provenance is incomplete; reindex may be required".into(),
            ))
        }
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
            .covered_chain(path.as_str())
            .await?
            .filter(|c| c.covers(head.revision.as_str()))
        else {
            result.reindex_required = true;
            return Ok(result);
        };
        let root_id = coverage
            .root
            .as_deref()
            .expect("covered history has a root");
        let root = self.load_revision(&HexId::from_hex(root_id)?).await?;
        if root.path != path.as_str() || root.parent.is_some() {
            return Err(DomainError::IndexUnavailable(
                "unexpected indexed history root; run reindex".into(),
            ));
        }
        result.root_revision = Some(root_id.to_owned());
        let ranges = readable_ranges(principal);
        if let Some(origin) = root.copied_from
            && principal.allows(AccessLevel::Read, &origin.path)
        {
            if let Some(source) = self.current_head(&VaultPath::new(&origin.path)?).await? {
                let source_coverage = self.index.covered_chain(&origin.path).await?;
                if let Some(source_coverage) =
                    source_coverage.filter(|c| c.covers(source.head.revision.as_str()))
                {
                    let key = TransferKey {
                        source: &origin.path,
                        revision: origin.revision.as_str(),
                        operation: root.operation_id.as_str(),
                    };
                    let target = self
                        .move_destination(principal, &key, &source.head, &source_coverage, &ranges)
                        .await?;
                    result.reindex_required |= target.reindex_required;
                    if target.path.as_deref() == Some(path.as_str()) {
                        result.moved_from = Some(origin.path.clone());
                    }
                } else {
                    result.reindex_required = true;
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
                let target = self
                    .move_destination(principal, &key, &head, &coverage, &ranges)
                    .await?;
                result.reindex_required |= target.reindex_required;
                result.moved_to = target.path;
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
    ) -> DomainResult<Destination> {
        let candidates = self
            .index
            .matched_copies(key, &coverage.chain, source.generation, ranges)
            .await?;
        // Reused operation IDs can produce several copy roots. A truncated set
        // cannot establish a unique target. Read at most two authoritative HEADs.
        if candidates.len() > 2 {
            return Ok(Destination::default());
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
                .covered_chain(&candidate.path)
                .await?
                .filter(|c| c.covers(current.head.revision.as_str()))
            else {
                return Ok(Destination {
                    path: None,
                    reindex_required: true,
                });
            };
            if target.root.as_deref() == Some(&candidate.revision) {
                if destination.is_some() {
                    return Ok(Destination::default());
                }
                destination = Some(candidate.path);
            }
        }
        Ok(Destination {
            path: destination,
            reindex_required: false,
        })
    }
}
