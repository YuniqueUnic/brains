//! A physical inventory of the read-only v1 tree, independent of HEAD reachability.
use super::{invalid, io_error};
use crate::ClientResult;
use brains_domain::HexId;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use unicode_normalization::UnicodeNormalization;

fn walk(
    root: &Path,
    mut visit: impl FnMut(&Path, &fs::Metadata) -> ClientResult<()>,
) -> ClientResult<()> {
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let metadata = path.symlink_metadata().map_err(io_error)?;
        if !(metadata.is_file() || metadata.is_dir()) {
            return Err(invalid(&format!(
                "refusing symlink or special file: {}",
                path.display()
            )));
        }
        visit(&path, &metadata)?;
        if metadata.is_dir() {
            for entry in path.read_dir().map_err(io_error)? {
                pending.push(entry.map_err(io_error)?.path());
            }
        }
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    directory: bool,
    size: u64,
    modified: SystemTime,
    head_sha256: Option<[u8; 32]>,
}

pub(super) fn fingerprint(base: &Path) -> ClientResult<BTreeMap<PathBuf, Stamp>> {
    let mut result = BTreeMap::new();
    walk(base, |path, meta| {
        let relative = path.strip_prefix(base).expect("source member");
        let parts: Vec<_> = relative.iter().collect();
        let is_head = meta.is_file()
            && parts.len() >= 4
            && parts[0] == "vaults"
            && parts[2] == "heads"
            && path.extension().is_some_and(|ext| ext == "json");
        let head_sha256 = if is_head {
            let mut file = fs::File::open(path).map_err(io_error)?;
            let mut digest = Sha256::new();
            let mut buf = [0u8; 16 * 1024];
            loop {
                let n = file.read(&mut buf).map_err(io_error)?;
                if n == 0 {
                    break;
                }
                digest.update(&buf[..n]);
            }
            Some(digest.finalize().into())
        } else {
            None
        };
        result.insert(
            relative.to_owned(),
            Stamp {
                directory: meta.is_dir(),
                size: meta.len(),
                modified: meta.modified().map_err(io_error)?,
                head_sha256,
            },
        );
        Ok(())
    })?;
    Ok(result)
}

pub(super) fn projection(name: &str) -> bool {
    [
        "index.db",
        "index.turso-fts.db",
        "index.turso-basic.db",
        "index.turso-building.db",
        "semantic.turso.db",
    ]
    .iter()
    .any(|n| {
        name.strip_prefix(n)
            .is_some_and(|s| matches!(s, "" | "-wal" | "-shm" | "-journal"))
    })
}

#[derive(Default)]
pub(super) struct Inventory {
    pub revisions: BTreeSet<HexId>,
    // Keys retain the spelling of the physical v1 directory entry. Revision metadata is authoritative.
    pub blobs: BTreeMap<String, PathBuf>,
    pub unknown: BTreeSet<PathBuf>,
    pub derived: BTreeSet<PathBuf>,
}

impl Inventory {
    pub fn read(root: &Path, vault: &str) -> ClientResult<Self> {
        let mut result = Self::default();
        walk(root, |path, meta| {
            let relative = path.strip_prefix(root).expect("vault member");
            if relative.as_os_str().is_empty() {
                return Ok(());
            }
            let parts: Vec<_> = relative.iter().filter_map(|s| s.to_str()).collect();
            if parts.len() != relative.iter().count() {
                result.unknown.insert(relative.to_owned());
                return Ok(());
            }
            if meta.is_dir() {
                let known = matches!(
                    parts.as_slice(),
                    ["heads", ..] | ["revisions"] | ["blobs"] | ["locks"]
                ) || matches!(parts.as_slice(), ["blobs", id] if HexId::from_hex(id).is_ok());
                if !known && path.read_dir().map_err(io_error)?.next().is_none() {
                    result.unknown.insert(relative.to_owned());
                }
                return Ok(());
            }
            match parts.as_slice() {
                ["format.json" | "semantic.json" | "semantic-usage.json"] => {}
                [name] if projection(name) => {
                    result.derived.insert(relative.to_owned());
                }
                ["heads", ..] if path.extension().is_some_and(|v| v == "json") => {}
                ["locks", file]
                    if file.strip_suffix(".lock").is_some_and(|s| {
                        s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
                    }) => {}
                ["revisions", file]
                    if let Some(id) = file
                        .strip_suffix(".json")
                        .and_then(|id| HexId::from_hex(id).ok()) =>
                {
                    if !result.revisions.insert(id) {
                        return Err(invalid(&format!(
                            "duplicate revision identity at {}",
                            path.display()
                        )));
                    }
                }
                ["blobs", id, name] if HexId::from_hex(id).is_ok() && !name.is_empty() => {
                    let key = format!("vaults/{vault}/blobs/{id}/{name}");
                    result.blobs.insert(key, path.to_owned());
                }
                _ => {
                    result.unknown.insert(relative.to_owned());
                }
            }
            Ok(())
        })?;
        Ok(result)
    }

    pub fn physical_blob<'a>(
        &'a self,
        root: &Path,
        vault: &str,
        key: &str,
    ) -> ClientResult<Option<(&'a String, &'a PathBuf)>> {
        let prefix = format!("vaults/{vault}/");
        let relative = key
            .strip_prefix(&prefix)
            .ok_or_else(|| invalid("v1 blob belongs to another vault"))?;
        if let Some(found) = self.blobs.get_key_value(key) {
            return Ok(Some(found));
        }
        let (directory, name) = key
            .rsplit_once('/')
            .ok_or_else(|| invalid("invalid v1 blob key"))?;
        let start = format!("{directory}/");
        let requested = root.join(relative);
        let exists = requested.try_exists().map_err(io_error)?;
        let mut matched = None;
        for (candidate, path) in self.blobs.range(start.clone()..) {
            let Some(spelling) = candidate.strip_prefix(&start) else {
                break;
            };
            let same = if exists {
                same_file::is_same_file(&requested, path).map_err(io_error)?
            } else {
                spelling.nfc().eq(name.nfc())
            };
            if same && matched.replace((candidate, path)).is_some() {
                return Err(invalid(&format!("ambiguous physical v1 blob for {key:?}")));
            }
        }
        Ok(matched)
    }
}
