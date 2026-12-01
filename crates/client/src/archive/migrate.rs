//! Offline native upgrade. A verified replacement is published only after all
//! vaults and instance settings have been copied. The old store stays in place.
use super::{import_archive, invalid, io_error, legacy_v1::LegacyVault, write_archive};
use crate::{ClientResult, export::publish_dir_no_replace, local::LocalClient};
use brains_adapter_fs::private_file::{self, Credential};
use same_file::Handle;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

#[derive(Default)]
pub struct MigrationReport {
    pub destination: PathBuf,
    pub vaults: usize,
    pub paths: usize,
    pub revisions: usize,
    pub blobs: usize,
    pub tombstones: usize,
    pub warnings: Vec<String>,
    pub copied: Vec<String>,
}

pub fn migrate_native_store(
    from: &Path,
    to: &Path,
    accept_missing_provenance: bool,
) -> ClientResult<MigrationReport> {
    let from = from.canonicalize().map_err(io_error)?;
    let source_lock = lock_source(&from)?;
    let vaults = from.join("vaults");
    if !vaults.symlink_metadata().map_err(io_error)?.is_dir() {
        return Err(invalid("source must contain a real vaults directory"));
    }
    let mut names = Vec::new();
    for entry in vaults.read_dir().map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        let name = entry.file_name();
        if name == ".DS_Store" && entry.file_type().map_err(io_error)?.is_file() {
            continue;
        }
        if !entry.file_type().map_err(io_error)?.is_dir() {
            return Err(invalid("unexpected file or symlink under source vaults"));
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
    let destination = Destination::prepare(&from, to)?;
    let parent = destination
        .path
        .parent()
        .ok_or_else(|| invalid("destination needs a parent directory"))?;
    fs::create_dir_all(parent).map_err(io_error)?;
    let staged = private_directory(parent)?;
    let mut report = MigrationReport {
        destination: destination.path.clone(),
        ..Default::default()
    };
    let mut missing = Vec::new();
    for name in &names {
        let source = LegacyVault::open(vaults.join(name), name)?;
        let archive = private_directory(parent)?;
        let (manifest, mut counts) = write_archive(&source, archive.path(), name)?;
        let local = LocalClient::create(staged.path(), name)?;
        import_archive(&local, archive.path(), false)?;
        missing.extend(super::migrate_provenance::restore_detached(
            &source,
            &local,
            &manifest,
            &mut counts,
        )?);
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
    for name in names {
        let relative = Path::new("vaults").join(&name);
        for file in ["semantic.json", "semantic-usage.json"] {
            if copy_optional(
                &from.join(&relative).join(file),
                &staged.path().join(&relative).join(file),
            )? {
                report.copied.push(format!("{file} (vault {name})"));
            }
        }
    }
    for credential in [Credential::Registry, Credential::SigningKey] {
        if copy_optional(&credential.path(&from), &credential.path(staged.path()))? {
            report.copied.push(credential.file_name().into());
        }
    }
    if source_lock.is_none() && from.join(".brains.lock").try_exists().map_err(io_error)? {
        return Err(invalid(
            "source was opened during migration; stop its writers and retry",
        ));
    }
    sync_dir(staged.path())?;
    destination.publish(staged.path())?;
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

fn sync_dir(path: &Path) -> ClientResult<()> {
    #[cfg(unix)]
    fs::File::open(path)
        .and_then(|dir| dir.sync_all())
        .map_err(io_error)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

struct Destination {
    path: PathBuf,
    empty: Option<Handle>,
}

impl Destination {
    fn prepare(source: &Path, to: &Path) -> ClientResult<Self> {
        let absolute = std::path::absolute(to).map_err(io_error)?;
        let empty = match absolute.symlink_metadata() {
            Ok(meta)
                if meta.is_dir() && absolute.read_dir().map_err(io_error)?.next().is_none() =>
            {
                Some(Handle::from_path(&absolute).map_err(io_error)?)
            }
            Ok(_) => {
                return Err(invalid(
                    "migration destination must be missing or an empty directory",
                ));
            }
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(io_error(error)),
        };
        let mut ancestor = absolute.as_path();
        while !ancestor.try_exists().map_err(io_error)? {
            ancestor = ancestor
                .parent()
                .ok_or_else(|| invalid("destination needs a parent directory"))?;
        }
        let existing = ancestor.canonicalize().map_err(io_error)?;
        let source_id = Handle::from_path(source).map_err(io_error)?;
        for dir in existing.ancestors() {
            if Handle::from_path(dir).map_err(io_error)? == source_id {
                return Err(invalid(
                    "destination must be outside the source data directory",
                ));
            }
        }
        let suffix = absolute
            .strip_prefix(ancestor)
            .expect("ancestor of destination");
        if suffix
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(invalid(
                "unresolved parent component in migration destination",
            ));
        }
        Ok(Self {
            path: if suffix.as_os_str().is_empty() {
                existing
            } else {
                existing.join(suffix)
            },
            empty,
        })
    }

    fn publish(self, staging: &Path) -> ClientResult<()> {
        if let Some(expected) = self.empty {
            if Handle::from_path(&self.path).map_err(io_error)? != expected {
                return Err(invalid("migration destination changed during verification"));
            }
            // Removing an empty directory fails if another process has placed anything inside.
            drop(expected);
            fs::remove_dir(&self.path).map_err(io_error)?;
        }
        publish_dir_no_replace(staging, &self.path).map_err(io_error)?;
        sync_dir(self.path.parent().expect("validated destination parent"))
    }
}
