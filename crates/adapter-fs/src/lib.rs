//! Filesystem content store (design §5.3, §7.1, §9.3). The on-disk layout is
//! native format v2. A cold copy can be restored to the same native format:
//!
//! ```text
//! <base>/vaults/<vault>/
//! ├── format.json
//! ├── heads/<sha256(logical-path)>.json
//! ├── revisions/<revision>.json
//! ├── blobs/<sha256(content-key)>
//! └── locks/<sha256(path)>.lock
//! ```
//!
//! Every writer must go through [`FsStore`]: HEAD updates take a cross-process
//! file lock, verify the expected token, then atomically replace the HEAD
//! file (temp write → fsync → rename → parent fsync). External editors never
//! touch these files directly; they edit a checkout and push via the API.

pub mod blob;
mod format;
pub mod head;
pub mod private_file;
pub mod revision;

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use brains_domain::{DomainError, DomainResult};

pub use blob::FsBlobStore;
pub use head::FsHeadStore;
pub use revision::FsRevisionStore;

/// Handle on one vault's durable store. Cheap to clone (path holder).
#[derive(Clone, Debug)]
pub struct FsStore {
    vault_dir: PathBuf,
    vault: String,
    // Every adapter clone keeps the process ownership alive.
    _ownership: std::sync::Arc<std::fs::File>,
    head_changes: std::sync::Arc<std::sync::RwLock<Option<std::sync::mpsc::Sender<String>>>>,
    head_sequence: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

pub fn validate_vault_name(vault: &str) -> DomainResult<()> {
    let ok = !vault.is_empty()
        && vault.len() <= 32
        && vault
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(DomainError::InvalidArgument(
            "vault name must match [a-z0-9_-]{1,32}".into(),
        ))
    }
}

impl FsStore {
    /// Open an existing store, requiring a matching format marker.
    pub fn open(base: &Path, vault: &str) -> DomainResult<Self> {
        validate_vault_name(vault)?;
        let vault_dir = base.join("vaults").join(vault);
        format::check(base, &vault_dir, vault)?;
        let store = Self {
            vault_dir,
            vault: vault.to_owned(),
            _ownership: Self::acquire(base, false)?,
            head_changes: Default::default(),
            head_sequence: Default::default(),
        };
        Ok(store)
    }

    /// Create a fresh store (create-only on format.json).
    pub fn create(base: &Path, vault: &str) -> DomainResult<Self> {
        validate_vault_name(vault)?;
        let store = Self {
            vault_dir: base.join("vaults").join(vault),
            vault: vault.to_owned(),
            _ownership: Self::acquire(base, true)?,
            head_changes: Default::default(),
            head_sequence: Default::default(),
        };
        format::initialize(base, &store.vault_dir, vault)?;
        Ok(store)
    }

    fn acquire(base: &Path, create: bool) -> DomainResult<std::sync::Arc<std::fs::File>> {
        if create {
            std::fs::create_dir_all(base)
                .map_err(|e| DomainError::StorageUnavailable(e.to_string()))?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(base.join(".brains.lock"))
            .map_err(|e| {
                DomainError::StorageUnavailable(format!("open {}: {e}", base.display()))
            })?;
        fs2::FileExt::try_lock_exclusive(&file).map_err(|e| DomainError::StorageUnavailable(
            if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() {
                format!("data directory {} is in use; close its local process, or use a remote profile to access the running server", base.display())
            } else { format!("lock {}: {e}", base.display()) }
        ))?;
        Ok(std::sync::Arc::new(file))
    }

    pub fn vault(&self) -> &str {
        &self.vault
    }

    pub fn vault_dir(&self) -> &Path {
        &self.vault_dir
    }

    pub fn heads_dir(&self) -> PathBuf {
        self.vault_dir.join("heads")
    }

    pub fn revisions_dir(&self) -> PathBuf {
        self.vault_dir.join("revisions")
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.vault_dir.join("blobs")
    }

    pub fn locks_dir(&self) -> PathBuf {
        self.vault_dir.join("locks")
    }

    /// Storage file for a logical path: `heads/<sha256(logical-path)>.json`.
    pub fn head_file(&self, path: &brains_domain::VaultPath) -> DomainResult<PathBuf> {
        Ok(self
            .heads_dir()
            .join(format!("{}.json", digest(path.as_str()))))
    }

    pub fn revision_file(&self, revision: &brains_domain::HexId) -> PathBuf {
        self.revisions_dir().join(format!("{revision}.json"))
    }
}

fn digest(identity: &str) -> String {
    hex::encode(Sha256::digest(identity.as_bytes()))
}

/// The exact path bytes identify both the HEAD and its cross-process lock.
pub fn lock_file(locks_dir: &Path, logical_path: &str) -> PathBuf {
    locks_dir.join(format!("{}.lock", digest(logical_path)))
}

pub(crate) fn read_json_file(path: &Path) -> DomainResult<serde_json::Value> {
    let file = std::fs::File::open(path)
        .map_err(|e| DomainError::StorageUnavailable(format!("{}: {e}", path.display())))?;
    read_open_json(path, file)
}

fn read_open_json(path: &Path, file: std::fs::File) -> DomainResult<serde_json::Value> {
    let meta = file
        .metadata()
        .map_err(|e| DomainError::StorageUnavailable(format!("{}: {e}", path.display())))?;
    if meta.len() > 64 * 1024 {
        return Err(DomainError::StorageUnavailable(format!(
            "oversized JSON record: {}",
            path.display()
        )));
    }
    serde_json::from_reader(std::io::BufReader::new(file)).map_err(|e| {
        DomainError::StorageUnavailable(format!("corrupt JSON {}: {e}", path.display()))
    })
}

/// Write bytes to a sibling temp file, fsync, then atomically replace
/// `target` (design §9.3 steps 3–4).
pub fn atomic_write(target: &Path, bytes: &[u8]) -> DomainResult<()> {
    use std::io::Write;
    let dir = target
        .parent()
        .ok_or_else(|| DomainError::StorageUnavailable("target has no parent directory".into()))?;
    let temp = dir.join(format!(".tmp-{}", uuid::Uuid::new_v4().simple()));
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| DomainError::StorageUnavailable(format!("temp write: {e}")))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|e| DomainError::StorageUnavailable(format!("temp write: {e}")))?;
    }
    if let Err(e) = std::fs::rename(&temp, target) {
        let _ = std::fs::remove_file(&temp);
        return Err(DomainError::StorageUnavailable(format!(
            "atomic replace: {e}"
        )));
    }
    fsync_dir(dir)
}

/// Unix supports syncing directory entries after publishing a file. Windows
/// flushes the staged file, but does not expose the same directory-fsync contract.
pub(crate) fn fsync_dir(dir: &Path) -> DomainResult<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(dir)
            .and_then(|f| f.sync_all())
            .map_err(|e| DomainError::StorageUnavailable(format!("fsync dir: {e}")))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/// Atomically publish immutable bytes without replacing an existing object.
pub(crate) fn create_immutable(target: &Path, bytes: &[u8]) -> DomainResult<()> {
    use std::io::Write;
    let dir = target
        .parent()
        .ok_or_else(|| DomainError::Internal("immutable target without parent".into()))?;
    std::fs::create_dir_all(dir).map_err(|e| DomainError::StorageUnavailable(e.to_string()))?;
    let temp = dir.join(format!(".staging-{}", uuid::Uuid::new_v4().simple()));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::hard_link(&temp, target)
    })();
    let _ = std::fs::remove_file(&temp);
    result.map_err(|error| {
        DomainError::StorageUnavailable(format!("immutable publish {}: {error}", target.display()))
    })?;
    fsync_dir(dir)
}
