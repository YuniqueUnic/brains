//! Pin a proven store move before changing names. A pending journal owns only
//! the two rename hops and manifest entries. Ordinary pull owns content merges.
mod placement;

use super::{
    BaseEntry, Manifest, Store, hash, invalid, io, pull, require_manifest, write_manifest,
};
use crate::{
    ClientResult,
    endpoint::FileEndpoint,
    materialize::{Collision, LocalTree},
};
use brains_api_types::RevisionDto;
use brains_domain::{HexId, VaultPath, path::prefix_has};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::{Path, PathBuf},
};
use unicase::UniCase;

const JOURNAL: &str = ".brain/pull-case-moves.json";
pub(super) const LOCK: &str = ".brain/pull-case.lock";

#[derive(Deserialize, Serialize)]
struct Row {
    source: String,
    target: String,
    base: BaseEntry,
    source_trash: HexId,
    /// The destination revision corresponding to the working bytes, or the
    /// historical source base if the source advanced before it moved.
    target_base: BaseEntry,
    previous_target: Option<BaseEntry>,
}

#[derive(Deserialize, Serialize)]
struct Journal {
    nonce: HexId,
    rows: Vec<Row>,
    /// Names the user had already applied before our first rename.
    #[serde(default)]
    initially_placed: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    original_names: BTreeMap<String, String>,
    /// Written after the original reaches the temporary name and before
    /// publishing the destination. Abandon only reverses hops we performed.
    #[serde(default)]
    transferred: BTreeSet<String>,
}

impl Journal {
    fn save(&self, root: &Path) -> ClientResult<()> {
        crate::filesystem::write_json_atomic(&root.join(JOURNAL), self)
            .map_err(crate::ClientError::transport)
    }

    fn load(root: &Path, manifest: &Manifest) -> ClientResult<Self> {
        let journal: Self =
            serde_json::from_slice(&crate::import::read_regular(root, &root.join(JOURNAL))?)
                .map_err(|e| invalid(&format!("invalid case-only pull journal: {e}")))?;
        let mut paths = BTreeSet::new();
        for row in &journal.rows {
            for name in [&row.source, &row.target] {
                VaultPath::new(name)?;
                if !prefix_has(&manifest.prefix, name) || !paths.insert(name) {
                    return Err(invalid("invalid case-only pull journal paths"));
                }
            }
            if UniCase::new(&row.source) != UniCase::new(&row.target)
                || !(manifest.files.get(&row.source) == Some(&row.base)
                    && manifest.files.get(&row.target) == row.previous_target.as_ref()
                    || manifest.files.get(&row.source) == Some(&tombstone(&row.source_trash))
                        && manifest.files.get(&row.target) == Some(&row.target_base))
            {
                return Err(invalid(
                    "case-only pull journal does not match the checkout manifest",
                ));
            }
        }
        Ok(journal)
    }

    fn update_manifest(&self, manifest: &mut Manifest, reverse: bool) {
        for row in &self.rows {
            if reverse {
                manifest.files.insert(row.source.clone(), row.base.clone());
                if let Some(previous) = &row.previous_target {
                    manifest.files.insert(row.target.clone(), previous.clone());
                } else {
                    manifest.files.remove(&row.target);
                }
            } else {
                manifest
                    .files
                    .insert(row.source.clone(), tombstone(&row.source_trash));
                manifest
                    .files
                    .insert(row.target.clone(), row.target_base.clone());
            }
        }
    }
}

pub(super) fn pending(root: &Path) -> ClientResult<bool> {
    root.join(JOURNAL).try_exists().map_err(io)
}

pub(super) fn checkout_lock(root: &Path) -> ClientResult<File> {
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(LOCK))
        .map_err(io)?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .map_err(|_| invalid("another pull or push is using this checkout"))?;
    Ok(lock)
}

pub(super) fn pending_message(root: &Path) -> ClientResult<String> {
    let journal = Journal::load(root, &require_manifest(root)?)?;
    let mut message = format!(
        "Case-only pull is incomplete. Run `bsx pull {}` to finish or `bsx pull --abandon-case-move {}` to restore the original spelling.",
        root.display(),
        root.display()
    );
    for step in placement::steps(&journal)? {
        if let Some(path) = super::moves::exact_disk_path(root, &step.temporary)? {
            message.push_str(&format!(" Tracked temporary path: {}.", path.display()));
        }
    }
    Ok(message)
}

fn revision(endpoint: &dyn FileEndpoint, path: &str, id: &str) -> ClientResult<RevisionDto> {
    let record = endpoint.revision_meta(path, id)?;
    if record.path != path || record.revision != id || record.generation < 1 {
        return Err(invalid("case-only pull revision identity mismatch"));
    }
    Ok(record)
}

fn prove(
    endpoint: &dyn FileEndpoint,
    source: &str,
    base: &BaseEntry,
    trash_id: &HexId,
    target: &brains_api_types::Entry,
) -> ClientResult<BaseEntry> {
    let reject = || Collision::Unproven.error(source, &target.path);
    let trash = revision(endpoint, source, trash_id.as_str())?;
    if trash.action != "trash" || trash.operation_id.is_none() {
        return Err(reject());
    }
    let parent = |child: &RevisionDto| -> ClientResult<RevisionDto> {
        let id = child.parent.as_deref().ok_or_else(reject)?;
        let older = revision(endpoint, &child.path, id)?;
        if older.generation != child.generation - 1 {
            return Err(reject());
        }
        Ok(older)
    };
    let mut copy = revision(endpoint, &target.path, &target.revision)?;
    while copy.generation > 1 {
        copy = parent(&copy)?;
    }
    let origin = copy.copied_from.as_ref().ok_or_else(reject)?;
    if copy.action != "copy"
        || copy.operation_id != trash.operation_id
        || origin.path != source
        || trash.parent.as_ref() != Some(&origin.revision)
    {
        return Err(reject());
    }
    let mut original = parent(&trash)?;
    let copied = copy.content.as_ref().ok_or_else(reject)?;
    if original
        .content
        .as_ref()
        .is_none_or(|c| c.sha256 != copied.sha256)
    {
        return Err(reject());
    }
    while original.revision != base.revision {
        original = parent(&original)?;
    }
    if original
        .content
        .as_ref()
        .is_none_or(|c| c.sha256 != base.sha256)
    {
        return Err(reject());
    }
    Ok(if copied.sha256 == base.sha256 {
        BaseEntry {
            revision: copy.revision,
            origin_path: None,
            ..base.clone()
        }
    } else {
        BaseEntry {
            origin_path: Some(source.to_owned()),
            ..base.clone()
        }
    })
}

pub(super) struct PullContext<'a> {
    pub endpoint: &'a dyn FileEndpoint,
    pub root: &'a Path,
    pub store: &'a Store,
    pub dry_run: bool,
}

fn plan(ctx: &PullContext<'_>, manifest: &Manifest) -> ClientResult<Option<Journal>> {
    let mut old = BTreeMap::new();
    for (name, base) in &manifest.files {
        if base.state == "live" && ctx.store.get(name).is_some_and(|e| e.state == "trashed") {
            old.entry(UniCase::new(name.as_str()))
                .or_insert_with(Vec::new)
                .push((name, base));
        }
    }
    if old.is_empty() {
        return Ok(None);
    }
    crate::materialize::Materialization::prepare(
        ctx.store
            .values()
            .filter(|e| e.state == "live")
            .map(|e| e.path.as_str()),
        None,
        [],
    )?;
    let mut rows = Vec::new();
    for entry in ctx.store.values().filter(|e| e.state == "live") {
        let Some(candidates) = old.get(&UniCase::new(entry.path.as_str())) else {
            continue;
        };
        let &[(source, base)] = candidates.as_slice() else {
            return Err(Collision::Unproven.error(candidates[0].0, &entry.path));
        };
        let previous_target = manifest.files.get(&entry.path).cloned();
        if previous_target.as_ref().is_some_and(|b| b.state == "live") {
            return Err(Collision::Unproven.error(source, &entry.path));
        }
        let source_trash = HexId::from_hex(&ctx.store[source].revision)?;
        let target_base = prove(ctx.endpoint, source, base, &source_trash, entry)?;
        rows.push(Row {
            source: source.clone(),
            target: entry.path.clone(),
            base: base.clone(),
            source_trash,
            target_base,
            previous_target,
        });
    }
    Ok((!rows.is_empty()).then(|| Journal {
        nonce: HexId::generate(),
        rows,
        initially_placed: BTreeSet::new(),
        original_names: BTreeMap::new(),
        transferred: BTreeSet::new(),
    }))
}

pub(super) fn reconcile(
    ctx: PullContext<'_>,
    manifest: &mut Manifest,
    resumed_disk: Option<LocalTree>,
    renamed: &mut BTreeSet<String>,
) -> ClientResult<LocalTree> {
    let planned = plan(&ctx, manifest)?;
    // Proof can require remote history reads. Inventory the current workspace
    // after those reads, immediately before checking and journaling the move.
    let disk = match resumed_disk {
        Some(projected) => projected,
        None => LocalTree::read(ctx.root)?,
    };
    let Some(mut journal) = planned else {
        return Ok(disk);
    };
    let steps = placement::steps(&journal)?;
    let projected = placement::project(ctx.root, &disk, &steps, Some(&journal.rows))?;
    for row in &journal.rows {
        let file = projected.files.get(&row.target).ok_or_else(|| {
            local_condition(
                ctx.root,
                &ctx.root.join(&row.source),
                "tracked file is missing",
            )
        })?;
        if hash(&crate::import::read_regular(ctx.root, file)?) != row.base.sha256 {
            return Err(local_condition(
                ctx.root,
                file,
                "tracked file has local edits",
            ));
        }
    }
    let mut projected_manifest = manifest.clone();
    journal.update_manifest(&mut projected_manifest, false);
    pull::materialization(ctx.root, &projected, &projected_manifest, ctx.store)?;
    placement::preflight(ctx.root, &steps, &mut journal)?;
    renamed.extend(journal.rows.iter().map(|row| row.target.clone()));
    if ctx.dry_run {
        *manifest = projected_manifest;
        return Ok(projected);
    }
    journal.save(ctx.root)?;
    finish(ctx.root, manifest, &mut journal, false)?;
    LocalTree::read(ctx.root)
}

pub(super) fn resume(
    root: &Path,
    manifest: &mut Manifest,
    dry_run: bool,
    renamed: &mut BTreeSet<String>,
) -> ClientResult<Option<LocalTree>> {
    let mut journal = Journal::load(root, manifest)?;
    renamed.extend(journal.rows.iter().map(|row| row.target.clone()));
    if dry_run {
        let disk = placement::project(
            root,
            &LocalTree::read(root)?,
            &placement::steps(&journal)?,
            None,
        )?;
        journal.update_manifest(manifest, false);
        return Ok(Some(disk));
    }
    finish(root, manifest, &mut journal, false)?;
    Ok(None)
}

/// Restore only the spellings changed by this journal. No endpoint is needed.
pub fn abandon(root: &Path) -> ClientResult<bool> {
    require_manifest(root)?;
    let _lock = checkout_lock(root)?;
    if !pending(root)? {
        return Ok(false);
    }
    let mut manifest = require_manifest(root)?;
    let mut journal = Journal::load(root, &manifest)?;
    finish(root, &mut manifest, &mut journal, true)?;
    Ok(true)
}

fn finish(
    root: &Path,
    manifest: &mut Manifest,
    journal: &mut Journal,
    reverse: bool,
) -> ClientResult<()> {
    let steps = placement::steps(journal)?;
    if reverse {
        placement::reverse(root, &steps, journal)?;
    } else {
        for step in &steps {
            step.apply(root, journal, false)?;
        }
    }
    journal.update_manifest(manifest, reverse);
    write_manifest(root, manifest)?;
    std::fs::remove_file(root.join(JOURNAL)).map_err(io)?;
    brains_adapter_fs::fsync_dir(&root.join(".brain"))?;
    Ok(())
}

fn local_condition(root: &Path, path: &Path, reason: &str) -> crate::ClientError {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let native: PathBuf = relative.components().collect();
    invalid(&format!(
        "Proven case-only move cannot be applied at `{}`: {reason}. Push or stash local changes before pulling.",
        native.display()
    ))
}

fn tombstone(id: &HexId) -> BaseEntry {
    BaseEntry {
        revision: id.to_string(),
        sha256: String::new(),
        state: "trashed".into(),
        origin_path: None,
    }
}
