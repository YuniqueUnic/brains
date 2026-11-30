//! Restore an existing tombstone or rewritten note using only the forward receipts.
use crate::{NextStep, Receipt};
use brains_domain::{HexId, RevisionAction};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InverseWrite {
    Restore {
        path: String,
        expected: HexId,
        revision: HexId,
    },
    Retire {
        path: String,
        expected: HexId,
    },
}
#[derive(Deserialize)]
pub struct InverseReceipt {
    #[serde(flatten)]
    receipt: Receipt,
    restores_revision: Option<HexId>,
}

impl InverseWrite {
    pub fn next(&self, op: &HexId, head: Option<&InverseReceipt>) -> NextStep {
        let (path, expected) = match self {
            Self::Restore { path, expected, .. } | Self::Retire { path, expected } => {
                (path, expected)
            }
        };
        let conflict = || NextStep::Conflict {
            reason: format!("{path}: changed since the move"),
        };
        let Some(head) = head else { return conflict() };
        let receipt = &head.receipt;
        if &receipt.path != path {
            return conflict();
        }
        if receipt.revision == *expected {
            return match self {
                Self::Restore { revision, .. } => NextStep::Restore {
                    revision: revision.clone(),
                    if_revision: expected.clone(),
                },
                Self::Retire { .. } => NextStep::TrashSource {
                    if_revision: expected.clone(),
                },
            };
        }
        let done = match self {
            Self::Restore { revision, .. } => {
                receipt.action == RevisionAction::Restore
                    && head.restores_revision.as_ref() == Some(revision)
            }
            Self::Retire { .. } => receipt.action == RevisionAction::Trash,
        };
        if done
            && receipt.parent.as_ref() == Some(expected)
            && receipt.operation_id.as_ref() == Some(op)
        {
            NextStep::Complete
        } else {
            conflict()
        }
    }
}

/// Keep both original contents reachable until the destination has been restored.
pub fn inverse_transfer(source: NextStep, target: NextStep) -> NextStep {
    match (source, target) {
        (e @ NextStep::Conflict { .. }, _) | (_, e @ NextStep::Conflict { .. }) => e,
        (NextStep::TrashSource { .. }, r @ NextStep::Restore { .. }) => r,
        (s @ NextStep::TrashSource { .. }, NextStep::Complete) => s,
        (NextStep::Complete, NextStep::Complete) => NextStep::Complete,
        _ => NextStep::Conflict {
            reason: "inverse move receipts no longer agree".into(),
        },
    }
}
