//! Bounded retries for individual file operations. A rejected conditional
//! write is never retried against a fresh revision.

use std::{thread, time::Duration};

use brains_api_types::{Entry, MutationResult, RevisionDto};
use brains_application::listing::ListSource;
use sha2::{Digest, Sha256};

use crate::{ClientError, ClientResult, Precondition, endpoint::FileEndpoint};

#[derive(Clone, Copy)]
pub struct RetryPolicy {
    pub max_retries: u8,
    pub first_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            first_delay: Duration::from_millis(200),
            max_delay: Duration::from_secs(2),
        }
    }
}

impl RetryPolicy {
    pub const ONCE: Self = Self {
        max_retries: 0,
        first_delay: Duration::ZERO,
        max_delay: Duration::ZERO,
    };

    pub fn run<T>(&self, mut step: impl FnMut() -> ClientResult<T>) -> ClientResult<T> {
        if self.max_retries == 0 {
            return step();
        }
        let mut delay = self.first_delay.min(self.max_delay);
        for attempt in 0..=self.max_retries {
            let error = match step() {
                Err(error) if error.is_transient() => error,
                result => return result,
            };
            if attempt == self.max_retries {
                return Err(ClientError {
                    status: 503,
                    code: Some("RETRY_EXHAUSTED".into()),
                    message: format!("{error} after {} attempts", u16::from(attempt) + 1),
                    current_revision: error.current_revision,
                });
            }
            thread::sleep(delay);
            delay = delay.saturating_mul(2).min(self.max_delay);
        }
        unreachable!("the first attempt always runs")
    }
}

pub struct RetryingEndpoint<'a> {
    inner: &'a dyn FileEndpoint,
    policy: RetryPolicy,
}

impl<'a> RetryingEndpoint<'a> {
    pub fn new(inner: &'a dyn FileEndpoint, policy: RetryPolicy) -> Self {
        Self { inner, policy }
    }

    pub(crate) fn apply(
        &self,
        path: &str,
        intent: &FileMutation<'_>,
    ) -> ClientResult<MutationResult> {
        let operation = brains_domain::HexId::generate();
        let mut ambiguous = false;
        let result = self.policy.run(|| {
            if ambiguous && let Some(found) = self.committed(path, intent, operation.as_str())? {
                return Ok(found);
            }
            match self.inner.mutate_with_id(path, intent, operation.as_str()) {
                Ok(mut result) => {
                    if result.index_state != "ready" {
                        ambiguous = true;
                        self.confirm_projection(&result.entry)?;
                        result.index_state = "ready".into();
                    }
                    Ok(result)
                }
                Err(error) => {
                    ambiguous |= error.is_transient();
                    Err(error)
                }
            }
        });
        match result {
            Err(error) if ambiguous && error.code.as_deref() == Some("RETRY_EXHAUSTED") => self
                .committed(path, intent, operation.as_str())?
                .ok_or(error),
            other => other,
        }
    }

    fn committed(
        &self,
        path: &str,
        intent: &FileMutation<'_>,
        operation: &str,
    ) -> ClientResult<Option<MutationResult>> {
        let Some((entry, id)) = self.matching_revision(path, intent)? else {
            return Ok(None);
        };
        if id != operation {
            return Ok(None);
        }
        self.confirm_projection(&entry)?;
        Ok(Some(MutationResult {
            entry,
            operation_id: id,
            index_state: "ready".into(),
        }))
    }

    pub(crate) fn matching_revision(
        &self,
        path: &str,
        intent: &FileMutation<'_>,
    ) -> ClientResult<Option<(Entry, String)>> {
        let Some(head) = self.current_entry(path, ListSource::Store)? else {
            return Ok(None);
        };
        let revision = self.revision_meta(path, &head.revision)?;
        if revision.path != path
            || revision.revision != head.revision
            || revision.generation != head.generation
            || !intent.matches(&revision)
        {
            return Ok(None);
        }
        let Some(operation_id) = revision.operation_id else {
            return Ok(None);
        };
        Ok(Some((head, operation_id)))
    }
}

pub enum FileMutation<'a> {
    Put {
        base: Precondition,
        bytes: &'a [u8],
        media_type: &'a str,
        executable: bool,
    },
    Trash {
        base: &'a str,
    },
    Restore {
        base: &'a str,
        revision: &'a str,
    },
}

impl FileMutation<'_> {
    pub(crate) fn send(
        &self,
        to: &(impl FileEndpoint + ?Sized),
        path: &str,
    ) -> ClientResult<MutationResult> {
        match self {
            Self::Put {
                base,
                bytes,
                media_type,
                executable,
            } => to.put(path, bytes, media_type, *executable, base.clone()),
            Self::Trash { base } => to.trash(path, base),
            Self::Restore { base, revision } => to.restore(path, revision, base),
        }
    }

    fn matches(&self, current: &RevisionDto) -> bool {
        let parent = current.parent.as_deref();
        match self {
            Self::Put {
                base,
                bytes,
                media_type,
                executable,
            } => {
                let expected = match base {
                    Precondition::Create => None,
                    Precondition::IfRevision(r) => Some(r.as_str()),
                };
                current.action == "put"
                    && parent == expected
                    && current.content.as_ref().is_some_and(|content| {
                        content.size == bytes.len() as i64
                            && content.sha256 == hex::encode(Sha256::digest(bytes))
                            && content.media_type == *media_type
                            && content.executable == *executable
                    })
            }
            Self::Trash { base } => {
                current.action == "trash" && parent == Some(base) && current.content.is_none()
            }
            Self::Restore { base, revision } => {
                current.action == "restore"
                    && parent == Some(base)
                    && current.restores_revision.as_deref() == Some(revision)
            }
        }
    }
}

impl FileEndpoint for RetryingEndpoint<'_> {
    fn current_files(&self) -> ClientResult<Vec<Entry>> {
        self.inner.current_files_with_retry(self.policy)
    }
    fn current_entry(&self, path: &str, source: ListSource) -> ClientResult<Option<Entry>> {
        self.policy.run(|| self.inner.current_entry(path, source))
    }
    fn repair_index(&self, expected: &Entry, _policy: RetryPolicy) -> ClientResult<()> {
        self.inner.repair_index(expected, self.policy)
    }
    fn revision_meta(&self, path: &str, revision: &str) -> ClientResult<RevisionDto> {
        self.policy.run(|| self.inner.revision_meta(path, revision))
    }
    fn revision_bytes(&self, path: &str, revision: &str) -> ClientResult<Vec<u8>> {
        self.policy
            .run(|| self.inner.revision_bytes(path, revision))
    }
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
    fn trash(&self, path: &str, revision: &str) -> ClientResult<MutationResult> {
        self.apply(path, &FileMutation::Trash { base: revision })
    }
    fn restore(
        &self,
        path: &str,
        revision: &str,
        if_current: &str,
    ) -> ClientResult<MutationResult> {
        self.apply(
            path,
            &FileMutation::Restore {
                base: if_current,
                revision,
            },
        )
    }
}
