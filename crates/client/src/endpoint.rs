//! Shared conditional file operations for transfer, export and sync.
use crate::{ClientError, ClientResult, Library, Precondition, retry::RetryPolicy};
use brains_api_types::{ContentRefDto, Entry, MutationResult, RevisionDto};
use sha2::{Digest, Sha256};

/// Operations required by the sync engine. Implementations must retain the
/// server's revision preconditions; writes are never unconditional.
pub trait FileEndpoint {
    fn current_files(&self) -> ClientResult<Vec<Entry>>;
    fn current_files_with_retry(&self, policy: RetryPolicy) -> ClientResult<Vec<Entry>> {
        policy.run(|| self.current_files())
    }

    /// A durable operation ID lets a caller recognize its own committed revision.
    fn mutate_with_id(
        &self,
        path: &str,
        mutation: &crate::retry::FileMutation<'_>,
        _operation: &str,
    ) -> ClientResult<MutationResult> {
        mutation.send(self, path)
    }

    /// Look up one authoritative or indexed HEAD, including tombstones.
    fn current_entry(
        &self,
        path: &str,
        source: brains_application::listing::ListSource,
    ) -> ClientResult<Option<Entry>> {
        if source == brains_application::listing::ListSource::Store {
            return Ok(self
                .current_files()?
                .into_iter()
                .find(|entry| entry.path == path));
        }
        Err(brains_domain::DomainError::CapabilityUnsupported("index verification").into())
    }
    fn repair_index(&self, _expected: &Entry, _policy: RetryPolicy) -> ClientResult<()> {
        Err(brains_domain::DomainError::CapabilityUnsupported("index repair").into())
    }
    /// A commit response can be lost between durable HEAD and index publication.
    /// Verify the projection before acknowledging that revision on recovery.
    fn confirm_projection(&self, expected: &Entry) -> ClientResult<()> {
        use brains_application::listing::ListSource;
        let matches = |actual: Option<Entry>| {
            actual.is_some_and(|e| {
                e.revision == expected.revision
                    && e.state == expected.state
                    && e.generation == expected.generation
            })
        };
        let current = || -> ClientResult<()> {
            let head = self.current_entry(&expected.path, ListSource::Store)?;
            if matches(head.clone()) {
                return Ok(());
            }
            Err(ClientError {
                status: 412,
                code: Some("REVISION_CONFLICT".into()),
                message: format!("{} changed while checking its index", expected.path),
                current_revision: head.map(|entry| entry.revision),
            })
        };
        if !matches(self.current_entry(&expected.path, ListSource::Index)?) {
            current()?;
            self.repair_index(expected, RetryPolicy::default()).map_err(|mut error| {
                error.message = format!("{} committed at {}, but its index needs repair: {}; run bsx reindex --all-pages on that profile, then rerun", expected.path, expected.revision, error.message);
                error
            })?;
            if !matches(self.current_entry(&expected.path, ListSource::Index)?) {
                return Err(ClientError {
                    status: 503,
                    code: Some("INDEX_PENDING".into()),
                    message: format!(
                        "{} has not indexed revision {}; rerun when the index is available",
                        expected.path, expected.revision
                    ),
                    current_revision: Some(expected.revision.clone()),
                });
            }
        }
        current()
    }
    fn revision_meta(&self, path: &str, revision: &str) -> ClientResult<RevisionDto>;
    fn revision_bytes(&self, path: &str, revision: &str) -> ClientResult<Vec<u8>>;
    fn put(
        &self,
        path: &str,
        bytes: &[u8],
        media_type: &str,
        executable: bool,
        precondition: Precondition,
    ) -> ClientResult<MutationResult>;
    fn trash(&self, path: &str, revision: &str) -> ClientResult<MutationResult>;
    fn restore(&self, path: &str, revision: &str, if_current: &str)
    -> ClientResult<MutationResult>;
}

impl<T: Library + ?Sized> FileEndpoint for T {
    fn current_files(&self) -> ClientResult<Vec<Entry>> {
        self.current_files_with_retry(RetryPolicy::ONCE)
    }

    fn current_files_with_retry(&self, policy: RetryPolicy) -> ClientResult<Vec<Entry>> {
        let mut files = Vec::new();
        let mut paths = std::collections::BTreeSet::new();
        let mut cursors = std::collections::BTreeSet::new();
        let mut cursor: Option<String> = None;
        loop {
            let query = brains_application::listing::ListQuery {
                source: brains_application::listing::ListSource::Store,
                include_deleted: true,
                limit: 100,
                cursor: cursor.clone(),
                ..Default::default()
            };
            let page = policy.run(|| self.list_files(&query))?;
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

    fn current_entry(
        &self,
        path: &str,
        source: brains_application::listing::ListSource,
    ) -> ClientResult<Option<Entry>> {
        let page = self.list_files(&brains_application::listing::ListQuery {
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
    fn repair_index(&self, expected: &Entry, policy: RetryPolicy) -> ClientResult<()> {
        use brains_application::listing::ListSource;
        let size = policy.run(|| self.reindex_page_size(5))?;
        let mut cursor = None;
        loop {
            let page = policy.run(|| {
                let page = self.reindex(cursor.as_deref(), size)?;
                if let Some(failed) = page.failed.iter().find(|f| f.path == expected.path) {
                    return Err(ClientError {
                        status: 503,
                        code: Some(failed.code.clone()),
                        message: format!("indexing {} failed with {}", failed.path, failed.code),
                        current_revision: Some(expected.revision.clone()),
                    });
                }
                Ok(page)
            })?;
            if policy
                .run(|| self.current_entry(&expected.path, ListSource::Index))?
                .is_some_and(|entry| entry.revision == expected.revision)
            {
                return Ok(());
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                return Ok(());
            }
        }
    }

    fn revision_meta(&self, path: &str, revision: &str) -> ClientResult<RevisionDto> {
        Library::revision_meta(self, path, revision)
    }

    fn revision_bytes(&self, path: &str, revision: &str) -> ClientResult<Vec<u8>> {
        Library::revision_raw(self, path, revision)
    }

    fn put(
        &self,
        path: &str,
        bytes: &[u8],
        media_type: &str,
        executable: bool,
        precondition: Precondition,
    ) -> ClientResult<MutationResult> {
        self.put_content(
            path,
            bytes,
            media_type,
            Some(executable),
            precondition,
            None,
        )
    }

    fn trash(&self, path: &str, revision: &str) -> ClientResult<MutationResult> {
        self.delete(path, revision, None)
    }

    fn restore(
        &self,
        path: &str,
        revision: &str,
        if_current: &str,
    ) -> ClientResult<MutationResult> {
        Library::restore(self, path, revision, if_current, None)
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
