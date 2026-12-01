//! Shared conditional file operations for transfer, export and sync.
use crate::{ClientError, ClientResult, Library, Precondition, retry::FileMutation};
use brains_api_types::{ContentRefDto, Entry, FilePage, MutationResult, ReindexPage, RevisionDto};
use brains_application::listing::{ListQuery, ListSource};
use sha2::{Digest, Sha256};

/// Operations required by the sync engine. Implementations must retain the
/// server's revision preconditions; writes are never unconditional.
pub trait FileEndpoint {
    fn list_page(&self, query: &ListQuery) -> ClientResult<FilePage>;
    fn mutate_with_id(
        &self,
        path: &str,
        mutation: &FileMutation<'_>,
        operation: &str,
    ) -> ClientResult<MutationResult>;
    fn history_index_covers(&self, expected: &Entry) -> ClientResult<bool>;
    fn repair_page_size(&self) -> ClientResult<usize>;
    fn repair_page(&self, cursor: Option<&str>, size: usize) -> ClientResult<ReindexPage>;

    fn current_files(&self) -> ClientResult<Vec<Entry>> {
        self.files_under(None)
    }
    fn files_under(&self, prefix: Option<&str>) -> ClientResult<Vec<Entry>> {
        let mut files = Vec::new();
        let mut paths = std::collections::BTreeSet::new();
        let mut cursors = std::collections::BTreeSet::new();
        let mut cursor: Option<String> = None;
        loop {
            let query = brains_application::listing::ListQuery {
                source: brains_application::listing::ListSource::Store,
                include_deleted: true,
                prefix: prefix.map(str::to_owned),
                limit: 100,
                cursor: cursor.clone(),
                ..Default::default()
            };
            let page = self.list_page(&query)?;
            if page.source != "store" {
                return Err(invalid("server did not return authoritative storage"));
            }
            for entry in page.items {
                brains_domain::VaultPath::new(&entry.path).map_err(|e| invalid(&e.to_string()))?;
                brains_domain::HexId::from_hex(&entry.revision)
                    .map_err(|e| invalid(&e.to_string()))?;
                if !matches!(entry.state.as_str(), "live" | "trashed")
                    || entry.generation < 1
                    || !paths.insert(entry.path.clone())
                {
                    return Err(invalid("invalid or duplicate authoritative entry"));
                }
                files.push(entry);
            }
            match page.next_cursor {
                Some(next) if cursors.insert(next.clone()) => cursor = Some(next),
                Some(_) => return Err(invalid("repeated listing cursor")),
                None => {
                    files.sort_by(|a, b| a.path.cmp(&b.path));
                    return Ok(files);
                }
            }
        }
    }

    fn current_entry(&self, path: &str, source: ListSource) -> ClientResult<Option<Entry>> {
        let page = self.list_page(&ListQuery {
            source,
            prefix: Some(path.to_owned()),
            limit: 1,
            include_deleted: true,
            ..Default::default()
        })?;
        if page.source != source.to_string() {
            return Err(invalid("unexpected HEAD listing source"));
        }
        Ok(page.items.into_iter().find(|entry| entry.path == path))
    }
    /// A commit response can be lost between durable HEAD and index publication.
    /// Verify the projection before acknowledging that revision on recovery.
    fn confirm_projection(&self, expected: &Entry) -> ClientResult<()> {
        ProjectionRepair::default().confirm(self, expected)
    }
    fn revision_meta(&self, path: &str, revision: &str) -> ClientResult<RevisionDto>;
    fn revision_bytes(&self, path: &str, revision: &str) -> ClientResult<Vec<u8>>;
    fn put(
        &self,
        path: &str,
        bytes: &[u8],
        media_type: &str,
        executable: bool,
        base: Precondition,
    ) -> ClientResult<MutationResult> {
        self.apply(
            path,
            &FileMutation::Put {
                base,
                bytes,
                media_type,
                executable,
            },
        )
    }
    fn trash(&self, path: &str, base: &str) -> ClientResult<MutationResult> {
        self.apply(path, &FileMutation::Trash { base })
    }
    fn restore(&self, path: &str, revision: &str, base: &str) -> ClientResult<MutationResult> {
        self.apply(path, &FileMutation::Restore { base, revision })
    }
    fn apply(&self, path: &str, mutation: &FileMutation<'_>) -> ClientResult<MutationResult> {
        self.mutate_with_id(path, mutation, brains_domain::HexId::generate().as_str())
    }
}

impl<T: Library + ?Sized> FileEndpoint for T {
    fn list_page(&self, query: &ListQuery) -> ClientResult<FilePage> {
        self.list_files(query)
    }

    fn mutate_with_id(
        &self,
        path: &str,
        mutation: &crate::retry::FileMutation<'_>,
        operation: &str,
    ) -> ClientResult<MutationResult> {
        use crate::retry::FileMutation;
        match mutation {
            FileMutation::Put {
                base,
                bytes,
                media_type,
                executable,
            } => self.put_content(
                path,
                bytes,
                media_type,
                Some(*executable),
                base.clone(),
                Some(operation),
            ),
            FileMutation::Trash { base } => self.delete(path, base, Some(operation)),
            FileMutation::Restore { base, revision } => {
                Library::restore(self, path, revision, base, Some(operation))
            }
        }
    }

    fn history_index_covers(&self, expected: &Entry) -> ClientResult<bool> {
        if self.capabilities()?.features.get("copy_provenance_index") != Some(&true) {
            return Ok(true);
        }
        let view = self.file_provenance(&expected.path)?;
        Ok(view.head_revision == expected.revision && view.root_revision.is_some())
    }
    fn repair_page_size(&self) -> ClientResult<usize> {
        self.reindex_page_size(5)
    }
    fn repair_page(&self, cursor: Option<&str>, size: usize) -> ClientResult<ReindexPage> {
        self.reindex(
            cursor,
            size,
            brains_domain::semantic_status::ReindexIntent::Repair,
        )
    }

    fn revision_meta(&self, path: &str, revision: &str) -> ClientResult<RevisionDto> {
        Library::revision_meta(self, path, revision)
    }

    fn revision_bytes(&self, path: &str, revision: &str) -> ClientResult<Vec<u8>> {
        Library::revision_raw(self, path, revision)
    }
}

#[derive(Default)]
pub(crate) struct ProjectionRepair {
    size: Option<usize>,
    next: RepairPage,
}
#[derive(Default)]
enum RepairPage {
    #[default]
    First,
    After(String),
    Done,
}

impl ProjectionRepair {
    /// Keep the cursor when a page or its readback is interrupted. A known commit
    /// only needs its projection repaired, even if another writer removes the HEAD.
    pub(crate) fn confirm(
        &mut self,
        endpoint: &(impl FileEndpoint + ?Sized),
        expected: &Entry,
    ) -> ClientResult<()> {
        let matches = |actual: &Entry| {
            actual.revision == expected.revision
                && actual.generation == expected.generation
                && actual.state == expected.state
        };
        loop {
            let index = endpoint.current_entry(&expected.path, ListSource::Index)?;
            let head = endpoint.current_entry(&expected.path, ListSource::Store)?;
            if !head.as_ref().is_some_and(matches) {
                return Err(ClientError {
                    status: 412,
                    code: Some("REVISION_CONFLICT".into()),
                    message: format!("{} changed while checking its index", expected.path),
                    current_revision: head.map(|entry| entry.revision),
                    retry_after: None,
                });
            }
            if index.as_ref().is_some_and(matches) && endpoint.history_index_covers(expected)? {
                return Ok(());
            }
            let cursor = match &self.next {
                RepairPage::First => None,
                RepairPage::After(cursor) => Some(cursor.as_str()),
                RepairPage::Done => {
                    return Err(ClientError {
                        status: 503,
                        code: Some("INDEX_PENDING".into()),
                        message: format!(
                            "{} has not indexed revision {}; rerun when the index is available",
                            expected.path, expected.revision
                        ),
                        current_revision: Some(expected.revision.clone()),
                        retry_after: None,
                    });
                }
            };
            let mut repair = || -> ClientResult<ReindexPage> {
                let size = match self.size {
                    Some(size) => size,
                    None => *self.size.insert(endpoint.repair_page_size()?),
                };
                let page = endpoint.repair_page(cursor, size)?;
                if let Some(failed) = page.failed.iter().find(|f| f.path == expected.path) {
                    return Err(ClientError {
                        status: 503,
                        code: Some(failed.code.clone()),
                        message: format!("indexing {} failed with {}", failed.path, failed.code),
                        current_revision: Some(expected.revision.clone()),
                        retry_after: None,
                    });
                }
                Ok(page)
            };
            let page = repair().map_err(|mut error| {
                error.message = format!("{} committed at {}, but its index needs repair: {}; run bsx reindex --all-pages on that profile, then rerun",expected.path,expected.revision,error.message);
                error
            })?;
            self.next = match page.next_cursor {
                Some(next) if Some(next.as_str()) == cursor => {
                    return Err(invalid("repeated index repair cursor"));
                }
                Some(next) => RepairPage::After(next),
                None => RepairPage::Done,
            };
        }
    }
}

/// Download the immutable revision and validate the metadata/content boundary.
pub fn read_verified(
    endpoint: &dyn FileEndpoint,
    path: &str,
    revision: &str,
) -> ClientResult<(Vec<u8>, ContentRefDto)> {
    let meta = endpoint.revision_meta(path, revision)?;
    if meta.path != path || meta.revision != revision {
        return Err(invalid(
            "revision identity does not match the requested file",
        ));
    }
    let content = meta
        .content
        .ok_or_else(|| invalid("live revision has no content"))?;
    let bytes = endpoint.revision_bytes(path, revision)?;
    if bytes.len() as i64 != content.size || hex::encode(Sha256::digest(&bytes)) != content.sha256 {
        return Err(invalid(&format!(
            "revision checksum/size mismatch for {path} @ {revision}"
        )));
    }
    Ok((bytes, content))
}

pub(crate) fn invalid(message: &str) -> ClientError {
    ClientError::invalid("INVALID_FORMAT", message)
}
