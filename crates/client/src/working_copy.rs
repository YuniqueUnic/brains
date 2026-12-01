//! Tracked working copy (issue #21): checkout, status, pull and push between
//! a local directory and the store, composed from existing APIs — no new
//! server endpoint. The manifest (`.brain/working-copy.json`) records each
//! path's base revision and content hash; it contains no credentials.
//!
//! Conflicts are reported, never overwritten: push uses `--if-revision` from
//! the manifest (create-only for new files, tombstone for deletions); a
//! rejected precondition leaves the file as a conflict and never retries with
//! a fresh revision. Pull updates only unmodified files and reports conflicts
//! for files changed on both sides, using the same three-way text merge as
//! `sync` where it is safe.

mod case_pull;
mod moves;
mod pull;
use crate::materialize::{LocalTree, Materialization};
pub use case_pull::abandon as abandon_case_move;
pub use moves::WorkingMove;
pub use pull::pull;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::endpoint::FileEndpoint;
use crate::{ClientError, ClientResult, Precondition};

type Store = BTreeMap<String, brains_api_types::Entry>;

const MANIFEST_FORMAT: &str = "brains-working-copy";
const MANIFEST_VERSION: u32 = 1;
const MANIFEST_FILE: &str = ".brain/working-copy.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct BaseEntry {
    /// Historical source of the merge base when the source advanced before it moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin_path: Option<String>,
    revision: String,
    sha256: String,
    #[serde(default)]
    state: String, // "live" | "trashed"
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    #[serde(default)]
    prefix: String,
    files: BTreeMap<String, BaseEntry>,
}

impl Manifest {
    fn empty(prefix: &str) -> Self {
        Self {
            format: MANIFEST_FORMAT.into(),
            version: MANIFEST_VERSION,
            prefix: prefix.to_owned(),
            files: BTreeMap::new(),
        }
    }
}

/// One row of `status` output. `Local`/`Store` describe what changed since
/// checkout; both set = conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Local,
    Store,
}

#[derive(Clone, Debug, Serialize)]
pub struct StatusRow {
    pub path: String,
    pub local: Option<SideChange>,
    pub store: Option<SideChange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SideChange {
    Modified,
    Added,
    Deleted,
}

#[derive(Default, Serialize)]
pub struct StatusReport {
    pub moves: Vec<WorkingMove>,
    pub rows: Vec<StatusRow>,
    pub clean: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_case_move: Option<String>,
}

#[derive(Default, Serialize)]
pub struct PullReport {
    pub updated: usize,
    pub merged: usize,
    pub conflicts: Vec<String>,
    /// Paths trashed in the store and removed locally on pull.
    pub removed: usize,
}

#[derive(Default, Serialize)]
pub struct PushReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refactor: Option<crate::refactor::ApplyReport>,
    pub moves: Vec<WorkingMove>,
    pub rewrites: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reconciled: Vec<String>,
    pub written: usize,
    pub trashed: usize,
    pub conflicts: Vec<String>,
}

fn io(error: std::io::Error) -> ClientError {
    ClientError::transport(format!("working copy: {error}"))
}

fn invalid(message: &str) -> ClientError {
    ClientError::invalid("WORKING_COPY_INVALID", message)
}

fn read_manifest(root: &Path) -> ClientResult<Manifest> {
    let bytes = crate::import::read_regular(root, &root.join(MANIFEST_FILE))?;
    let manifest: Manifest =
        serde_json::from_slice(&bytes).map_err(|e| invalid(&format!("manifest: {e}")))?;
    if manifest.format != MANIFEST_FORMAT || manifest.version != MANIFEST_VERSION {
        return Err(invalid(
            "unsupported working-copy manifest; re-run checkout",
        ));
    }
    Ok(manifest)
}

fn write_manifest(root: &Path, manifest: &Manifest) -> ClientResult<()> {
    crate::filesystem::write_json_atomic(&root.join(MANIFEST_FILE), manifest)
        .map_err(ClientError::transport)
}

fn require_manifest(root: &Path) -> ClientResult<Manifest> {
    if !root.join(MANIFEST_FILE).is_file() {
        return Err(invalid(&format!(
            "no working copy here (`{MANIFEST_FILE}` missing); run `bsx checkout` first"
        )));
    }
    read_manifest(root)
}

fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// `bsx checkout <dir> [--prefix <p>]`: write current files plus the manifest.
pub fn checkout(
    endpoint: &dyn FileEndpoint,
    output: &Path,
    prefix: Option<&str>,
) -> ClientResult<usize> {
    if output.join(MANIFEST_FILE).exists() {
        return Err(invalid(
            "output already holds a working copy; choose a new directory",
        ));
    }
    let prefix = brains_domain::path::normalize_prefix(prefix).unwrap_or("");
    let files: Vec<_> = endpoint
        .files_under((!prefix.is_empty()).then_some(prefix))?
        .into_iter()
        .filter(|entry| {
            entry.state == "live" && brains_domain::path::prefix_has(prefix, &entry.path)
        })
        .collect();
    let mut tree = Materialization::prepare(files.iter().map(|e| e.path.as_str()), None, [])?;
    crate::export::publish_directory(output, |staging| {
        let mut manifest = Manifest::empty(prefix);
        for entry in files {
            let content = tree.create(staging, endpoint, &entry)?;
            manifest.files.insert(
                entry.path,
                BaseEntry {
                    origin_path: None,
                    revision: entry.revision,
                    sha256: content.sha256,
                    state: "live".into(),
                },
            );
        }
        write_manifest(staging, &manifest)?;
        drop(case_pull::checkout_lock(staging)?);
        Ok(manifest.files.len())
    })
}

/// Compare the working directory, the manifest and the store.
pub fn status(endpoint: &dyn FileEndpoint, root: &Path) -> ClientResult<StatusReport> {
    status_with_detection(endpoint, root, true)
}
fn status_with_detection(
    endpoint: &dyn FileEndpoint,
    root: &Path,
    detect: bool,
) -> ClientResult<StatusReport> {
    let pending = case_pull::pending(root)?;
    let manifest = require_manifest(root)?;
    let local = LocalTree::read(root)?;
    let store = scoped_files(endpoint, &manifest)?;
    let mut report = changes(root, &manifest, &local.files, &store, detect && !pending)?;
    if pending {
        report.pending_case_move = Some(case_pull::pending_message(root)?);
    }
    Ok(report)
}

fn scoped_files(endpoint: &dyn FileEndpoint, manifest: &Manifest) -> ClientResult<Store> {
    Ok(endpoint
        .files_under((!manifest.prefix.is_empty()).then_some(manifest.prefix.as_str()))?
        .into_iter()
        .filter(|entry| brains_domain::path::prefix_has(&manifest.prefix, &entry.path))
        .map(|e| (e.path.clone(), e))
        .collect())
}

fn changes(
    root: &Path,
    manifest: &Manifest,
    local: &BTreeMap<String, PathBuf>,
    store: &Store,
    detect: bool,
) -> ClientResult<StatusReport> {
    let mut report = StatusReport::default();
    let mut paths: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    paths.extend(local.keys().cloned());
    paths.extend(manifest.files.keys().cloned());
    paths.extend(
        store
            .values()
            .filter(|entry| entry.state == "live")
            .map(|entry| entry.path.clone()),
    );
    for path in paths {
        if !manifest.prefix.is_empty() && !brains_domain::path::prefix_has(&manifest.prefix, &path)
        {
            continue;
        }
        let base = manifest.files.get(&path);
        let on_disk = local.get(&path);
        let in_store = store.get(&path);
        let local_change = match (base, on_disk) {
            (None, Some(_)) => Some(SideChange::Added),
            (Some(base), Some(disk_path)) => {
                let bytes = std::fs::read(disk_path).map_err(io)?;
                (hash(&bytes) != base.sha256).then_some(SideChange::Modified)
            }
            (Some(base), None) => (base.state == "live").then_some(SideChange::Deleted),
            (None, None) => None,
        };
        let store_change = match (base, in_store) {
            (None, Some(_)) => Some(SideChange::Added),
            (Some(base), Some(entry)) => {
                (entry.revision != base.revision).then_some(SideChange::Modified)
            }
            (Some(base), None) => (base.state == "live").then_some(SideChange::Deleted),
            (None, None) => None,
        };
        match (local_change, store_change) {
            (None, None) => report.clean += 1,
            (local, store_change) => report.rows.push(StatusRow {
                path,
                local,
                store: store_change,
            }),
        }
    }
    if detect {
        report.moves = moves::detect(root, &report.rows, manifest, local)?;
    }
    Ok(report)
}

/// `bsx push`: write local changes with the manifest's CAS preconditions
/// (create-only for new files, tombstone for deletions), then refresh the
/// manifest. A rejected precondition is a conflict; never retried with a
/// fresh revision.
pub fn push(
    client: &dyn crate::Library,
    root: &Path,
    dry_run: bool,
    update_links: bool,
) -> ClientResult<PushReport> {
    push_with_options(
        client,
        root,
        PushOptions {
            dry_run,
            update_links,
            detect_moves: true,
        },
    )
}

pub struct PushOptions {
    pub dry_run: bool,
    pub update_links: bool,
    pub detect_moves: bool,
}

pub fn discard_plan(root: &Path, dry_run: bool) -> ClientResult<bool> {
    require_manifest(root)?;
    let _lock = case_pull::checkout_lock(root)?;
    if case_pull::pending(root)? {
        return Err(invalid(&case_pull::pending_message(root)?));
    }
    moves::discard(root, dry_run)
}

pub fn push_with_options(
    client: &dyn crate::Library,
    root: &Path,
    options: PushOptions,
) -> ClientResult<PushReport> {
    let PushOptions {
        dry_run,
        update_links,
        detect_moves,
    } = options;
    let endpoint = crate::retry::RetryingEndpoint::new(client, Default::default());
    require_manifest(root)?;
    let _lock = case_pull::checkout_lock(root)?;
    if case_pull::pending(root)? {
        return Err(invalid(&case_pull::pending_message(root)?));
    }
    if moves::has_recovery(root) && !detect_moves {
        return Err(invalid(
            "A saved move is pending. Use bsx push DIR --discard-plan with the same checkout directory before publishing ordinary additions and deletions.",
        ));
    }
    let mut manifest = require_manifest(root)?;
    let mut status = status_with_detection(&endpoint, root, detect_moves)?;
    let (blocked, pending): (Vec<_>, Vec<_>) = status
        .moves
        .into_iter()
        .partition(|m| !brains_domain::path::prefix_has(&manifest.prefix, &m.target));
    let reserved: std::collections::BTreeSet<_> = blocked.iter().map(|m| &m.source).collect();
    status.rows.retain(|r| !reserved.contains(&r.path));
    status.moves = pending;
    let mut result = PushReport::default();
    if !status.moves.is_empty() || moves::has_recovery(root) {
        moves::push_moves(
            client,
            root,
            &mut manifest,
            &status,
            dry_run,
            update_links,
            &mut result,
        )?;
    } else {
        push_rows(
            &endpoint,
            root,
            &mut manifest,
            status.rows.iter(),
            dry_run,
            &mut result,
        )?;
    }
    for pair in blocked {
        result.conflicts.push(pair.target.clone());
        result.moves.push(pair);
    }
    result.conflicts.sort();
    result.conflicts.dedup();
    Ok(result)
}

fn push_rows<'a>(
    endpoint: &crate::retry::RetryingEndpoint<'_>,
    root: &Path,
    manifest: &mut Manifest,
    rows: impl Iterator<Item = &'a StatusRow>,
    dry_run: bool,
    result: &mut PushReport,
) -> ClientResult<()> {
    use crate::retry::FileMutation;
    for row in rows {
        let Some(change) = row.local else { continue };
        let path = &row.path;
        let base = manifest.files.get(path);
        let bytes;
        let intent = match change {
            SideChange::Added | SideChange::Modified => {
                let disk = moves::exact_disk_path(root, path)?
                    .ok_or_else(|| invalid("file disappeared during push"))?;
                bytes = crate::import::read_regular(root, &disk)?;
                FileMutation::Put {
                    bytes: &bytes,
                    media_type: brains_domain::media_type_for(path),
                    executable: crate::import::is_executable(&disk)?,
                    base: base.map_or(Precondition::Create, |base| {
                        Precondition::IfRevision(base.revision.clone())
                    }),
                }
            }
            SideChange::Deleted => {
                let base = base.ok_or_else(|| invalid("missing deletion base"))?;
                FileMutation::Trash {
                    base: &base.revision,
                }
            }
        };
        let entry = if row.store.is_some() {
            // A prior push may have committed before its manifest was saved.
            // Only adopt the identical outcome on the checkout's original base.
            match endpoint.matching_revision(path, &intent)? {
                Some((head, _)) => {
                    if !dry_run {
                        endpoint.confirm_projection(&head)?;
                    }
                    Some(head)
                }
                None if change == SideChange::Deleted && row.store == Some(SideChange::Deleted) => {
                    if !dry_run {
                        manifest.files.remove(path);
                        write_manifest(root, manifest)?;
                    }
                    result.trashed += 1;
                    continue;
                }
                None => {
                    result.conflicts.push(row.path.clone());
                    continue;
                }
            }
        } else if dry_run {
            None
        } else {
            match endpoint.apply(path, &intent) {
                Ok(mutation) => Some(mutation.entry),
                Err(error) if matches!(error.status, 409 | 410 | 412) => {
                    result.conflicts.push(row.path.clone());
                    continue;
                }
                Err(error) => return Err(error),
            }
        };
        if let Some(head) = entry
            && !dry_run
        {
            let sha256 = match intent {
                FileMutation::Put { bytes, .. } => hash(bytes),
                _ => String::new(),
            };
            manifest.files.insert(
                path.clone(),
                BaseEntry {
                    origin_path: None,
                    revision: head.revision,
                    sha256,
                    state: head.state,
                },
            );
            write_manifest(root, manifest)?;
        }
        match change {
            SideChange::Deleted => result.trashed += 1,
            _ => result.written += 1,
        }
    }
    Ok(())
}
