//! Decide the next guarded operation using receipts read from authoritative HEADs and their parents.
use crate::{FileMove, Rewrite, RewriteBase, invalid};
use brains_domain::{CopyProvenance, DomainResult, HexId, RevisionAction};
use serde::{Deserialize, Serialize};

/// The public subset of immutable revision metadata needed to prove a saved step.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub path: String,
    pub revision: HexId,
    pub parent: Option<HexId>,
    pub action: RevisionAction,
    pub operation_id: Option<HexId>,
    pub copied_from: Option<CopyProvenance>,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NextStep {
    Transfer,
    TrashSource { if_revision: HexId },
    Write { if_revision: HexId },
    Restore { revision: HexId, if_revision: HexId },
    Complete,
    ReadParent { revision: HexId },
    Conflict { reason: String },
    CopiedWithConflict { reason: String },
}

impl Receipt {
    fn is_copy(&self, m: &FileMove, op: &HexId) -> bool {
        self.path == m.target
            && self.action == RevisionAction::Copy
            && self.operation_id.as_ref() == Some(op)
            && self
                .copied_from
                .as_ref()
                .is_some_and(|p| p.path == m.source && p.revision == m.base_revision)
    }
    pub fn is_trash(&self, original: &HexId, op: &HexId) -> bool {
        self.action == RevisionAction::Trash
            && self.parent.as_ref() == Some(original)
            && self.operation_id.as_ref() == Some(op)
    }
}

fn check_chain(path: &str, history: &[Receipt]) -> DomainResult<()> {
    let mut visited = std::collections::BTreeSet::new();
    if history.iter().any(|r| !visited.insert(&r.revision))
        || history
            .last()
            .and_then(|r| r.parent.as_ref())
            .is_some_and(|p| visited.contains(p))
    {
        return Err(invalid("cyclic revision evidence"));
    }
    if history.iter().any(|r| r.path != path)
        || history
            .windows(2)
            .any(|pair| pair[0].parent.as_ref() != Some(&pair[1].revision))
    {
        return Err(invalid(
            "revision evidence must start at the target HEAD and follow its parents",
        ));
    }
    Ok(())
}
fn conflict(reason: &str) -> NextStep {
    NextStep::Conflict {
        reason: reason.into(),
    }
}
fn more(history: &[Receipt], reason: &str) -> NextStep {
    history.last().and_then(|r| r.parent.as_ref()).map_or_else(
        || conflict(reason),
        |revision| NextStep::ReadParent {
            revision: revision.clone(),
        },
    )
}

impl FileMove {
    /// The target history starts at its current HEAD. An empty history means the target does not exist.
    pub fn next(
        &self,
        op: &HexId,
        source: Option<&Receipt>,
        target: &[Receipt],
    ) -> DomainResult<NextStep> {
        check_chain(&self.target, target)?;
        if source.is_some_and(|r| r.path != self.source) {
            return Err(invalid("source receipt belongs to another path"));
        }
        let copied = target.iter().any(|r| r.is_copy(self, op));
        let has_source = source
            .is_some_and(|r| r.revision == self.base_revision && r.action != RevisionAction::Trash);
        let trashed = source.is_some_and(|r| r.is_trash(&self.base_revision, op));
        let Some(head) = target.first() else {
            return Ok(if has_source {
                NextStep::Transfer
            } else {
                conflict("source changed or target is missing")
            });
        };
        if head.action == RevisionAction::Trash {
            return Ok(conflict("move target has been trashed"));
        }
        if copied && trashed {
            return Ok(NextStep::Complete);
        }
        if head.is_copy(self, op) && has_source {
            return Ok(NextStep::TrashSource {
                if_revision: self.base_revision.clone(),
            });
        }
        if copied {
            return Ok(NextStep::CopiedWithConflict {
                reason: "target was copied, but the source or target changed before trashing"
                    .into(),
            });
        }
        Ok(more(target, "target exists without this move's provenance"))
    }
}

impl Rewrite {
    /// A moved note can only be rewritten on top of the copy produced by its own planned move.
    pub fn next(
        &self,
        op: &HexId,
        moved: Option<&FileMove>,
        history: &[Receipt],
    ) -> DomainResult<NextStep> {
        check_chain(&self.path, history)?;
        match (&self.base, moved) {
            (RewriteBase::Original { .. }, None) => {}
            (RewriteBase::AfterMove { source }, Some(m))
                if m.source == *source && m.target == self.path => {}
            _ => return Err(invalid("rewrite base does not match the saved move")),
        }
        let Some(head) = history.first() else {
            return Ok(conflict("rewrite target is missing"));
        };
        if head.action == RevisionAction::Trash {
            return Ok(conflict("rewrite target has been trashed"));
        }
        let base = |receipt: &Receipt| match &self.base {
            RewriteBase::Original { revision } => receipt.revision == *revision,
            RewriteBase::AfterMove { .. } => moved.is_some_and(|m| receipt.is_copy(m, op)),
        };
        if base(head) {
            return Ok(NextStep::Write {
                if_revision: head.revision.clone(),
            });
        }
        for (i, r) in history.iter().enumerate() {
            if r.action == RevisionAction::Put
                && r.operation_id.as_ref() == Some(op)
                && r.sha256.as_ref() == Some(&self.result_sha256)
            {
                match &self.base {
                    RewriteBase::Original { revision } if r.parent.as_ref() == Some(revision) => {
                        return Ok(NextStep::Complete);
                    }
                    RewriteBase::AfterMove { .. } if history.get(i + 1).is_some_and(base) => {
                        return Ok(NextStep::Complete);
                    }
                    _ => {}
                }
            }
            if base(r) {
                return Ok(conflict("note was edited after the reviewed revision"));
            }
        }
        Ok(more(
            history,
            "rewrite target is unrelated to the reviewed base",
        ))
    }
}
