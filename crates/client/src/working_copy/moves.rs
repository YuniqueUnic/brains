//! Detect unambiguous on-disk renames, then publish one recoverable refactor.
use super::{
    BaseEntry, Manifest, PushReport, SideChange, StatusReport, StatusRow, hash, invalid, io,
    write_manifest,
};
use crate::{ClientError, ClientResult, Library, refactor};
use brains_domain::{HexId, path::prefix_has};
use brains_sdk::planner::{Content, FileMove, Plan, RewriteBase, Snapshot};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize)]
pub struct WorkingMove {
    pub source: String,
    pub target: String,
}

pub(super) fn detect(
    root: &Path,
    rows: &[StatusRow],
    manifest: &Manifest,
    local: &BTreeMap<String, PathBuf>,
) -> ClientResult<Vec<WorkingMove>> {
    let mut added = BTreeMap::<String, Vec<&str>>::new();
    let mut deleted = BTreeMap::<String, Vec<&str>>::new();
    for row in rows {
        match row.local {
            Some(SideChange::Added) => {
                let bytes = crate::import::read_regular(root, &local[&row.path])?;
                added.entry(hash(&bytes)).or_default().push(&row.path);
            }
            Some(SideChange::Deleted) => {
                deleted
                    .entry(manifest.files[&row.path].sha256.clone())
                    .or_default()
                    .push(&row.path);
            }
            _ => {}
        }
    }
    if !manifest.prefix.is_empty() && !deleted.is_empty() {
        // A rename across the checkout boundary must not degrade into publishing just a deletion.
        for (path, disk) in local
            .iter()
            .filter(|(p, _)| !prefix_has(&manifest.prefix, p))
        {
            if std::fs::symlink_metadata(disk).map_err(io)?.is_file() {
                let sha = hash(&crate::import::read_regular(root, disk)?);
                if deleted.contains_key(&sha) {
                    added.entry(sha).or_default().push(path);
                }
            }
        }
    }
    let mut pairs = Vec::new();
    for (sha, sources) in deleted {
        if let ([source], Some([target])) = (sources.as_slice(), added.get(&sha).map(Vec::as_slice))
        {
            pairs.push(WorkingMove {
                source: (*source).into(),
                target: (*target).into(),
            });
        }
    }
    pairs.sort_by(|a, b| a.source.cmp(&b.source));
    Ok(pairs)
}

const RECOVERY: &str = ".brain/refactor-plan.json";

/// The saved plan names immutable content. The local file may contain the old
/// or already-materialized result after an interrupted push, never arbitrary new bytes.
struct Mirror {
    original: String,
    desired: String,
}

fn disk_hash(root: &Path, path: &str) -> ClientResult<Option<String>> {
    let file = root.join(path);
    match std::fs::symlink_metadata(&file) {
        Ok(meta)
            if meta.is_file()
                && file
                    .canonicalize()
                    .map_err(io)?
                    .starts_with(root.canonicalize().map_err(io)?) =>
        {
            Ok(Some(hash(&std::fs::read(file).map_err(io)?)))
        }
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    }
}

fn checkout_mirrors(
    client: &dyn Library,
    plan: &Plan,
    manifest: &Manifest,
) -> ClientResult<BTreeMap<String, Mirror>> {
    let mut mirrors = BTreeMap::new();
    for m in plan.moves() {
        let bytes = client.revision_raw(&m.source, m.base_revision.as_str())?;
        let original = hash(&bytes);
        mirrors.insert(
            m.target.clone(),
            Mirror {
                original: original.clone(),
                desired: original,
            },
        );
    }
    for edit in &plan.review().rewrites {
        if !prefix_has(&manifest.prefix, &edit.path) {
            continue;
        }
        if let Some(mirror) = mirrors.get_mut(&edit.path) {
            mirror.desired = edit.result_sha256.clone();
        } else if manifest.files.contains_key(&edit.path) {
            let (path, base) = plan.input(edit)?;
            mirrors.insert(
                edit.path.clone(),
                Mirror {
                    original: hash(&client.revision_raw(path, base.as_str())?),
                    desired: edit.result_sha256.clone(),
                },
            );
        }
    }
    Ok(mirrors)
}

/// History follows one pinned chain from newest to oldest. If the known
/// manifest revision appears first, the checkout already includes this write.
fn unmirrored_revision(
    client: &dyn Library,
    plan: &Plan,
    path: &str,
    sha: Option<&str>,
    base: Option<&BaseEntry>,
) -> ClientResult<Option<String>> {
    let mut cursor = None;
    let mut covered = false;
    loop {
        let page = client.history(path, cursor.as_deref(), 20)?;
        for r in page.items {
            covered |= base.is_some_and(|b| b.revision == r.revision);
            if r.operation_id.as_deref() == Some(plan.review().operation_id.as_str())
                && match sha {
                    None => r.action == "trash",
                    Some(expected) => {
                        r.content
                            .as_ref()
                            .is_some_and(|content| content.sha256 == expected)
                            && matches!(r.action.as_str(), "put" | "copy")
                    }
                }
            {
                return Ok((!covered).then_some(r.revision));
            }
        }
        cursor = page.next_cursor;
        if cursor.is_none() {
            return Err(invalid(&format!(
                "could not prove pushed revision at {path}"
            )));
        }
    }
}

pub(super) fn has_recovery(root: &Path) -> bool {
    root.join(RECOVERY).exists()
}

fn pending_snapshot(root: &Path, row: &StatusRow, manifest: &Manifest) -> ClientResult<Snapshot> {
    let content = if row.local == Some(SideChange::Deleted) {
        Content::Trashed
    } else {
        let bytes = crate::import::read_regular(root, &root.join(&row.path))?;
        if brains_domain::kind::detect_kind(&row.path, &bytes) == brains_domain::FileKind::Note {
            Content::Markdown {
                text: String::from_utf8(bytes).map_err(|e| invalid(&e.to_string()))?,
            }
        } else {
            Content::File
        }
    };
    // A preview never exposes or applies the provisional identity of a new local file.
    let revision = manifest
        .files
        .get(&row.path)
        .map(|b| HexId::from_hex(&b.revision))
        .transpose()?
        .unwrap_or_else(HexId::generate);
    Ok(Snapshot {
        path: row.path.clone(),
        revision,
        content,
    })
}

fn saved_plan(
    client: &dyn Library,
    root: &Path,
    manifest: &Manifest,
) -> ClientResult<Option<Plan>> {
    if !has_recovery(root) {
        return Ok(None);
    }
    let bytes = crate::import::read_regular(root, &root.join(RECOVERY))?;
    let plan: Plan =
        serde_json::from_slice(&bytes).map_err(|e| invalid(&format!("{RECOVERY}: {e}")))?;
    plan.validate(&refactor::vault_name(client)?)?;
    if !matches!(plan, Plan::Move { .. })
        || plan.moves().iter().any(|m| {
            !prefix_has(&manifest.prefix, &m.source) || !prefix_has(&manifest.prefix, &m.target)
        })
    {
        return Err(invalid("saved refactor does not match the checkout prefix"));
    }
    Ok(Some(plan))
}

pub(super) fn push_moves(
    client: &dyn Library,
    root: &Path,
    manifest: &mut Manifest,
    status: &StatusReport,
    dry_run: bool,
    update_links: bool,
    result: &mut PushReport,
) -> ClientResult<()> {
    let saved = saved_plan(client, root, manifest)?;
    let resumed = saved.is_some();
    let steps = match &saved {
        Some(plan) => plan.moves().to_vec(),
        None => status
            .moves
            .iter()
            .map(|m| {
                Ok(FileMove {
                    source: m.source.clone(),
                    target: m.target.clone(),
                    base_revision: HexId::from_hex(&manifest.files[&m.source].revision)?,
                })
            })
            .collect::<ClientResult<Vec<_>>>()?,
    };
    let mut reserved = BTreeSet::new();
    for m in &steps {
        reserved.extend([m.source.clone(), m.target.clone()]);
        result.moves.push(WorkingMove {
            source: m.source.clone(),
            target: m.target.clone(),
        });
        if !prefix_has(&manifest.prefix, &m.target) {
            result.conflicts.push(m.target.clone());
        }
    }
    if !resumed {
        result.conflicts.extend(
            status
                .rows
                .iter()
                .filter(|r| reserved.contains(&r.path) && r.store.is_some())
                .map(|r| r.path.clone()),
        );
    }
    if !result.conflicts.is_empty() {
        return Ok(());
    }
    if let Some(plan) = &saved {
        // A manually edited conflicted referrer may be pushed after pull refreshed its base.
        for rewrite in &plan.review().rewrites {
            if let RewriteBase::Original { revision } = &rewrite.base
                && manifest
                    .files
                    .get(&rewrite.path)
                    .is_some_and(|b| b.revision == revision.as_str())
            {
                reserved.insert(rewrite.path.clone());
            }
        }
    }
    let ordinary: Vec<_> = status
        .rows
        .iter()
        .filter(|r| r.local.is_some() && !reserved.contains(&r.path))
        .collect();
    let endpoint = crate::retry::RetryingEndpoint::new(client, Default::default());
    let plan = if let Some(plan) = saved {
        super::push_rows(
            &endpoint,
            root,
            manifest,
            ordinary.into_iter(),
            dry_run,
            result,
        )?;
        plan
    } else {
        let overlay = ordinary
            .iter()
            .map(|r| pending_snapshot(root, r, manifest))
            .collect::<ClientResult<_>>()?;
        let preview = refactor::prepare_file_moves(client, &steps, update_links, overlay)?;
        // Publish user edits at their manifest revision first; the move can then review their exact committed bodies.
        super::push_rows(
            &endpoint,
            root,
            manifest,
            ordinary.iter().copied(),
            dry_run,
            result,
        )?;
        if dry_run || ordinary.is_empty() || !result.conflicts.is_empty() {
            preview
        } else {
            refactor::prepare_file_moves(client, &steps, update_links, Vec::new())?
        }
    };
    result
        .rewrites
        .extend(plan.review().rewrites.iter().map(|r| r.path.clone()));
    if !result.conflicts.is_empty() || dry_run {
        return Ok(());
    }
    let mirrors = checkout_mirrors(client, &plan, manifest)?;
    if !resumed {
        for (path, mirror) in &mirrors {
            if disk_hash(root, path)?.as_deref() != Some(&mirror.original) {
                result.conflicts.push(path.clone());
            }
        }
        if !result.conflicts.is_empty() {
            return Ok(());
        }
        crate::filesystem::write_json_atomic(&root.join(RECOVERY), &plan)
            .map_err(ClientError::transport)?;
    }
    let applied = refactor::apply(client, &plan)?;
    let completed_moves: BTreeSet<_> = applied
        .steps
        .iter()
        .filter(|s| matches!(s.kind, refactor::StepKind::Move) && s.outcome.complete())
        .filter_map(|s| s.target.as_deref())
        .collect();
    let rewritten: BTreeSet<_> = applied
        .steps
        .iter()
        .filter(|s| matches!(s.kind, refactor::StepKind::Rewrite) && s.outcome.complete())
        .map(|s| s.path.as_str())
        .collect();

    for (path, mirror) in mirrors {
        let moved = completed_moves.contains(path.as_str());
        let edited = rewritten.contains(path.as_str());
        if !moved && !edited {
            continue;
        }
        let desired = if edited {
            &mirror.desired
        } else {
            &mirror.original
        };
        let Some(revision) = unmirrored_revision(
            client,
            &plan,
            &path,
            Some(desired),
            manifest.files.get(&path),
        )?
        else {
            continue;
        };
        let Some(local) = disk_hash(root, &path)? else {
            result.conflicts.push(path);
            continue;
        };
        if local != mirror.original && &local != desired {
            result.conflicts.push(path);
            continue;
        }
        if &local != desired {
            let bytes = client.revision_raw(&path, &revision)?;
            if &hash(&bytes) != desired {
                return Err(invalid("committed bytes differ from the reviewed rewrite"));
            }
            std::fs::write(root.join(&path), bytes).map_err(io)?;
        }
        manifest.files.insert(
            path,
            BaseEntry {
                revision,
                sha256: desired.clone(),
                state: "live".into(),
            },
        );
    }
    for m in plan
        .moves()
        .iter()
        .filter(|m| completed_moves.contains(m.target.as_str()))
    {
        let Some(revision) = unmirrored_revision(
            client,
            &plan,
            &m.source,
            None,
            manifest.files.get(&m.source),
        )?
        else {
            continue;
        };
        manifest.files.insert(
            m.source.clone(),
            BaseEntry {
                revision,
                sha256: String::new(),
                state: "trashed".into(),
            },
        );
    }
    write_manifest(root, manifest)?;
    let dangling: BTreeSet<_> = applied
        .remaining_backlinks
        .values()
        .flat_map(|refs| refs.keys())
        .collect();
    result
        .conflicts
        .extend(dangling.iter().map(|s| (*s).clone()));
    for step in applied.steps.iter().filter(|s| !s.outcome.complete()) {
        // Independent repairs are acknowledged only after the fresh vault audit and an explicit
        // checkout convergence (pull, or a normal CAS push of the user's own local repair).
        let can_reconcile = resumed
            && completed_moves.len() == plan.moves().len()
            && applied.verification_error.is_none()
            && !dangling.contains(&step.path)
            && matches!(step.kind, refactor::StepKind::Rewrite)
            && matches!(&step.outcome, refactor::Outcome::Failed { code, .. } if code == "REVISION_CONFLICT");
        if can_reconcile && reconciled_referrer(client, root, manifest, &plan, &step.path)? {
            result.reconciled.push(step.path.clone());
        } else {
            result.conflicts.push(step.path.clone());
        }
    }
    if result.conflicts.is_empty() && applied.verification_error.is_none() {
        std::fs::remove_file(root.join(RECOVERY)).map_err(io)?;
    } else {
        result.refactor = Some(applied);
    }
    Ok(())
}

fn reconciled_referrer(
    client: &dyn Library,
    root: &Path,
    manifest: &Manifest,
    plan: &Plan,
    path: &str,
) -> ClientResult<bool> {
    let Some(r) = plan.review().rewrites.iter().find(|r| r.path == path) else {
        return Ok(false);
    };
    let RewriteBase::Original { revision } = &r.base else {
        return Ok(false);
    };
    let Some(entry) = client.current_entry(path, brains_application::listing::ListSource::Store)?
    else {
        return Ok(false);
    };
    if entry.revision == revision.as_str() {
        return Ok(false);
    }
    if !prefix_has(&manifest.prefix, path) {
        // The referrer lives outside the checkout and its current revision passed the backlink audit.
        return Ok(true);
    }
    let Some(base) = manifest.files.get(path) else {
        return Ok(false);
    };
    let local = disk_hash(root, path)?;
    Ok(base.revision == entry.revision
        && if base.state == "trashed" {
            local.is_none()
        } else {
            local.as_deref() == Some(base.sha256.as_str())
        })
}
