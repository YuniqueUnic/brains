//! Offline native upgrade. A verified replacement is published only after all
//! vaults and instance settings have been copied. The old store stays in place.
use super::{
    import_archive, invalid, io_error,
    legacy_inventory::{fingerprint, projection},
    legacy_v1::LegacyVault,
    write_archive,
};
use crate::{ClientResult, export::publish_dir_no_replace, local::LocalClient};
use brains_adapter_fs::private_file::{self, Credential};
use same_file::Handle;
use serde::Serialize;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

#[derive(Serialize)]
pub struct UnreferencedBlob {
    pub key: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Default, Serialize)]
pub struct VaultReport {
    pub vault: String,
    pub reachable: usize,
    pub detached: usize,
    pub orphan: usize,
    pub blobs: usize,
    pub unreferenced_blobs: Vec<UnreferencedBlob>,
    pub vacant_heads: Vec<String>,
    pub unknown_files: Vec<String>,
    pub derived_files: Vec<String>,
    pub semantic_reindex_required: bool,
}

#[derive(Default, Serialize)]
pub struct MigrationReport {
    #[serde(serialize_with = "serialize_destination")]
    pub destination: PathBuf,
    pub vaults: usize,
    pub paths: usize,
    pub revisions: usize,
    pub blobs: usize,
    pub tombstones: usize,
    pub warnings: Vec<String>,
    pub copied: Vec<String>,
    pub inventory: Vec<VaultReport>,
    pub unknown_files: Vec<String>,
    pub derived_files: Vec<String>,
}

fn report_path(path: &Path) -> String {
    path.to_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{:?}", path.as_os_str()))
}

fn serialize_destination<S: serde::Serializer>(
    path: &Path,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&report_path(path))
}

pub fn migrate_native_store(
    from: &Path,
    to: &Path,
    accept_missing_provenance: bool,
) -> ClientResult<MigrationReport> {
    let from = from.canonicalize().map_err(io_error)?;
    let source_lock = lock_source(&from)?;
    let before = if source_lock.is_none() {
        Some(fingerprint(&from)?)
    } else {
        None
    };
    let vaults = from.join("vaults");
    if !vaults.symlink_metadata().map_err(io_error)?.is_dir() {
        return Err(invalid(&format!(
            "source must contain a real directory: {}",
            vaults.display()
        )));
    }
    let mut names = Vec::new();
    let mut unknown_base = Vec::new();
    for entry in vaults.read_dir().map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name();
        if name == ".DS_Store" && entry.file_type().map_err(io_error)?.is_file() {
            unknown_base.push(report_path(&Path::new("vaults").join(&name)));
            continue;
        }
        if !entry.file_type().map_err(io_error)?.is_dir() {
            return Err(invalid(&format!(
                "unexpected file or symlink under source vaults: {}",
                entry.path().display()
            )));
        }
        names.push(
            name.into_string()
                .map_err(|_| invalid("invalid vault name"))?,
        );
    }
    if names.is_empty() {
        return Err(invalid("source has no native v1 vaults"));
    }
    names.sort();
    let destination = absent_destination(&from, to)?;
    let parent = destination.parent().expect("validated parent");
    let private = private_directory(parent)?;
    let staged = private_directory(private.path())?;
    let mut report = MigrationReport {
        destination: destination.clone(),
        unknown_files: unknown_base,
        ..Default::default()
    };
    for entry in from.read_dir().map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let kind = entry.file_type().map_err(io_error)?;
        if !(kind.is_file() || kind.is_dir()) {
            return Err(invalid(&format!(
                "refusing symlink or special file: {}",
                entry.path().display()
            )));
        }
        let name = entry.file_name();
        let name = PathBuf::from(name);
        if name == Path::new("vaults")
            || name == Path::new(".brains.lock")
            || [Credential::Registry, Credential::SigningKey]
                .iter()
                .any(|c| name == Path::new(c.file_name()))
        {
            continue;
        }
        if name.to_str().is_some_and(projection) {
            report.derived_files.push(report_path(&name));
        } else {
            report.unknown_files.push(report_path(&name));
        }
    }
    report.unknown_files.sort();
    report.derived_files.sort();
    let mut missing = Vec::new();
    for name in &names {
        let source = LegacyVault::open(vaults.join(name), name)?;
        let archive = private_directory(private.path())?;
        let mut detail = VaultReport {
            vault: name.clone(),
            ..Default::default()
        };
        let (manifest, mut counts) = write_archive(&source, archive.path(), name)?;
        let local = LocalClient::create(staged.path(), name)?;
        import_archive(&local, archive.path(), false)?;
        missing.extend(super::migrate_provenance::restore_detached(
            &source,
            &local,
            &manifest,
            &mut counts,
            &mut detail,
        )?);
        detail.vacant_heads = source.vacancies.into_inner().into_iter().collect();
        detail.unknown_files = source
            .inventory
            .unknown
            .iter()
            .map(|v| report_path(v))
            .collect();
        detail.derived_files = source
            .inventory
            .derived
            .iter()
            .map(|v| report_path(v))
            .collect();
        report.inventory.push(detail);
        report.vaults += 1;
        report.paths += counts.paths;
        report.revisions += counts.revisions;
        report.blobs += counts.blobs;
        report.tombstones += counts.tombstones;
        for (physical, stored) in source.warnings.into_inner() {
            report.warnings.push(format!("vault {name}: v1 HEAD location {physical:?} contains stored path {stored:?}; migrated the stored spelling"));
        }
    }
    if !missing.is_empty() && !accept_missing_provenance {
        return Err(invalid(&format!(
            "unavailable copy provenance:\n{}\nTo accept these missing historical objects, rerun with --accept-missing-provenance.",
            missing.join("\n")
        )));
    }
    report.warnings.extend(missing);
    // Copy configuration last. The restore never mounts a configured provider.
    for detail in &mut report.inventory {
        let name = &detail.vault;
        let relative = Path::new("vaults").join(name);
        for file in ["semantic.json", "semantic-usage.json"] {
            if copy_optional(
                &from.join(&relative).join(file),
                &staged.path().join(&relative).join(file),
            )? {
                report.copied.push(format!("{file} (vault {name})"));
                if file == "semantic.json" {
                    brains_local::pause_migrated_semantic(&staged.path().join(&relative))?;
                    detail.semantic_reindex_required = true;
                }
            }
        }
    }
    for credential in [Credential::Registry, Credential::SigningKey] {
        if copy_optional(&credential.path(&from), &credential.path(staged.path()))? {
            report.copied.push(credential.file_name().into());
        }
    }
    if let Some(before) = before {
        let after = fingerprint(&from)?;
        if before != after {
            let changed = before
                .keys()
                .chain(after.keys())
                .find(|key| before.get(*key) != after.get(*key))
                .expect("different source tree");
            return Err(invalid(&format!(
                "cold source changed during migration at {:?}; stop writers and retry",
                changed
            )));
        }
    }
    brains_adapter_fs::fsync_dir(staged.path())?;
    publish_dir_no_replace(staged.path(), &destination).map_err(io_error)?;
    brains_adapter_fs::fsync_dir(parent)?;
    Ok(report)
}

fn private_directory(parent: &Path) -> ClientResult<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".brains-migrate-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(parent).map_err(io_error)
}

/// Cold raw backups may omit the runtime lock. Never create one in the source.
fn lock_source(base: &Path) -> ClientResult<Option<fs::File>> {
    let path = base.join(".brains.lock");
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(error)),
    };
    if !meta.is_file() {
        return Err(invalid("source lock must be a regular file"));
    }
    let file = fs::File::open(path).map_err(io_error)?;
    fs2::FileExt::try_lock_shared(&file).map_err(|error| {
        if error.kind() == ErrorKind::WouldBlock
            || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
        {
            invalid("source data directory is in use; stop its writers before migration")
        } else {
            io_error(error)
        }
    })?;
    Ok(Some(file))
}

fn copy_optional(from: &Path, to: &Path) -> ClientResult<bool> {
    let metadata = match from.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io_error(error)),
    };
    if !metadata.is_file() {
        return Err(invalid(&format!(
            "{} must be a regular file",
            from.display()
        )));
    }
    private_file::write(to, fs::File::open(from).map_err(io_error)?)?;
    Ok(true)
}

/// Publication has a single create-only transition. The caller's parent must already exist.
fn absent_destination(source: &Path, to: &Path) -> ClientResult<PathBuf> {
    let absolute = std::path::absolute(to).map_err(io_error)?;
    let name = absolute
        .file_name()
        .ok_or_else(|| invalid("destination must be a new directory"))?;
    let parent = absolute
        .parent()
        .ok_or_else(|| invalid("destination needs an existing parent directory"))?
        .canonicalize()
        .map_err(|e| invalid(&format!("destination parent must exist: {e}")))?;
    if !parent.is_dir() {
        return Err(invalid("destination parent must be a directory"));
    }
    let path = parent.join(name);
    match path.symlink_metadata() {
        Ok(_) => {
            return Err(invalid(&format!(
                "migration destination must not exist: {}",
                path.display()
            )));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(e)),
    }
    let source_id = Handle::from_path(source).map_err(io_error)?;
    for ancestor in parent.ancestors() {
        if Handle::from_path(ancestor).map_err(io_error)? == source_id {
            return Err(invalid(
                "destination must be outside the source data directory",
            ));
        }
    }
    Ok(path)
}
