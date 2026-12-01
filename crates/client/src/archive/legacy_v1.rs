//! Read-only native format v1 source for the one-time upgrade. Remove after one
//! minor release cycle of v2 migration support, and no later than 1.0.
use super::{ArchiveSource, domain_error, invalid, io_error, legacy_inventory::Inventory};
use crate::{ClientResult, import::open_regular};
use brains_api_types::Entry;
use brains_domain::{ContentRef, EntryInfo, Head, HexId, Revision};
use serde::de::DeserializeOwned;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub(super) struct LegacyVault {
    pub(super) root: PathBuf,
    pub(super) vault: String,
    pub(super) inventory: Inventory,
    pub(super) vacancies: RefCell<BTreeSet<String>>,
    /// Export reads the HEAD inventory twice. Report each location mismatch once.
    pub warnings: RefCell<BTreeSet<(String, String)>>,
}

impl LegacyVault {
    pub fn open(root: PathBuf, vault: &str) -> ClientResult<Self> {
        let marker: serde_json::Value = record(&root, &root.join("format.json"))?;
        if marker["format"] != "brains" || marker["format_version"] != 1 || marker["vault"] != vault
        {
            return Err(invalid(&format!(
                "expected a native v1 format.json for vault {vault} at {}",
                root.display()
            )));
        }
        let inventory = Inventory::read(&root, vault)?;
        Ok(Self {
            inventory,
            vacancies: Default::default(),
            root,
            vault: vault.into(),
            warnings: Default::default(),
        })
    }
}

impl ArchiveSource for LegacyVault {
    fn entries(&self) -> ClientResult<Vec<Entry>> {
        let heads = self.root.join("heads");
        if !heads.symlink_metadata().map_err(io_error)?.is_dir() {
            return Err(invalid(&format!(
                "v1 heads must be a real directory: {}",
                heads.display()
            )));
        }
        let mut directories = vec![heads.clone()];
        let mut entries = Vec::new();
        let mut claimed = BTreeMap::new();
        while let Some(dir) = directories.pop() {
            for entry in fs::read_dir(dir).map_err(io_error)? {
                let entry = entry.map_err(io_error)?;
                let file = entry.path();
                let kind = entry.file_type().map_err(io_error)?;
                if kind.is_dir() {
                    directories.push(file);
                    continue;
                }
                if !kind.is_file() {
                    return Err(invalid(&format!(
                        "v1 heads contain a symlink or special file: {}",
                        file.display()
                    )));
                }
                if file.extension() != Some(std::ffi::OsStr::new("json")) {
                    continue;
                }
                let spelling = file
                    .strip_prefix(&heads)
                    .expect("enumerated below heads")
                    .to_str()
                    .ok_or_else(|| invalid("v1 HEAD location is not UTF-8"))?
                    .strip_suffix(".json")
                    .expect("JSON extension")
                    .replace(std::path::MAIN_SEPARATOR, "/");
                if entry.metadata().map_err(io_error)?.len() == 0 {
                    self.vacancies.borrow_mut().insert(spelling);
                    continue;
                }
                let head: Head = record(&self.root, &file)?;
                head.validate().map_err(domain_error)?;
                if let Some(other) = claimed.insert(head.path.clone(), spelling.clone()) {
                    return Err(invalid(&format!(
                        "two v1 HEAD files claim {:?}: {:?} and {:?}",
                        head.path, other, spelling
                    )));
                }
                if spelling != head.path {
                    self.warnings
                        .borrow_mut()
                        .insert((spelling, head.path.clone()));
                }
                entries.push(Entry::from_info(&EntryInfo::from_head_parts(
                    head.path,
                    head.revision.to_string(),
                    head.generation,
                    head.state,
                    head.updated_at,
                )));
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    fn revision(&self, path: &str, id: &str) -> ClientResult<Revision> {
        let id = HexId::from_hex(id).map_err(domain_error)?;
        self.optional_revision(&id)?
            .ok_or_else(|| invalid(&format!("missing v1 revision {path:?} @ {id}")))
    }

    fn bytes(&self, revision: &Revision, content: &ContentRef) -> ClientResult<Vec<u8>> {
        self.optional_blob(content)?.ok_or_else(|| {
            invalid(&format!(
                "missing v1 blob for {:?} @ {}",
                revision.path, revision.revision
            ))
        })
    }
}

impl LegacyVault {
    pub fn optional_revision(&self, id: &HexId) -> ClientResult<Option<Revision>> {
        optional_record(
            &self.root,
            &self.root.join("revisions").join(format!("{id}.json")),
        )
    }

    pub fn optional_blob(&self, content: &ContentRef) -> ClientResult<Option<Vec<u8>>> {
        let Some((_, path)) =
            self.inventory
                .physical_blob(&self.root, &self.vault, &content.key)?
        else {
            return Ok(None);
        };
        let file = open_regular(&self.root, path)?
            .ok_or_else(|| invalid(&format!("v1 blob changed: {}", path.display())))?;
        let size = u64::try_from(content.size).map_err(|_| invalid("invalid v1 blob size"))?;
        if size > brains_domain::Limits::default().max_attachment_bytes as u64 {
            return Err(invalid("v1 blob exceeds the native attachment limit"));
        }
        if file.metadata().map_err(io_error)?.len() != size {
            return Err(invalid("v1 blob size differs from its revision"));
        }
        let mut bytes = Vec::with_capacity(size as usize);
        file.take(size + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        Ok(Some(bytes))
    }
}

fn optional_record<T: DeserializeOwned>(root: &Path, path: &Path) -> ClientResult<Option<T>> {
    let Some(file) = open_regular(root, path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(65537).read_to_end(&mut bytes).map_err(io_error)?;
    if bytes.len() > 65536 {
        return Err(invalid("v1 JSON record exceeds 64 KiB"));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| invalid(&format!("invalid v1 JSON at {}: {error}", path.display())))
}

fn record<T: DeserializeOwned>(root: &Path, path: &Path) -> ClientResult<T> {
    optional_record(root, path)?
        .ok_or_else(|| invalid(&format!("missing v1 record: {}", path.display())))
}
