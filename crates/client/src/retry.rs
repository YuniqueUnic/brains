//! Bounded retries for individual file operations. A rejected conditional
//! write is never retried against a fresh revision.

use std::{
    num::NonZeroU8,
    thread,
    time::{Duration, Instant},
};

use brains_api_types::{Entry, FilePage, MutationResult, ReindexPage, RevisionDto};
use brains_application::{
    IndexState,
    listing::{ListQuery, ListSource},
};
use sha2::{Digest, Sha256};

use crate::{
    ClientError, ClientResult, Precondition,
    endpoint::{FileEndpoint, ProjectionRepair},
};

// Endpoint adapters are synchronous. Every HTTP readback and response body
// in an operation uses the same deadline, including the final ownership check.
thread_local! { static REQUEST_DEADLINE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) }; }
struct RequestDeadline(Option<Instant>);
impl RequestDeadline {
    fn enter(budget: Duration) -> Self {
        let deadline = Instant::now().checked_add(budget);
        Self(
            REQUEST_DEADLINE.replace(match (REQUEST_DEADLINE.get(), deadline) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            }),
        )
    }
}
impl Drop for RequestDeadline {
    fn drop(&mut self) {
        REQUEST_DEADLINE.set(self.0);
    }
}
pub(crate) fn request_timeout() -> ClientResult<Option<Duration>> {
    let Some(deadline) = REQUEST_DEADLINE.get() else {
        return Ok(None);
    };
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .map(Some)
        .ok_or_else(|| ClientError {
            status: 503,
            code: None,
            message: "operation retry deadline reached".into(),
            current_revision: None,
            retry_after: None,
        })
}

#[derive(Clone, Copy)]
pub struct RetryPolicy {
    pub attempts: NonZeroU8,
    pub base_delay: Duration,
    pub max_delay: Duration,
    pub budget: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            attempts: NonZeroU8::new(6).unwrap(),
            base_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(14),
            budget: Duration::from_secs(30),
        }
    }
}

impl RetryPolicy {
    pub fn run<T>(&self, mut step: impl FnMut() -> ClientResult<T>) -> ClientResult<T> {
        let _deadline = RequestDeadline::enter(self.budget);
        let start = Instant::now();
        let mut backoff = self.base_delay.min(self.max_delay);
        for attempt in 1..=self.attempts.get() {
            let error = match step() {
                Err(error) if error.is_transient() => error,
                result => return result,
            };
            let jitter = backoff.mul_f64(rand::random_range(0.875..=1.0));
            let delay = jitter.max(error.retry_after.unwrap_or_default());
            if attempt == self.attempts.get()
                || start.elapsed().saturating_add(delay) >= self.budget
            {
                return Err(ClientError {
                    status: 503,
                    code: Some(ClientError::RETRY_EXHAUSTED.into()),
                    message: format!(
                        "{error} after {attempt} of {} allowed attempts",
                        self.attempts
                    ),
                    current_revision: error.current_revision,
                    retry_after: error.retry_after,
                });
            }
            thread::sleep(delay);
            backoff = backoff.saturating_mul(2).min(self.max_delay);
        }
        unreachable!("the retry policy allows at least one attempt")
    }
}

enum Attempt {
    Fresh,
    MaybeCommitted,
    Committed(Box<Entry>),
}

impl Attempt {
    fn recover(
        &mut self,
        endpoint: &dyn FileEndpoint,
        path: &str,
        intent: &FileMutation<'_>,
        operation: &str,
        projection: &mut ProjectionRepair,
    ) -> ClientResult<Option<MutationResult>> {
        if matches!(self, Self::MaybeCommitted)
            && let Some((entry, id)) = matching_revision(endpoint, path, intent)?
            && id == operation
        {
            *self = Self::Committed(Box::new(entry));
        }
        match self {
            Self::Committed(entry) => {
                projection.confirm(endpoint, entry)?;
                Ok(Some(MutationResult {
                    entry: (**entry).clone(),
                    operation_id: operation.to_owned(),
                    index_state: IndexState::Ready.as_str().into(),
                    semantic_state: None,
                }))
            }
            Self::Fresh | Self::MaybeCommitted => Ok(None),
        }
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

    pub(crate) fn matching_revision(
        &self,
        path: &str,
        intent: &FileMutation<'_>,
    ) -> ClientResult<Option<(Entry, String)>> {
        self.policy
            .run(|| matching_revision(self.inner, path, intent))
    }
}

fn matching_revision(
    endpoint: &dyn FileEndpoint,
    path: &str,
    intent: &FileMutation<'_>,
) -> ClientResult<Option<(Entry, String)>> {
    let Some(head) = endpoint.current_entry(path, ListSource::Store)? else {
        return Ok(None);
    };
    let revision = endpoint.revision_meta(path, &head.revision)?;
    if revision.path != path
        || revision.revision != head.revision
        || revision.generation != head.generation
        || !intent.matches(&revision)
    {
        return Ok(None);
    }
    Ok(revision.operation_id.map(|id| (head, id)))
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
    fn list_page(&self, query: &ListQuery) -> ClientResult<FilePage> {
        self.policy.run(|| self.inner.list_page(query))
    }
    fn history_index_covers(&self, expected: &Entry) -> ClientResult<bool> {
        self.policy
            .run(|| self.inner.history_index_covers(expected))
    }
    fn repair_page_size(&self) -> ClientResult<usize> {
        self.policy.run(|| self.inner.repair_page_size())
    }
    fn repair_page(&self, cursor: Option<&str>, size: usize) -> ClientResult<ReindexPage> {
        self.policy.run(|| self.inner.repair_page(cursor, size))
    }
    fn revision_meta(&self, path: &str, revision: &str) -> ClientResult<RevisionDto> {
        self.policy.run(|| self.inner.revision_meta(path, revision))
    }
    fn revision_bytes(&self, path: &str, revision: &str) -> ClientResult<Vec<u8>> {
        self.policy
            .run(|| self.inner.revision_bytes(path, revision))
    }

    fn mutate_with_id(
        &self,
        path: &str,
        intent: &FileMutation<'_>,
        operation: &str,
    ) -> ClientResult<MutationResult> {
        let _deadline = RequestDeadline::enter(self.policy.budget);
        let mut attempt = Attempt::Fresh;
        let mut projection = ProjectionRepair::default();
        let mut recover = |state: &mut Attempt| {
            state.recover(self.inner, path, intent, operation, &mut projection)
        };
        let result = self.policy.run(|| {
            if let Some(found) = recover(&mut attempt)? {
                return Ok(found);
            }
            match self.inner.mutate_with_id(path, intent, operation) {
                Ok(result) if result.index_state == IndexState::Ready.as_str() => Ok(result),
                Ok(result) => {
                    attempt = Attempt::Committed(Box::new(result.entry));
                    Ok(recover(&mut attempt)?.expect("confirmed receipt"))
                }
                Err(error)
                    if matches!(attempt, Attempt::MaybeCommitted)
                        && matches!(error.status, 409 | 412) =>
                {
                    recover(&mut attempt)?.ok_or(error)
                }
                Err(error) => {
                    if error.is_transient() {
                        attempt = Attempt::MaybeCommitted;
                    }
                    Err(error)
                }
            }
        });
        match result {
            Err(error)
                if !matches!(attempt, Attempt::Fresh)
                    && error.is_exhausted()
                    && error.retry_after.is_none_or(|delay| delay.is_zero())
                    && request_timeout().is_ok() =>
            {
                match recover(&mut attempt) {
                    Ok(Some(found)) => Ok(found),
                    Ok(None) => Err(error),
                    Err(proof) if proof.is_transient() => Err(error),
                    Err(proof) => Err(proof),
                }
            }
            other => other,
        }
    }
}
