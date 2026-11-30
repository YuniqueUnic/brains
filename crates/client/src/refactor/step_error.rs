//! Distinguish partial writes and reviewed conflicts from transport failures.
use crate::{ClientError, retry::RetryPolicy};
use brains_domain::DomainError;

pub(super) enum StepError {
    Partial(String),
    Conflict { path: String, reason: String },
    Transport(ClientError),
}
pub(super) type StepResult<T> = Result<T, StepError>;
pub(super) fn conflict(path: &str, reason: &str) -> StepError {
    StepError::Conflict {
        path: path.into(),
        reason: reason.into(),
    }
}
impl From<ClientError> for StepError {
    fn from(e: ClientError) -> Self {
        Self::Transport(e)
    }
}
impl From<DomainError> for StepError {
    fn from(e: DomainError) -> Self {
        Self::Transport(e.into())
    }
}

pub(super) fn retry_step<T>(
    policy: RetryPolicy,
    mut run: impl FnMut() -> StepResult<T>,
) -> StepResult<T> {
    policy.run(|| match run() {
        Err(StepError::Transport(e)) if e.is_transient() => Err(e),
        result => Ok(result),
    })?
}
