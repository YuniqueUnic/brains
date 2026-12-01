//! The v1 portable archive requires a HEAD for each path. Preserve immutable
//! ancestors of copies whose source was purged without recreating that HEAD.
use super::{
    Archive, ArchiveEndpoint, Counts, domain_error, invalid, legacy_v1::LegacyVault,
    validate_revision, verify_bytes,
};
use crate::ClientResult;
use brains_domain::{HexId, Revision, VaultPath};
use std::collections::{BTreeMap, BTreeSet};

struct Reference {
    path: String,
    id: HexId,
    generation: Option<i64>,
}
fn references(revision: &Revision, pending: &mut Vec<Reference>) {
    if let Some(copy) = &revision.copied_from {
        pending.push(Reference {
            path: copy.path.clone(),
            id: copy.revision.clone(),
            generation: None,
        });
    }
    if let Some(restored) = &revision.restores_revision {
        pending.push(Reference {
            path: revision.path.clone(),
            id: restored.clone(),
            generation: None,
        });
    }
}

pub(super) fn restore_detached(
    source: &LegacyVault,
    target: &impl ArchiveEndpoint,
    archive: &Archive,
    counts: &mut Counts,
) -> ClientResult<Vec<String>> {
    let mut known = BTreeMap::new();
    let mut blobs = BTreeSet::new();
    let mut pending = Vec::new();
    let mut missing = BTreeSet::new();
    for revision in archive.files.iter().flat_map(|f| &f.revisions) {
        known.insert(
            revision.revision.clone(),
            (revision.path.clone(), revision.generation),
        );
        if let Some(content) = &revision.content {
            blobs.insert(content.key.clone());
        }
        references(revision, &mut pending);
    }
    while let Some(point) = pending.pop() {
        VaultPath::new(&point.path).map_err(domain_error)?;
        if let Some((path, generation)) = known.get(&point.id) {
            if path != &point.path || point.generation.is_some_and(|n| n != *generation) {
                return Err(invalid(
                    "v1 provenance revision identity or generation mismatch",
                ));
            }
            continue;
        }
        let Some(revision) = source.optional_revision(&point.id)? else {
            missing.insert(format!(
                "vault {}: missing source revision {:?} @ {}",
                archive.vault, point.path, point.id
            ));
            continue;
        };
        validate_revision(&revision)?;
        if revision.revision != point.id
            || revision.path != point.path
            || point.generation.is_some_and(|n| n != revision.generation)
        {
            return Err(invalid(&format!(
                "v1 provenance identity or generation mismatch: {:?} @ {}",
                point.path, point.id
            )));
        }
        if target.store_revision(&revision)? != revision
            || target.archive_revision(&point.path, point.id.as_str())? != revision
        {
            return Err(invalid("restored provenance revision differs from v1"));
        }
        if let Some(content) = &revision.content {
            match source.optional_blob(content)? {
                Some(bytes) => {
                    verify_bytes(content, &bytes)?;
                    target.store_blob(&revision, &bytes)?;
                    verify_bytes(
                        content,
                        &target.revision_bytes(&point.path, point.id.as_str())?,
                    )?;
                    if blobs.insert(content.key.clone()) {
                        counts.blobs += 1;
                    }
                }
                None => {
                    missing.insert(format!(
                        "vault {}: missing source blob for {:?} @ {}",
                        archive.vault, point.path, point.id
                    ));
                }
            }
        }
        if let Some(parent) = &revision.parent {
            pending.push(Reference {
                path: revision.path.clone(),
                id: parent.clone(),
                generation: Some(revision.generation - 1),
            });
        }
        references(&revision, &mut pending);
        known.insert(point.id, (point.path, revision.generation));
        counts.revisions += 1;
    }
    Ok(missing.into_iter().collect())
}
