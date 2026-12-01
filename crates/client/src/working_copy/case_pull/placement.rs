use super::{Journal, Row, collision};
use crate::working_copy::{invalid, io, moves::exact_disk_path};
use crate::{ClientResult, export::publish_dir_no_replace, materialize::LocalTree};
use std::{collections::BTreeMap, path::Path};

pub(super) struct Step {
    from: String,
    to: String,
    temporary: String,
    directory: bool,
}

pub(super) fn steps(journal: &Journal) -> ClientResult<Vec<Step>> {
    let mut parts = BTreeMap::new();
    for row in &journal.rows {
        let old: Vec<_> = row.source.split('/').collect();
        let new: Vec<_> = row.target.split('/').collect();
        if old.len() != new.len() {
            return Err(collision(&row.source, &row.target));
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
                    return Err(collision(&row.source, &row.target));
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

pub(super) fn project(disk: &LocalTree, steps: &[Step], rows: &[Row]) -> ClientResult<LocalTree> {
    let mut result = LocalTree::default();
    let dirs: Vec<_> = steps
        .iter()
        .filter(|s| s.directory)
        .map(|s| eventual(&s.to, steps))
        .collect();
    let owns = |name: &str| dirs.iter().any(|d| under(name, d));
    for dir in &disk.directories {
        let target = eventual(dir, steps);
        if (owns(&target) && !rows.iter().any(|r| under(&r.target, &target)))
            || !result.directories.insert(target.clone())
        {
            return Err(collision(dir, &target));
        }
    }
    for (name, file) in &disk.files {
        let target = eventual(name, steps);
        if (owns(&target) && !rows.iter().any(|r| r.target == target))
            || result.files.insert(target.clone(), file.clone()).is_some()
        {
            return Err(collision(name, &target));
        }
    }
    Ok(result)
}

impl Step {
    fn verify_contents(
        &self,
        root: &Path,
        physical: &Path,
        steps: &[Step],
        pinned: &BTreeMap<&str, &str>,
    ) -> ClientResult<()> {
        let mut pending = vec![physical.to_owned()];
        while let Some(path) = pending.pop() {
            let relative = path
                .strip_prefix(root)
                .expect("working-copy member")
                .to_str()
                .ok_or_else(|| invalid("working-copy path is not UTF-8"))?
                .replace(std::path::MAIN_SEPARATOR, "/");
            let final_path = eventual(&relative, steps);
            let kind = path.symlink_metadata().map_err(io)?.file_type();
            if kind.is_dir() && pinned.keys().any(|name| under(name, &final_path)) {
                for entry in path.read_dir().map_err(io)? {
                    pending.push(entry.map_err(io)?.path());
                }
            } else if kind.is_file()
                && let Some(&sha) = pinned.get(final_path.as_str())
            {
                crate::working_copy::pull::ensure_unchanged(root, &path, sha)?;
            } else {
                return Err(collision(&relative, &final_path));
            }
        }
        Ok(())
    }

    pub(super) fn apply(
        &self,
        root: &Path,
        steps: &[Step],
        pinned: &BTreeMap<&str, &str>,
    ) -> ClientResult<()> {
        let old = exact_disk_path(root, &self.from)?;
        let intermediate = exact_disk_path(root, &self.temporary)?;
        let new = exact_disk_path(root, &self.to)?;
        let tmp = root.join(&self.temporary);
        let target = root.join(&self.to);
        match (old, intermediate, new) {
            (Some(old), None, None) => {
                self.verify_contents(root, &old, steps, pinned)?;
                publish_dir_no_replace(&old, &tmp).map_err(io)?;
                if let Err(error) = self.verify_contents(root, &tmp, steps, pinned) {
                    publish_dir_no_replace(&tmp, &old).map_err(io)?;
                    return Err(error);
                }
                publish_dir_no_replace(&tmp, &target).map_err(io)
            }
            (None, Some(tmp), None) => {
                self.verify_contents(root, &tmp, steps, pinned)?;
                publish_dir_no_replace(&tmp, &target).map_err(io)
            }
            (None, None, Some(_)) => Ok(()),
            _ => Err(invalid(&format!(
                "case-only pull changed at {:?} or {:?}; push or stash local edits, or make a fresh checkout",
                self.from, self.to
            ))),
        }
    }
}
