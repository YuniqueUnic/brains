use crate::{Content, FileMove, Inventory, Placement, ResolvedPlacement, invalid};
use brains_domain::{DomainResult, VaultPath, path::prefix_has};
use std::collections::BTreeSet;

struct Source<'a> {
    path: &'a str,
    directory: bool,
}

fn path_arg(raw: &str, root: bool) -> DomainResult<&str> {
    if root && matches!(raw, "/" | ".") {
        return Ok("");
    }
    let path = raw.strip_suffix('/').unwrap_or(raw);
    VaultPath::new(path)?;
    Ok(path)
}
fn live_descendants(files: &Inventory<'_>, path: &str) -> bool {
    let prefix = format!("{path}/");
    files
        .range(prefix.as_str()..)
        .take_while(|(key, _)| key.starts_with(&prefix))
        .any(|(_, s)| s.content != Content::Trashed)
}
fn join(base: &str, child: &str) -> String {
    if base.is_empty() {
        child.to_owned()
    } else {
        format!("{base}/{child}")
    }
}

pub(super) struct Expansion {
    pub moves: Vec<FileMove>,
    pub placement: ResolvedPlacement,
    pub patterns: Vec<String>,
}

pub(super) fn expand(
    files: &Inventory<'_>,
    operands: &[String],
    destination: &str,
    placement: Placement,
) -> DomainResult<Expansion> {
    if operands.is_empty() {
        return Err(invalid("select at least one move source"));
    }
    let mut roots = Vec::<Source>::new();
    for operand in operands {
        let path = path_arg(operand, false)?;
        if roots
            .iter()
            .any(|s| prefix_has(s.path, path) || prefix_has(path, s.path))
        {
            return Err(invalid(format!("overlapping move sources at {path}")));
        }
        let exact = files
            .get(path)
            .is_some_and(|s| s.content != Content::Trashed);
        let directory = operand.ends_with('/') || !exact;
        if directory && !live_descendants(files, path) {
            return Err(invalid(format!("no live source at {operand}")));
        }
        roots.push(Source { path, directory });
    }
    let dest = path_arg(destination, true)?;
    let existing_directory = dest.is_empty() || live_descendants(files, dest);
    let into = match placement {
        Placement::Into => true,
        Placement::Exact if roots.len() > 1 => {
            return Err(invalid("an exact target requires one source"));
        }
        Placement::Exact => false,
        Placement::Auto => {
            roots.len() > 1
                || existing_directory
                || (!roots[0].directory && destination.ends_with('/'))
        }
    };
    if placement == Placement::Exact && roots[0].directory && existing_directory {
        return Err(invalid(
            "an exact folder destination must be a new directory",
        ));
    }
    if (into || roots.iter().any(|s| s.directory))
        && files
            .get(dest)
            .is_some_and(|s| s.content != Content::Trashed)
    {
        return Err(invalid(format!("destination {dest} is a live file")));
    }
    let mut moves = Vec::new();
    let mut targets = BTreeSet::new();
    let mut patterns = Vec::new();
    for root in roots {
        let base = if into {
            join(dest, root.path.rsplit('/').next().unwrap())
        } else {
            dest.to_owned()
        };
        if root.path == base || (root.directory && prefix_has(root.path, &base)) {
            return Err(invalid(format!("cannot move {} into itself", root.path)));
        }
        if root.directory {
            patterns.push(format!("{}/", root.path));
        }
        for (&path, file) in files
            .range(root.path..)
            .take_while(|(key, _)| key.starts_with(root.path))
        {
            if file.content == Content::Trashed {
                continue;
            }
            let target = if root.directory {
                let Some(child) = path
                    .strip_prefix(root.path)
                    .and_then(|rest| rest.strip_prefix('/'))
                else {
                    continue;
                };
                join(&base, child)
            } else if path == root.path {
                base.clone()
            } else {
                continue;
            };
            VaultPath::new(&target)?;
            if files.contains_key(target.as_str())
                || live_descendants(files, &target)
                || !targets.insert(target.clone())
            {
                return Err(invalid(format!("move target already exists: {target}")));
            }
            let mut parent = target.as_str();
            while let Some((p, _)) = parent.rsplit_once('/') {
                if files.get(p).is_some_and(|f| f.content != Content::Trashed) {
                    return Err(invalid(format!("target directory {p} is a live file")));
                }
                parent = p;
            }
            patterns.push(path.to_owned());
            moves.push(FileMove {
                source: path.to_owned(),
                target,
                base_revision: file.revision.clone(),
            });
        }
    }
    moves.sort_by(|a, b| a.source.cmp(&b.source));
    check_portability(files, &moves)?;
    Ok(Expansion {
        moves,
        patterns,
        placement: if into {
            ResolvedPlacement::Into
        } else {
            ResolvedPlacement::Exact
        },
    })
}

/// All vault paths are already NFC. Detect case-folded aliases, including implicit parent directories.
fn check_portability(files: &Inventory<'_>, moves: &[FileMove]) -> DomainResult<()> {
    use std::collections::{BTreeMap, BTreeSet};
    use unicase::UniCase;
    let sources: BTreeSet<_> = moves.iter().map(|m| m.source.as_str()).collect();
    let mut observed = BTreeMap::<UniCase<&str>, &str>::new();
    let mut record = |path, check| -> DomainResult<()> {
        let mut parent = Some(path);
        while let Some(part) = parent {
            let first = observed.entry(UniCase::new(part)).or_insert(part);
            if check && *first != part {
                return Err(invalid(format!(
                    "case-insensitive path collision: {part} and {first}"
                )));
            }
            parent = part.rsplit_once('/').map(|(p, _)| p);
        }
        Ok(())
    };
    for (path, f) in files {
        if f.content != Content::Trashed && !sources.contains(*path) {
            record(*path, false)?;
        }
    }
    for m in moves {
        record(&m.target, true)?;
    }
    Ok(())
}
