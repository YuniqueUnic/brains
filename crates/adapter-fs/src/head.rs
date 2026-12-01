//! HEAD storage with cross-process compare-and-swap (design §9.3).

use std::{collections::HashMap, ffi::OsString, io::Seek, sync::Mutex};

use fs2::FileExt;

use brains_domain::{DomainError, DomainResult, Head, VaultPath};
use brains_ports::{CasOutcome, ExpectedHead, HeadStore, StoredHead};

use crate::{FsStore, atomic_write, lock_file, read_open_json};

pub struct FsHeadStore {
    store: FsStore,
    // A digest identifies one immutable spelling. HEAD values always come from disk.
    names: Mutex<HashMap<OsString, String>>,
}

impl FsHeadStore {
    pub fn new(store: FsStore) -> Self {
        Self {
            store,
            names: Default::default(),
        }
    }

    pub fn store(&self) -> &FsStore {
        &self.store
    }
}

fn read_head(file: &std::path::Path) -> DomainResult<Option<StoredHead>> {
    let handle = match std::fs::File::open(file) {
        Ok(handle) => handle,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(DomainError::StorageUnavailable(error.to_string())),
    };
    let head: Head = serde_json::from_value(read_open_json(file, handle)?)
        .map_err(|e| DomainError::StorageUnavailable(format!("corrupt HEAD record: {e}")))?;
    head.validate()?;
    Ok(Some(StoredHead {
        storage_token: head.revision.to_string(),
        head,
    }))
}

impl FsHeadStore {
    fn read_current(&self, path: &VaultPath) -> DomainResult<Option<StoredHead>> {
        let stored = read_head(&self.store.head_file(path)?)?;
        if stored
            .as_ref()
            .is_some_and(|record| record.head.path != path.as_str())
        {
            return Err(DomainError::StorageUnavailable(
                "stored HEAD path differs from the requested path".into(),
            ));
        }
        Ok(stored)
    }
}

impl HeadStore for FsHeadStore {
    async fn get(&self, path: &VaultPath) -> DomainResult<Option<StoredHead>> {
        self.read_current(path)
    }

    /// Lock → verify token → temp write → atomic replace → unlock.
    /// All writers share this protocol, so the lock serializes HEAD state.
    async fn cas(
        &self,
        path: &VaultPath,
        expected: &ExpectedHead,
        new_head: &Head,
    ) -> DomainResult<CasOutcome> {
        new_head.validate()?;
        if new_head.path != path.as_str() {
            return Err(DomainError::InvalidArgument(
                "HEAD path must match the CAS path".into(),
            ));
        }
        let observer =
            self.store.head_changes.read().map_err(|_| {
                DomainError::StorageUnavailable("HEAD inventory lock poisoned".into())
            })?;
        let lock_path = lock_file(&self.store.locks_dir(), path.as_str());
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| DomainError::StorageUnavailable(format!("locks dir: {e}")))?;
        }
        let mut lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| DomainError::StorageUnavailable(format!("lock open: {e}")))?;
        lock.lock_exclusive()
            .map_err(|e| DomainError::StorageUnavailable(format!("lock acquire: {e}")))?;
        let outcome = self
            .store
            .head_file(path)
            .and_then(|target| self.under_lock(path, &target, expected, new_head));
        // A post-rename directory sync error can leave the new HEAD visible.
        if !matches!(outcome, Ok(CasOutcome::PreconditionFailed)) {
            self.notify_change(&observer, path);
        }
        let _ = lock.seek(std::io::SeekFrom::Start(0));
        let _ = lock.unlock();
        outcome
    }

    /// Lock → verify token → remove the file → unlock (mirror of `cas`).
    async fn remove(&self, path: &VaultPath, expected: &ExpectedHead) -> DomainResult<CasOutcome> {
        let observer =
            self.store.head_changes.read().map_err(|_| {
                DomainError::StorageUnavailable("HEAD inventory lock poisoned".into())
            })?;
        let lock_path = lock_file(&self.store.locks_dir(), path.as_str());
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| DomainError::StorageUnavailable(format!("locks dir: {e}")))?;
        }
        let mut lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| DomainError::StorageUnavailable(format!("lock open: {e}")))?;
        lock.lock_exclusive()
            .map_err(|e| DomainError::StorageUnavailable(format!("lock acquire: {e}")))?;
        let target = self.store.head_file(path)?;
        let matches = match (self.read_current(path)?, expected) {
            (None, _) => true, // already gone — removal achieved
            (Some(current), ExpectedHead::StorageToken(token)) => current.storage_token == *token,
            (Some(_), ExpectedHead::Absent) => false,
        };
        let outcome = if matches {
            match std::fs::remove_file(&target) {
                Ok(()) => CasOutcome::Committed,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => CasOutcome::Committed,
                Err(e) => Err(DomainError::StorageUnavailable(format!(
                    "head remove {}: {e}",
                    target.display()
                )))?,
            }
        } else {
            CasOutcome::PreconditionFailed
        };
        if matches!(outcome, CasOutcome::Committed) {
            self.notify_change(&observer, path);
        }
        let _ = lock.seek(std::io::SeekFrom::Start(0));
        let _ = lock.unlock();
        Ok(outcome)
    }

    async fn list(
        &self,
        prefix: Option<&str>,
        after: Option<&str>,
        limit: usize,
    ) -> DomainResult<Vec<StoredHead>> {
        self.list_current(prefix, after, limit)
    }
}

impl FsHeadStore {
    /// Subscribe before inventory. Durable HEADs supply the recovery baseline on each open.
    pub fn observe_changes(&self) -> DomainResult<std::sync::mpsc::Receiver<String>> {
        let (sender, receiver) = std::sync::mpsc::channel();
        *self
            .store
            .head_changes
            .write()
            .map_err(|_| DomainError::StorageUnavailable("HEAD observer lock poisoned".into()))? =
            Some(sender);
        Ok(receiver)
    }

    fn notify_change(&self, observer: &Option<std::sync::mpsc::Sender<String>>, path: &VaultPath) {
        if let Some(observer) = observer {
            let _ = observer.send(path.as_str().to_owned());
            self.store
                .head_sequence
                .fetch_add(1, std::sync::atomic::Ordering::Release);
        }
    }

    pub fn sequence(&self) -> u64 {
        self.store
            .head_sequence
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Exclude in-flight HEAD mutations only for the final generation-pointer transaction.
    pub fn if_unchanged<T>(
        &self,
        sequence: u64,
        commit: impl FnOnce() -> DomainResult<T>,
    ) -> DomainResult<Option<T>> {
        let _fence =
            self.store.head_changes.write().map_err(|_| {
                DomainError::StorageUnavailable("HEAD observer lock poisoned".into())
            })?;
        if self.sequence() == sequence {
            commit().map(Some)
        } else {
            Ok(None)
        }
    }

    fn list_current(
        &self,
        prefix: Option<&str>,
        after: Option<&str>,
        limit: usize,
    ) -> DomainResult<Vec<StoredHead>> {
        let entries = std::fs::read_dir(self.store.heads_dir())
            .map_err(|e| DomainError::StorageUnavailable(format!("list heads: {e}")))?;
        let mut names = self.names.lock().map_err(|_| {
            DomainError::StorageUnavailable("HEAD name inventory lock poisoned".into())
        })?;
        let mut previous = std::mem::take(&mut *names);
        let mut selected = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| DomainError::StorageUnavailable(e.to_string()))?;
            let file = entry.path();
            let kind = entry
                .file_type()
                .map_err(|e| DomainError::StorageUnavailable(e.to_string()))?;
            if !kind.is_file() {
                return Err(DomainError::StorageUnavailable(
                    "unexpected directory or special file in native heads".into(),
                ));
            }
            if file.extension() != Some(std::ffi::OsStr::new("json")) {
                continue;
            }
            let name = entry.file_name();
            let (path, fresh) = if let Some(path) = previous.remove(&name) {
                (path, None)
            } else {
                let Some(record) = read_head(&file)? else {
                    continue;
                };
                if self.store.head_file(&record.head.path())?.file_name() != Some(name.as_os_str())
                {
                    return Err(DomainError::StorageUnavailable(
                        "HEAD filename differs from its path digest".into(),
                    ));
                }
                (record.head.path.clone(), Some(record))
            };
            if after.is_none_or(|cursor| path.as_str() > cursor)
                && prefix.is_none_or(|prefix| brains_domain::path::prefix_has(prefix, &path))
            {
                selected.push((path.clone(), fresh));
            }
            names.insert(name, path);
        }
        drop(names);
        selected.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut out = Vec::new();
        for (path, fresh) in selected {
            if out.len() == limit {
                break;
            }
            if let Some(record) = match fresh {
                Some(record) => Some(record),
                None => self.read_current(&VaultPath::trusted(path))?,
            } {
                out.push(record);
            }
        }
        Ok(out)
    }

    fn under_lock(
        &self,
        path: &VaultPath,
        target: &std::path::Path,
        expected: &ExpectedHead,
        new_head: &Head,
    ) -> DomainResult<CasOutcome> {
        let matches = match (self.read_current(path)?, expected) {
            (None, ExpectedHead::Absent) => true,
            (None, ExpectedHead::StorageToken(_)) => false,
            (Some(current), ExpectedHead::StorageToken(token)) => current.storage_token == *token,
            (Some(_), ExpectedHead::Absent) => false,
        };
        if !matches {
            return Ok(CasOutcome::PreconditionFailed);
        }
        let bytes = serde_json::to_vec(new_head)
            .map_err(|e| DomainError::Internal(format!("HEAD serialization: {e}")))?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| DomainError::StorageUnavailable(format!("heads dir: {e}")))?;
        }
        atomic_write(target, &bytes)?;
        Ok(CasOutcome::Committed)
    }
}
