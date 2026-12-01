//! Pull remote revisions into a tracked working copy after validating the complete path set.
use super::{
    BaseEntry, Manifest, PullReport, SideChange, changes, hash, invalid, io, require_manifest,
    scoped_files, write_manifest,
};
use crate::ClientResult;
use crate::endpoint::FileEndpoint;
use crate::materialize::{LocalTree, Materialization};
use std::path::Path;

/// `bsx pull`: fast-forward unmodified files; three-way merge where both
/// sides changed text and it is safe; conflicts are reported, never forced.
pub fn pull(endpoint: &dyn FileEndpoint, root: &Path, dry_run: bool) -> ClientResult<PullReport> {
    require_manifest(root)?;
    let _lock = if dry_run {
        None
    } else {
        // Older checkouts predate the shared lock. Refusals must leave those
        // checkouts untouched too, so validate before installing their lock.
        if !root.join(super::case_pull::LOCK).try_exists().map_err(io)?
            && !super::case_pull::pending(root)?
        {
            pull(endpoint, root, true)?;
        }
        Some(super::case_pull::checkout_lock(root)?)
    };
    let mut manifest = require_manifest(root)?;
    let mut renamed = std::collections::BTreeSet::new();
    let disk = if super::case_pull::pending(root)? {
        super::case_pull::resume(root, &mut manifest, dry_run, &mut renamed)?
    } else {
        None
    };
    let store = scoped_files(endpoint, &manifest)?;
    let disk = super::case_pull::reconcile(
        super::case_pull::PullContext {
            endpoint,
            root,
            store: &store,
            dry_run,
        },
        &mut manifest,
        disk,
        &mut renamed,
    )?;
    let mut result = PullReport {
        updated: renamed.len(),
        removed: renamed.len(),
        ..Default::default()
    };
    let mut tree = materialization(root, &disk, &manifest, &store)?;
    let local = &disk.files;
    let report = changes(root, &manifest, local, &store, false)?;
    for row in &report.rows {
        let Some(base) = manifest.files.get(&row.path).cloned() else {
            // Added on both sides with no common base: a conflict, reported
            // like any other both-sides change.
            if row.local == Some(SideChange::Added) && row.store == Some(SideChange::Added) {
                result.conflicts.push(row.path.clone());
                continue;
            }
            // New in the store, unknown locally: materialize it.
            if let Some(entry) = store.get(&row.path)
                && entry.state == "live"
                && row.local.is_none()
            {
                if !dry_run {
                    let content = tree.create(root, endpoint, entry)?;
                    checkpoint(
                        root,
                        &mut manifest,
                        &row.path,
                        BaseEntry {
                            origin_path: None,
                            revision: entry.revision.clone(),
                            sha256: content.sha256,
                            state: "live".into(),
                        },
                    )?;
                }
                result.updated += 1;
            }
            continue;
        };
        let store_entry = store.get(&row.path);
        match (&row.local, &row.store) {
            // Deleted locally, changed in store → conflict.
            (Some(SideChange::Deleted), Some(_)) => result.conflicts.push(row.path.clone()),
            // Changed locally, deleted in store → conflict.
            (Some(_), Some(SideChange::Deleted)) => result.conflicts.push(row.path.clone()),
            // Only the store moved: fast-forward the file.
            (None, Some(_)) => match store_entry {
                Some(entry) if entry.state == "live" => {
                    if !dry_run {
                        let content = if let Some(disk_path) = local.get(&row.path) {
                            let (bytes, content) = crate::endpoint::read_verified(
                                endpoint,
                                &entry.path,
                                &entry.revision,
                            )?;
                            replace_tracked(root, disk_path, &base.sha256, &bytes)?;
                            content
                        } else {
                            tree.create(root, endpoint, entry)?
                        };
                        checkpoint(
                            root,
                            &mut manifest,
                            &row.path,
                            BaseEntry {
                                origin_path: None,
                                revision: entry.revision.clone(),
                                sha256: content.sha256,
                                state: "live".into(),
                            },
                        )?;
                    }
                    result.updated += usize::from(!renamed.contains(&row.path));
                }
                // Trashed (or purged) in store: remove the local file.
                _ => {
                    if !dry_run {
                        if let Some(disk) = local.get(&row.path) {
                            ensure_unchanged(root, disk, &base.sha256)?;
                            std::fs::remove_file(disk).map_err(io)?;
                        }
                        checkpoint(
                            root,
                            &mut manifest,
                            &row.path,
                            BaseEntry {
                                origin_path: None,
                                revision: store_entry
                                    .map(|entry| entry.revision.clone())
                                    .unwrap_or_default(),
                                sha256: String::new(),
                                state: "trashed".into(),
                            },
                        )?;
                    }
                    result.removed += 1;
                }
            },
            // Both changed: three-way text merge where a base blob survives.
            (Some(SideChange::Modified), Some(SideChange::Modified)) => {
                let Some(entry) = store_entry.filter(|entry| entry.state == "live") else {
                    result.conflicts.push(row.path.clone());
                    continue;
                };
                let Some(disk_path) = local.get(&row.path) else {
                    result.conflicts.push(row.path.clone());
                    continue;
                };
                let (store_bytes, _) =
                    crate::endpoint::read_verified(endpoint, &row.path, &entry.revision)?;
                let ours = crate::import::read_regular(root, disk_path)?;
                let merged = merge_with_base(endpoint, &row.path, &base, &ours, &store_bytes);
                match merged {
                    Ok(bytes) => {
                        if !dry_run {
                            replace_tracked(root, disk_path, &hash(&ours), &bytes)?;
                            // The merged file is committed on the next push;
                            // the manifest base follows the store revision so
                            // status stays meaningful until then.
                            checkpoint(
                                root,
                                &mut manifest,
                                &row.path,
                                BaseEntry {
                                    origin_path: None,
                                    revision: entry.revision.clone(),
                                    sha256: hash(&store_bytes),
                                    state: "live".into(),
                                },
                            )?;
                        }
                        result.merged += 1;
                    }
                    Err(_) => result.conflicts.push(row.path.clone()),
                }
            }
            // Only the local side moved, or nothing to do.
            _ => {}
        }
    }
    Ok(result)
}

pub(super) fn materialization(
    root: &Path,
    disk: &LocalTree,
    manifest: &Manifest,
    store: &super::Store,
) -> ClientResult<Materialization> {
    Materialization::prepare(
        store
            .values()
            .filter(|entry| entry.state == "live")
            .map(|entry| entry.path.as_str()),
        Some((root, disk)),
        manifest
            .files
            .iter()
            .filter(|(_, base)| base.state != "trashed")
            .map(|(path, _)| path.as_str()),
    )
}

fn checkpoint(
    root: &Path,
    manifest: &mut Manifest,
    path: &str,
    base: BaseEntry,
) -> ClientResult<()> {
    manifest.files.insert(path.to_owned(), base);
    write_manifest(root, manifest)
}

pub(super) fn ensure_unchanged(root: &Path, path: &Path, expected_sha: &str) -> ClientResult<()> {
    if hash(&crate::import::read_regular(root, path)?) != expected_sha {
        return Err(invalid(&format!("{} changed during pull", path.display())));
    }
    Ok(())
}

/// Pull replaces only an exact tracked file whose reviewed contents still match.
pub(super) fn replace_tracked(
    root: &Path,
    path: &Path,
    expected_sha: &str,
    bytes: &[u8],
) -> ClientResult<()> {
    use std::io::Write;
    let temp = path.with_file_name(format!(
        ".brains-pull-{}.tmp",
        brains_domain::HexId::generate()
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(io)?;
    let update = (|| {
        file.write_all(bytes).map_err(io)?;
        let permissions = std::fs::symlink_metadata(path).map_err(io)?.permissions();
        file.set_permissions(permissions).map_err(io)?;
        drop(file);
        ensure_unchanged(root, path, expected_sha)?;
        std::fs::rename(&temp, path).map_err(io)
    })();
    if update.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    update
}

/// Three-way merge: ancestor = manifest base blob, ours = local file,
/// theirs = store bytes. Binary or missing base → Err (reported as conflict).
fn merge_with_base(
    endpoint: &dyn FileEndpoint,
    path: &str,
    base: &BaseEntry,
    ours: &[u8],
    theirs: &[u8],
) -> ClientResult<Vec<u8>> {
    let (ancestor, content) = crate::endpoint::read_verified(
        endpoint,
        base.origin_path.as_deref().unwrap_or(path),
        &base.revision,
    )?;
    if !brains_domain::is_text_media(&content.media_type) {
        return Err(invalid("binary files never merge"));
    }
    let (Ok(ancestor), Ok(ours), Ok(theirs)) = (
        std::str::from_utf8(&ancestor),
        std::str::from_utf8(ours),
        std::str::from_utf8(theirs),
    ) else {
        return Err(invalid("binary files never merge"));
    };
    diffy::merge(ancestor, ours, theirs)
        .map(|merged| merged.into_bytes())
        .map_err(|_| invalid("overlapping text edits"))
}
