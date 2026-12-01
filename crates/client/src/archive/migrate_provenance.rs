//! Account for every v1 immutable object, including interrupted writes and
//! overwritten or purged HEADs. Only portable archive restore publishes a HEAD.
use super::{
    Archive, ArchiveEndpoint, Counts, domain_error, invalid,
    legacy_v1::LegacyVault,
    migrate::{UnreferencedBlob, VaultReport},
    validate_revision, verify_bytes,
};
use crate::{ClientResult, endpoint::FileEndpoint, import::open_regular, local::LocalClient};
use brains_domain::{ContentRef, HexId, Revision, VaultPath};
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

struct Objects<'a> {
    source: &'a LegacyVault,
    target: &'a LocalClient,
    known: BTreeMap<HexId, (String, i64)>,
    blobs: BTreeMap<String, (String, i64)>,
    missing: BTreeSet<String>,
}
impl Objects<'_> {
    fn note_blob(&mut self, content: &ContentRef) -> ClientResult<()> {
        let integrity = (content.sha256.clone(), content.size);
        if self
            .blobs
            .insert(content.key.clone(), integrity.clone())
            .is_some_and(|old| old != integrity)
        {
            return Err(invalid(&format!(
                "conflicting v1 blob size or checksum for {:?}",
                content.key
            )));
        }
        Ok(())
    }

    fn follow(&mut self, mut pending: Vec<Reference>) -> ClientResult<()> {
        while let Some(point) = pending.pop() {
            VaultPath::new(&point.path).map_err(domain_error)?;
            if let Some((path, generation)) = self.known.get(&point.id) {
                if path != &point.path || point.generation.is_some_and(|n| n != *generation) {
                    return Err(invalid(
                        "v1 provenance revision identity or generation mismatch",
                    ));
                }
                continue;
            }
            let Some(revision) = self.source.optional_revision(&point.id)? else {
                self.missing.insert(format!(
                    "vault {}: missing source revision {:?} @ {}",
                    self.source.vault, point.path, point.id
                ));
                continue;
            };
            validate_revision(&revision)?;
            if revision.revision != point.id
                || revision.path != point.path
                || point.generation.is_some_and(|n| n != revision.generation)
            {
                return Err(invalid(&format!(
                    "v1 revision identity or generation mismatch: {:?} @ {}",
                    point.path, point.id
                )));
            }
            if self.target.store_revision(&revision)? != revision
                || self
                    .target
                    .archive_revision(&point.path, point.id.as_str())?
                    != revision
            {
                return Err(invalid("restored detached revision differs from v1"));
            }
            if let Some(content) = &revision.content {
                self.note_blob(content)?;
                if let Some(bytes) = self.source.optional_blob(content)? {
                    verify_bytes(content, &bytes)?;
                    self.target.store_blob(&revision, &bytes)?;
                    verify_bytes(
                        content,
                        &self.target.revision_bytes(&point.path, point.id.as_str())?,
                    )?;
                } else {
                    self.missing.insert(format!(
                        "vault {}: missing source blob for {:?} @ {}",
                        self.source.vault, point.path, point.id
                    ));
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
            self.known
                .insert(point.id, (point.path, revision.generation));
        }
        Ok(())
    }
}

pub(super) fn restore_detached(
    source: &LegacyVault,
    target: &LocalClient,
    archive: &Archive,
    counts: &mut Counts,
    report: &mut VaultReport,
) -> ClientResult<Vec<String>> {
    let mut objects = Objects {
        source,
        target,
        known: Default::default(),
        blobs: Default::default(),
        missing: Default::default(),
    };
    let mut pending = Vec::new();
    for r in archive.files.iter().flat_map(|f| &f.revisions) {
        objects
            .known
            .insert(r.revision.clone(), (r.path.clone(), r.generation));
        if let Some(content) = &r.content {
            objects.note_blob(content)?;
        }
        references(r, &mut pending);
    }
    report.reachable = objects.known.len();
    objects.follow(pending)?;
    report.detached = objects.known.len() - report.reachable;
    for id in &source.inventory.revisions {
        if !objects.known.contains_key(id) {
            let record = source
                .optional_revision(id)?
                .ok_or_else(|| invalid(&format!("v1 revision disappeared: {id}")))?;
            objects.follow(vec![Reference {
                path: record.path,
                id: id.clone(),
                generation: None,
            }])?;
        }
    }
    report.orphan = objects.known.len() - report.reachable - report.detached;
    counts.revisions = objects.known.len();
    let mut claimed = BTreeSet::new();
    let mut copied = 0;
    for key in objects.blobs.keys() {
        if let Some((physical, _)) =
            source
                .inventory
                .physical_blob(&source.root, &source.vault, key)?
        {
            claimed.insert(physical);
            copied += 1;
        }
    }
    for (key, path) in &source.inventory.blobs {
        if claimed.contains(key) {
            continue;
        }
        let file = open_regular(&source.root, path)?
            .ok_or_else(|| invalid(&format!("v1 blob disappeared: {}", path.display())))?;
        let (size, sha256) = target.import_unreferenced_blob(key, file)?;
        report.unreferenced_blobs.push(UnreferencedBlob {
            key: key.clone(),
            size,
            sha256,
        });
        copied += 1;
    }
    counts.blobs = copied;
    report.blobs = copied;
    Ok(objects.missing.into_iter().collect())
}
