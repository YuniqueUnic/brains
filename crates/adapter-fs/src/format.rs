//! Native object addresses are interpreted only after checking the vault marker.
use std::path::Path;

use brains_domain::{DomainError, DomainResult};

pub(super) const VERSION: u64 = 2;

pub(super) fn check(base: &Path, directory: &Path, vault: &str) -> DomainResult<()> {
    let marker = super::read_json_file(&directory.join("format.json"))?;
    if marker["format"] == "brains" && marker["vault"] == vault {
        match marker["format_version"].as_u64() {
            Some(VERSION) => return Ok(()),
            Some(1) => {
                let source = base.canonicalize().map_err(storage)?;
                let mut dest = source.as_os_str().to_owned();
                dest.push("-v2");
                return Err(DomainError::InvalidFormat(format!(
                    "native store {} uses format v1. Stop writers and run: bsx store migrate --from {} --to {}",
                    source.display(),
                    quote(&source),
                    quote(Path::new(&dest))
                )));
            }
            _ => {}
        }
    }
    Err(DomainError::StorageUnavailable(
        "unsupported or mismatched store format".into(),
    ))
}

pub(super) fn initialize(base: &Path, directory: &Path, vault: &str) -> DomainResult<()> {
    use std::fs;
    for pillar in ["format.json", "heads", "revisions", "blobs"] {
        if base.join(pillar).try_exists().map_err(storage)? {
            return Err(DomainError::InvalidFormat(format!(
                "{} looks like an individual vault; supply its containing data directory",
                base.display()
            )));
        }
    }
    let vaults = base.join("vaults");
    fs::create_dir_all(&vaults).map_err(storage)?;
    require_empty(base, directory, vault)?;
    for child in vaults.read_dir().map_err(storage)? {
        let child = child.map_err(storage)?;
        if child.path() == directory || !child.file_type().map_err(storage)?.is_dir() {
            continue;
        }
        let name = child.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| DomainError::InvalidFormat("invalid sibling vault name".into()))?;
        if child
            .path()
            .join("format.json")
            .try_exists()
            .map_err(storage)?
        {
            check(base, &child.path(), name)?;
        } else {
            require_empty(base, &child.path(), name)?;
        }
    }
    // Keep the marker and all four object directories invisible until they are complete.
    let staged = tempfile::Builder::new()
        .prefix(".brains-init-")
        .tempdir_in(base)
        .map_err(storage)?;
    for pillar in ["heads", "revisions", "blobs", "locks"] {
        fs::create_dir(staged.path().join(pillar)).map_err(storage)?;
    }
    let marker = serde_json::json!({"format":"brains", "format_version":VERSION, "vault":vault});
    let file = fs::File::create(staged.path().join("format.json")).map_err(storage)?;
    serde_json::to_writer_pretty(&file, &marker)
        .map_err(|e| DomainError::StorageUnavailable(e.to_string()))?;
    file.sync_all().map_err(storage)?;
    // Windows cannot rename a directory while a file beneath it is open.
    drop(file);
    super::fsync_dir(staged.path())?;
    // All native creators hold the base lock. Only a preexisting empty placeholder can be removed.
    if directory.try_exists().map_err(storage)? {
        fs::remove_dir(directory).map_err(storage)?;
    }
    fs::rename(staged.path(), directory).map_err(|error| {
        DomainError::StorageUnavailable(format!("publish vault {}: {error}", directory.display()))
    })?;
    super::fsync_dir(&vaults)
}

fn require_empty(base: &Path, directory: &Path, vault: &str) -> DomainResult<()> {
    let entries = match directory.read_dir() {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(storage(error)),
    };
    if directory
        .join("format.json")
        .try_exists()
        .map_err(storage)?
    {
        check(base, directory, vault)?;
        return Err(DomainError::InvalidArgument("store already exists".into()));
    }
    if entries
        .into_iter()
        .next()
        .transpose()
        .map_err(storage)?
        .is_some()
    {
        return Err(DomainError::InvalidFormat(format!(
            "refusing to initialize {}: nonempty vault has no format.json",
            directory.display()
        )));
    }
    Ok(())
}

fn quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    let escaped = text.replace('\'', "''");
    #[cfg(not(windows))]
    let escaped = text.replace('\'', "'\\''");
    format!("'{escaped}'")
}

fn storage(error: std::io::Error) -> DomainError {
    DomainError::StorageUnavailable(error.to_string())
}
