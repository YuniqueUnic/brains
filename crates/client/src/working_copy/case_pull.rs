//! Recover a proven case-only move in an existing checkout. The journal pins
//! tracked source identities; every run rechecks local bytes and store evidence.
mod placement;

use super::{BaseEntry, Manifest, PullReport, invalid, io, pull, write_manifest};
use crate::{
    ClientResult,
    endpoint::{FileEndpoint, read_verified},
    materialize::LocalTree,
};
use brains_api_types::{Entry, RevisionDto};
use brains_domain::{HexId, VaultPath, path::prefix_has};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use unicase::UniCase;

const JOURNAL: &str = ".brain/pull-case-moves.json";
pub(super) type Store = BTreeMap<String, Entry>;

#[derive(Deserialize, Serialize)]
struct Row {
    source: String,
    target: String,
    base: BaseEntry,
    source_trash: HexId,
    target_revision: HexId,
}
#[derive(Deserialize, Serialize)]
struct Journal {
    nonce: HexId,
    rows: Vec<Row>,
}

fn collision(a: &str, b: &str) -> crate::ClientError {
    invalid(&format!(
        "portable path collision: {a:?} vs {b:?}. Push or stash local edits, or make a fresh checkout."
    ))
}

pub(super) fn pending(root: &Path) -> ClientResult<bool> {
    root.join(JOURNAL).try_exists().map_err(io)
}

fn plan(manifest: &Manifest, store: &Store) -> ClientResult<Option<Journal>> {
    let mut old = BTreeMap::new();
    for (name, base) in &manifest.files {
        if base.state == "live" && store.get(name).is_some_and(|e| e.state == "trashed") {
            old.insert(UniCase::new(name.as_str()), (name, base));
        }
    }
    let mut rows = Vec::new();
    for entry in store.values().filter(|e| e.state == "live") {
        if let Some(&(source, base)) = old.get(&UniCase::new(entry.path.as_str())) {
            rows.push(Row {
                source: source.clone(),
                target: entry.path.clone(),
                base: base.clone(),
                source_trash: HexId::from_hex(&store[source].revision)?,
                target_revision: HexId::from_hex(&entry.revision)?,
            });
        }
    }
    Ok((!rows.is_empty()).then(|| Journal {
        nonce: HexId::generate(),
        rows,
    }))
}

fn revision(endpoint: &dyn FileEndpoint, path: &str, id: &str) -> ClientResult<RevisionDto> {
    let record = endpoint.revision_meta(path, id)?;
    if record.path != path || record.revision != id || record.generation < 1 {
        return Err(invalid("case-only pull revision identity mismatch"));
    }
    Ok(record)
}

/// A move commits a copy and a source trash under the same operation. Both
/// immutable chains must also agree with the starting working-copy revision.
fn prove(endpoint: &dyn FileEndpoint, row: &Row) -> ClientResult<()> {
    let reject = || collision(&row.source, &row.target);
    let trash = revision(endpoint, &row.source, row.source_trash.as_str())?;
    if trash.action != "trash" || trash.operation_id.is_none() {
        return Err(reject());
    }
    let mut copy = revision(endpoint, &row.target, row.target_revision.as_str())?;
    while copy.generation > 1 {
        let parent = copy.parent.as_deref().ok_or_else(reject)?;
        let previous = revision(endpoint, &row.target, parent)?;
        if previous.generation != copy.generation - 1 {
            return Err(reject());
        }
        copy = previous;
    }
    let origin = copy.copied_from.as_ref().ok_or_else(reject)?;
    if copy.action != "copy"
        || copy.operation_id != trash.operation_id
        || origin.path != row.source
        || trash.parent.as_ref() != Some(&origin.revision)
    {
        return Err(reject());
    }
    let mut original = revision(endpoint, &row.source, &origin.revision)?;
    while original.revision != row.base.revision {
        let parent = original.parent.as_deref().ok_or_else(reject)?;
        let previous = revision(endpoint, &row.source, parent)?;
        if previous.generation != original.generation - 1 {
            return Err(reject());
        }
        original = previous;
    }
    if original.content.is_none_or(|v| v.sha256 != row.base.sha256) {
        return Err(reject());
    }
    Ok(())
}

pub(super) fn reconcile(
    endpoint: &dyn FileEndpoint,
    root: &Path,
    manifest: &mut Manifest,
    store: &Store,
    disk: LocalTree,
    dry_run: bool,
    report: &mut PullReport,
) -> ClientResult<LocalTree> {
    let saved = pending(root)?;
    let journal: Journal = if saved {
        serde_json::from_slice(&crate::import::read_regular(root, &root.join(JOURNAL))?)
            .map_err(|e| invalid(&format!("invalid case-only pull journal: {e}")))?
    } else if let Some(plan) = plan(manifest, store)? {
        plan
    } else {
        return Ok(disk);
    };
    let mut sources = BTreeSet::new();
    let mut targets = BTreeSet::new();
    let mut projected = manifest.clone();
    for row in &journal.rows {
        VaultPath::new(&row.source)?;
        VaultPath::new(&row.target)?;
        if !prefix_has(&manifest.prefix, &row.source)
            || !prefix_has(&manifest.prefix, &row.target)
            || !sources.insert(&row.source)
            || !targets.insert(&row.target)
            || row.source == row.target
            || UniCase::new(&row.source) != UniCase::new(&row.target)
            || !saved && !disk.files.contains_key(&row.source)
        {
            return Err(collision(&row.source, &row.target));
        }
        let tracked = manifest.files.get(&row.source);
        if tracked != Some(&row.base)
            && !tracked.is_some_and(|b| {
                saved && b.state == "trashed" && b.revision == row.source_trash.as_str()
            })
        {
            return Err(collision(&row.source, &row.target));
        }
        prove(endpoint, row)?;
    }
    let steps = placement::steps(&journal)?;
    let projected_disk = placement::project(&disk, &steps, &journal.rows)?;
    for row in &journal.rows {
        let file = projected_disk
            .files
            .get(&row.target)
            .ok_or_else(|| collision(&row.source, &row.target))?;
        let actual = super::hash(&crate::import::read_regular(root, file)?);
        let completed = manifest
            .files
            .get(&row.source)
            .is_some_and(|b| b.state == "trashed")
            && manifest
                .files
                .get(&row.target)
                .is_some_and(|b| b.sha256 == actual);
        if actual != row.base.sha256 && !completed {
            // A crash can occur between writing the pinned target bytes and checkpointing the row.
            let desired = revision(endpoint, &row.target, row.target_revision.as_str())?.content;
            if !saved || desired.is_none_or(|c| c.sha256 != actual) {
                return Err(collision(&row.source, &row.target));
            }
        }
        projected
            .files
            .insert(row.source.clone(), tombstone(&row.source_trash));
        projected.files.insert(
            row.target.clone(),
            BaseEntry {
                state: "live".into(),
                revision: row.target_revision.to_string(),
                sha256: actual,
            },
        );
        if !completed {
            report.updated += 1;
            report.removed += 1;
        }
    }
    // Check all incoming names and all existing disk entries before the first rename.
    pull::materialization(root, &projected_disk, &projected, store)?;
    if dry_run {
        *manifest = projected;
        return Ok(projected_disk);
    }
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".brain/pull-case.lock"))
        .map_err(io)?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .map_err(|_| invalid("another case-only pull is in progress"))?;
    if pending(root)? != saved || super::require_manifest(root)? != *manifest {
        return Err(invalid(
            "checkout changed during case-only pull; rerun pull",
        ));
    }
    if saved {
        let current: Journal =
            serde_json::from_slice(&crate::import::read_regular(root, &root.join(JOURNAL))?)
                .map_err(|e| invalid(&e.to_string()))?;
        if current.nonce != journal.nonce {
            return Err(invalid("case-only pull journal changed; rerun pull"));
        }
    }
    let fresh_disk = placement::project(&LocalTree::read(root)?, &steps, &journal.rows)?;
    pull::materialization(root, &fresh_disk, &projected, store)?;
    let pinned: BTreeMap<_, _> = journal
        .rows
        .iter()
        .map(|row| {
            (
                row.target.as_str(),
                projected.files[&row.target].sha256.as_str(),
            )
        })
        .collect();
    for (&name, &sha) in &pinned {
        let file = fresh_disk
            .files
            .get(name)
            .ok_or_else(|| invalid("tracked file disappeared during pull"))?;
        pull::ensure_unchanged(root, file, sha)?;
    }
    if !saved {
        crate::filesystem::write_json_atomic(&root.join(JOURNAL), &journal)
            .map_err(crate::ClientError::transport)?;
    }
    for step in &steps {
        step.apply(root, &steps, &pinned)?;
    }
    for row in &journal.rows {
        let planned = &projected.files[&row.target];
        let file = root.join(&row.target);
        let (bytes, content) = read_verified(endpoint, &row.target, &planned.revision)?;
        if planned.sha256 != content.sha256 {
            pull::replace_tracked(root, &file, &planned.sha256, &bytes)?;
        } else {
            pull::ensure_unchanged(root, &file, &planned.sha256)?;
        }
        manifest
            .files
            .insert(row.source.clone(), tombstone(&row.source_trash));
        manifest.files.insert(
            row.target.clone(),
            BaseEntry {
                sha256: content.sha256,
                ..planned.clone()
            },
        );
        write_manifest(root, manifest)?;
    }
    std::fs::remove_file(root.join(JOURNAL)).map_err(io)?;
    LocalTree::read(root)
}

fn tombstone(id: &HexId) -> BaseEntry {
    BaseEntry {
        revision: id.to_string(),
        sha256: String::new(),
        state: "trashed".into(),
    }
}
