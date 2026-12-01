//! Map logical names to real directory entries. After the journal is durable,
//! the only working-tree mutation here is a same-directory, no-replace rename.
use super::{Journal, Row, local_condition};
use crate::working_copy::{invalid, io, moves::exact_disk_path};
use crate::{
    ClientResult,
    export::publish_dir_no_replace,
    materialize::{Collision, LocalTree},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use unicode_normalization::UnicodeNormalization;

pub(super) struct Step {
    from: String,
    to: String,
    pub temporary: String,
    directory: bool,
}

pub(super) fn steps(journal: &Journal) -> ClientResult<Vec<Step>> {
    let mut parts = BTreeMap::new();
    for row in &journal.rows {
        let old: Vec<_> = row.source.split('/').collect();
        let new: Vec<_> = row.target.split('/').collect();
        if old.len() != new.len() {
            return Err(Collision::Unproven.error(&row.source, &row.target));
        }
        let mut parent = String::new();
        for (depth, (&from, &to)) in old.iter().zip(&new).enumerate() {
            if from != to {
                let choice = (
                    format!("{parent}{to}"),
                    parent.clone(),
                    depth + 1 < old.len(),
                );
                let key = (depth, format!("{parent}{from}"));
                if parts
                    .insert(key, choice.clone())
                    .is_some_and(|prior| prior != choice)
                {
                    return Err(Collision::Unproven.error(&row.source, &row.target));
                }
            }
            parent.push_str(to);
            parent.push('/');
        }
    }
    Ok(parts
        .into_iter()
        .enumerate()
        .map(|(i, ((_, from), (to, parent, directory)))| Step {
            from,
            to,
            temporary: format!("{parent}.brains-pull-{}-{i}", journal.nonce),
            directory,
        })
        .collect())
}

fn under(path: &str, parent: &str) -> bool {
    brains_domain::path::prefix_has(parent, path)
}

fn eventual(path: &str, steps: &[Step]) -> String {
    let mut name = path.to_owned();
    for step in steps {
        for before in [&step.from, &step.temporary] {
            if under(&name, before) {
                name = format!("{}{}", step.to, &name[before.len()..]);
                break;
            }
        }
    }
    name
}

pub(super) fn project(
    root: &Path,
    disk: &LocalTree,
    steps: &[Step],
    rows: Option<&[Row]>,
) -> ClientResult<LocalTree> {
    let mut result = LocalTree::default();
    let dirs: Vec<_> = steps
        .iter()
        .filter(|s| s.directory)
        .map(|s| eventual(&s.to, steps))
        .collect();
    let owns = |name: &str| dirs.iter().any(|d| under(name, d));
    for (dir, physical) in &disk.directories {
        let target = eventual(dir, steps);
        if owns(&target) && rows.is_some_and(|r| !r.iter().any(|r| under(&r.target, &target))) {
            return Err(local_condition(
                root,
                physical,
                "directory contains untracked work or is empty",
            ));
        }
        if result
            .directories
            .insert(target.clone(), physical.clone())
            .is_some()
        {
            return Err(local_condition(
                root,
                physical,
                &format!("another directory already occupies {target}"),
            ));
        }
    }
    for (name, file) in &disk.files {
        let target = eventual(name, steps);
        if owns(&target) && rows.is_some_and(|r| !r.iter().any(|r| r.target == target)) {
            return Err(local_condition(
                root,
                file,
                "untracked file is inside the renamed folder",
            ));
        }
        if result.directories.contains_key(&target)
            || result.files.insert(target.clone(), file.clone()).is_some()
        {
            return Err(local_condition(
                root,
                file,
                &format!("another entry already occupies {target}"),
            ));
        }
    }
    Ok(result)
}

fn original_location(name: &str, earlier: &[Step], placed: &BTreeSet<String>) -> String {
    let mut path = name.to_owned();
    for step in earlier.iter().rev() {
        if !placed.contains(&step.to) && under(&path, &step.to) {
            path = format!("{}{}", step.from, &path[step.to.len()..]);
        }
    }
    path
}

/// Probe on each actual parent filesystem. Cleanup happens even when the
/// filesystem reports that no-replace is unsupported.
pub(super) fn preflight(root: &Path, steps: &[Step], journal: &mut Journal) -> ClientResult<()> {
    let mut parents = BTreeSet::new();
    for (index, step) in steps.iter().enumerate() {
        let location = |name: &str| {
            exact_disk_path(
                root,
                &original_location(name, &steps[..index], &journal.initially_placed),
            )
        };
        if let Some(temporary) = location(&step.temporary)? {
            return Err(local_condition(
                root,
                &temporary,
                "temporary name is occupied",
            ));
        }
        let path = match (location(&step.from)?, location(&step.to)?) {
            (Some(old), None) => {
                let actual = old
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| invalid("invalid checkout spelling"))?;
                if Some(actual) != leaf(&step.from).to_str() {
                    journal
                        .original_names
                        .insert(step.to.clone(), actual.to_owned());
                }
                old
            }
            (None, Some(new)) => {
                journal.initially_placed.insert(step.to.clone());
                new
            }
            (None, None) => {
                return Err(local_condition(
                    root,
                    &root.join(&step.from),
                    "tracked entry is missing",
                ));
            }
            (Some(_), Some(new)) => {
                return Err(local_condition(
                    root,
                    &new,
                    "both old and new spellings exist",
                ));
            }
        };
        let kind = path.symlink_metadata().map_err(io)?.file_type();
        if !(step.directory && kind.is_dir() || !step.directory && kind.is_file()) {
            return Err(local_condition(root, &path, "tracked entry changed type"));
        }
        let parent = path.parent().expect("entry inside checkout");
        if parents.insert(parent.to_owned()) {
            let probe = tempfile::Builder::new()
                .prefix(".brains-rename-check-")
                .tempdir_in(parent)
                .map_err(io)?;
            let source = probe.path().join("source");
            std::fs::write(&source, []).map_err(io)?;
            publish_dir_no_replace(&source, &probe.path().join("target")).map_err(io)?;
            probe.close().map_err(io)?;
        }
    }
    Ok(())
}

fn leaf(name: &str) -> &std::ffi::OsStr {
    Path::new(name).file_name().expect("validated path")
}

fn occupied(root: &Path, tracked: &Path, occupant: &Path) -> crate::ClientError {
    invalid(&format!(
        "Tracked entry {} is preserved. The spelling {} is occupied. Move that occupant aside, then run `bsx pull --abandon-case-move {}` to restore the original spelling or `bsx pull {}` to finish.",
        tracked.display(),
        occupant.display(),
        root.display(),
        root.display()
    ))
}

fn rename(root: &Path, from: &Path, to: &Path) -> ClientResult<()> {
    if let Err(error) = publish_dir_no_replace(from, to) {
        if to.try_exists().unwrap_or(false) {
            // On a case-insensitive disk to may name a differently spelled
            // occupant. Report the actual directory entry in the recovery hint.
            let mut actual = to.to_owned();
            if let Some(parent) = to.parent() {
                for entry in parent.read_dir().map_err(io)? {
                    let path = entry.map_err(io)?.path();
                    if same_file::is_same_file(&path, to).unwrap_or(false) {
                        actual = path;
                        break;
                    }
                }
            }
            return Err(occupied(root, from, &actual));
        }
        return Err(io(error));
    }
    brains_adapter_fs::fsync_dir(to.parent().expect("same-directory rename"))?;
    Ok(())
}

/// If a parent is still at its original or temporary name, its descendants
/// are already in the original state. A new occupant at the target spelling
/// must never be inspected or renamed as part of restoring that subtree.
pub(super) fn reverse(root: &Path, steps: &[Step], journal: &mut Journal) -> ClientResult<()> {
    let mut unavailable = BTreeSet::new();
    for step in steps.iter().filter(|s| s.directory) {
        if unavailable
            .iter()
            .any(|parent: &String| under(&step.to, parent))
        {
            continue;
        }
        let placed = journal.initially_placed.contains(&step.to);
        let transferred = journal.transferred.contains(&step.to);
        if !placed && !transferred
            || exact_disk_path(root, &step.temporary)?.is_some()
            || exact_disk_path(root, &step.to)?.is_none()
        {
            unavailable.insert(step.to.clone());
        }
    }
    for step in steps.iter().rev() {
        if !unavailable
            .iter()
            .any(|dir| dir != &step.to && under(&step.to, dir))
        {
            step.apply(root, journal, true)?;
        }
    }
    Ok(())
}

impl Step {
    pub(super) fn apply(
        &self,
        root: &Path,
        journal: &mut Journal,
        reverse: bool,
    ) -> ClientResult<()> {
        if journal.initially_placed.contains(&self.to) {
            return Ok(());
        }
        let temp = exact_disk_path(root, &self.temporary)?;
        let transferred = journal.transferred.contains(&self.to);
        if reverse && !transferred && temp.is_none() {
            return Ok(());
        }
        let (from, to) = if reverse {
            (&self.to, &self.from)
        } else {
            (&self.from, &self.to)
        };
        let source = exact_disk_path(root, from)?;
        let destination = exact_disk_path(root, to)?;
        let tmp: PathBuf = match (temp, source, destination) {
            (Some(tmp), _, Some(other)) => return Err(occupied(root, &tmp, &other)),
            (Some(tmp), _, None) => tmp,
            (None, Some(source), Some(other)) => return Err(occupied(root, &source, &other)),
            (None, Some(source), None) => {
                let tmp = source.with_file_name(leaf(&self.temporary));
                rename(root, &source, &tmp)?;
                tmp
            }
            (None, None, Some(_)) => {
                if !reverse && !transferred {
                    // The user performed this rename while the journal was pending.
                    journal.initially_placed.insert(self.to.clone());
                    journal.save(root)?;
                }
                return Ok(());
            }
            (None, None, None) => return Ok(()), // Preserve a local deletion.
        };
        if !reverse && journal.transferred.insert(self.to.clone()) {
            journal.save(root)?;
        }
        let mut dest = tmp.with_file_name(leaf(to));
        if reverse && let Some(raw) = journal.original_names.get(&self.to) {
            if raw.nfc().ne(leaf(to).to_string_lossy().chars()) {
                return Err(invalid("invalid original checkout spelling"));
            }
            dest.set_file_name(raw);
        }
        rename(root, &tmp, &dest)?;
        if reverse && journal.transferred.remove(&self.to) {
            journal.save(root)?;
        }
        Ok(())
    }
}
