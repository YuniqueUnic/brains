//! Immutable blob storage: create-only, digest-verified (design §8.2 step 3).

use sha2::{Digest, Sha256};

use brains_domain::{DomainError, DomainResult};
use brains_ports::BlobStore;

use crate::FsStore;

pub struct FsBlobStore {
    store: FsStore,
}

impl FsBlobStore {
    pub fn new(store: FsStore) -> Self {
        Self { store }
    }

    /// Preserve a blob left before its revision was committed. Verify bytes from
    /// the source stream against a fresh read of the published immutable object.
    pub fn import_unreferenced(
        &self,
        key: &str,
        input: std::fs::File,
    ) -> DomainResult<(u64, String)> {
        use std::{fs::File, io};
        let target = self.blob_path(key)?;
        let parent = self.store.blobs_dir();
        let copy = (|| -> io::Result<_> {
            let mut tmp = tempfile::NamedTempFile::new_in(&parent)?;
            let original = transfer_digest(input, tmp.as_file_mut())?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(&target)?;
            let saved = transfer_digest(File::open(&target)?, io::sink())?;
            if saved != original {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "detached blob readback mismatch",
                ));
            }
            Ok(original)
        })()
        .map_err(|e| DomainError::StorageUnavailable(format!("preserve blob {key:?}: {e}")))?;
        crate::fsync_dir(&parent)?;
        Ok(copy)
    }

    /// Parse `vaults/<vault>/blobs/<revision>/<file_name>` into a path under
    /// this store. Internal keys, never URLs: no percent-decoding, no `..`.
    fn blob_path(&self, key: &str) -> DomainResult<std::path::PathBuf> {
        let prefix = format!("vaults/{}/blobs/", self.store.vault());
        let rest = key
            .strip_prefix(&prefix)
            .ok_or_else(|| DomainError::Internal(format!("blob key outside vault: {key}")))?;
        let (_, file_name) = rest
            .split_once('/')
            .ok_or_else(|| DomainError::Internal(format!("malformed blob key: {key}")))?;
        brains_domain::revision::validate_blob_key(key, file_name)?;
        if file_name.contains('/') {
            return Err(DomainError::Internal(format!("malformed blob key: {key}")));
        }
        Ok(self.store.blobs_dir().join(crate::digest(key)))
    }
}

impl BlobStore for FsBlobStore {
    /// Verify the digest and stage bytes to a temp file, then
    /// hard-link into place — `hard_link` fails on an existing target, which
    /// gives create-only semantics without a rename race.
    async fn create(&self, key: &str, content: &[u8], sha256_hex: &str) -> DomainResult<()> {
        let target = self.blob_path(key)?;
        if hex::encode(Sha256::digest(content)) != sha256_hex {
            return Err(DomainError::ChecksumMismatch {
                path: key.to_owned(),
            });
        }
        crate::create_immutable(&target, content)
    }

    async fn get(&self, key: &str) -> DomainResult<Vec<u8>> {
        let path = self.blob_path(key)?;
        std::fs::read(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                DomainError::NotFound {
                    path: key.to_owned(),
                }
            } else {
                DomainError::StorageUnavailable(format!("blob read: {e}"))
            }
        })
    }
}

fn transfer_digest(
    mut input: impl std::io::Read,
    mut output: impl std::io::Write,
) -> std::io::Result<(u64, String)> {
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        output.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
        size += n as u64;
    }
    Ok((size, hex::encode(hash.finalize())))
}
